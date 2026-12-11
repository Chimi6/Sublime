//! Every pair between the containers: one demuxer into the media hub,
//! one muxer out of it, and the filter between them. Nothing is decoded:
//! packets are copied, so a pair exists wherever the two containers
//! share a codec, and a track the target cannot hold is dropped and
//! reported. Everything about containers is reached from here: the
//! registry asks this module for its pairs and its formats.

use std::io::Write;
use std::sync::OnceLock;

use crate::audio::Source;
use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::audio::File;
use crate::event::Context;
use crate::format::formats;
use crate::format::{Format, Setting};
use crate::io::flac::stream::{FlacStreamWriter, read_flac_packets};
use crate::io::matroska::{MatroskaWriter, read_matroska};
use crate::io::mpegts::read_mpegts;
use crate::io::ogg::{OggWriter, read_ogg};
use crate::media::stream::filter::{Filter, MediaOptions};
use crate::media::stream::{Codec, Kind, MediaError, MediaSink, Notes, Track};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Matroska,
    WebM,
    Ogg,
    Opus,
    Flac,
    MpegTs,
}

/// The codecs a container's reader can yield and its writer can take,
/// as bits: a pair exists where a reader's and a writer's meet.
mod codecs {
    pub const WEB_VIDEO: u32 = 1;
    pub const OPUS: u32 = 2;
    pub const VORBIS: u32 = 4;
    pub const FLAC: u32 = 8;
    pub const THEORA: u32 = 16;
    pub const BROADCAST: u32 = 32;
    pub const ALL: u32 = 63;
}

struct Kindred {
    format: &'static Format,
    container: Container,
    /// What its reader yields; zero when there is no reader.
    reads: u32,
    /// What its writer takes; zero when there is no writer.
    writes: u32,
    /// For messages: what a track is dropped from.
    name: &'static str,
    /// The most tracks a file of it holds here.
    most: usize,
}

static CONTAINERS: [Kindred; 6] = [
    Kindred {
        format: &formats::MKV,
        container: Container::Matroska,
        reads: codecs::ALL,
        writes: codecs::ALL,
        name: "Matroska",
        most: 126,
    },
    Kindred {
        format: &formats::WEBM,
        container: Container::WebM,
        reads: codecs::WEB_VIDEO | codecs::OPUS | codecs::VORBIS,
        writes: codecs::WEB_VIDEO | codecs::OPUS | codecs::VORBIS,
        name: "WebM",
        most: 126,
    },
    Kindred {
        format: &formats::OGG,
        container: Container::Ogg,
        reads: codecs::OPUS | codecs::VORBIS | codecs::FLAC | codecs::THEORA,
        writes: codecs::OPUS | codecs::VORBIS | codecs::FLAC,
        name: "Ogg as written here (Opus, Vorbis and FLAC sound)",
        most: 32,
    },
    Kindred {
        format: &formats::OPUS,
        container: Container::Opus,
        reads: codecs::OPUS,
        writes: codecs::OPUS,
        name: "an Opus file (one Opus stream)",
        most: 1,
    },
    Kindred {
        format: &formats::FLAC,
        container: Container::Flac,
        reads: codecs::FLAC,
        writes: codecs::FLAC,
        name: "a FLAC file (one FLAC stream)",
        most: 1,
    },
    Kindred {
        format: &formats::MPEGTS,
        container: Container::MpegTs,
        reads: codecs::BROADCAST,
        writes: 0,
        name: "MPEG-TS",
        most: 0,
    },
];

const FIDELITY: Fidelity = Fidelity::Conditional(
    "streams are copied bit for bit, never re-encoded; a track whose codec the target container does not hold is dropped, as are what the target has no place for (attachments and chapters outside Matroska, tags of single chapters) and data added to blocks; times are kept to the target's precision (a millisecond in Matroska and WebM)",
);

pub struct MediaPair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    read: Container,
    write: &'static Kindred,
}

/// Whether `container`, written here, holds `track`.
fn holds(container: Container, track: &Track) -> bool {
    match container {
        Container::Matroska => crate::io::matroska::holds(track, false),
        Container::WebM => crate::io::matroska::holds(track, true),
        Container::Ogg => crate::io::ogg::holds(track, false),
        Container::Opus => crate::io::ogg::holds(track, true),
        Container::Flac => track.kind == Kind::Audio && track.codec == Codec::Flac,
        Container::MpegTs => false,
    }
}

/// Reads a file of `container` from `source` into `sink`.
pub fn read_media(
    container: Container,
    source: &mut Source<'_>,
    sink: &mut dyn MediaSink,
) -> Result<Notes, MediaError> {
    match container {
        Container::Matroska | Container::WebM => read_matroska(source, sink),
        Container::Ogg | Container::Opus => read_ogg(source, sink),
        Container::Flac => read_flac_packets(source, sink),
        Container::MpegTs => read_mpegts(source, sink),
    }
}

/// What `remux` hands back beside the output: what was said along the
/// way, and what to write over the output's start now that its end is
/// known (offset, bytes, what they are).
pub struct Remuxed {
    pub notes: Notes,
    pub amendments: Vec<(u64, Vec<u8>, &'static str)>,
}

/// Moves the packets of a file of `read` from `source` into a file of
/// `write` on `output`, through the filter `options` describe.
pub fn remux(
    read: Container,
    write: Container,
    source: &mut Source<'_>,
    output: &mut dyn Write,
    options: MediaOptions,
) -> Result<Remuxed, MediaError> {
    let Some(target) = CONTAINERS
        .iter()
        .find(|kindred| kindred.container == write && kindred.writes != 0)
    else {
        return Err(MediaError::unsupported("MPEG-TS is not written"));
    };
    let accepts = move |track: &Track| holds(write, track);
    let mut amendments = Vec::new();
    let mut notes;
    match write {
        Container::Matroska | Container::WebM => {
            let mut writer = MatroskaWriter::new(output, write == Container::WebM);
            let mut filter = Filter::new(&mut writer, options, &accepts, target.name, target.most);
            notes = read_media(read, source, &mut filter)?;
            filter.notes(&mut notes);
            amendments = writer.amendments();
        }
        Container::Ogg | Container::Opus => {
            let mut writer = OggWriter::new(output);
            let mut filter = Filter::new(&mut writer, options, &accepts, target.name, target.most);
            notes = read_media(read, source, &mut filter)?;
            filter.notes(&mut notes);
        }
        Container::Flac | Container::MpegTs => {
            let mut writer = FlacStreamWriter::new(output);
            let mut filter = Filter::new(&mut writer, options, &accepts, target.name, target.most);
            notes = read_media(read, source, &mut filter)?;
            filter.notes(&mut notes);
            if let Some((offset, bytes)) = writer.amendment() {
                amendments.push((
                    offset,
                    bytes,
                    "the FLAC stream's length after the cut (the file states the uncut length and its signature)",
                ));
            }
        }
    }
    Ok(Remuxed { notes, amendments })
}

impl Converter for MediaPair {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let options = MediaOptions::from_copy(&context.options.copy);
        let write = self.write.container;
        let remuxed = match input {
            Input::Rewindable(reader) => {
                let mut file = File(reader);
                let mut source = Source::seekable(&mut file);
                remux(self.read, write, &mut source, output, options)
            }
            Input::Stream(reader) => {
                let mut source = Source::stream(reader);
                remux(self.read, write, &mut source, output, options)
            }
        }?;
        for warning in remuxed.notes.warnings {
            context.warning(warning);
        }
        for loss in remuxed.notes.losses {
            context.loss(self.name, Location::default(), loss);
        }
        for (offset, bytes, what) in remuxed.amendments {
            context.amend(offset, bytes, what);
        }
        Ok(())
    }

    fn copies_streams(&self) -> bool {
        true
    }

    /// The stream-copy options the filter carries out, whatever the two
    /// containers: the tracks kept, tags removed, the stretch cut. A
    /// source that holds no pictures has none to leave out or to mute
    /// beside, and a FLAC file has one track. `--rotate` and `--layout`
    /// are never here: these containers have neither.
    fn options(&self, _from: &'static Format, _to: &'static Format) -> Vec<Setting> {
        let mut options = vec![Setting::StripMetadata, Setting::Start, Setting::End];
        let source = CONTAINERS
            .iter()
            .find(|kindred| kindred.container == self.read);
        let reads = source.map_or(0, |kindred| kindred.reads);
        if reads & (codecs::WEB_VIDEO | codecs::THEORA | codecs::BROADCAST) != 0 {
            options.push(Setting::NoAudio);
            options.push(Setting::NoVideo);
        }
        if self.read != Container::Flac {
            options.push(Setting::AudioTrack);
        }
        options
    }
}

impl MediaPair {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: FIDELITY,
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// Every pair between two containers that share a codec, and each
/// container to itself (a file is cut, muted or stripped without
/// changing its container; `same_format` hands those out), built once.
fn every_pair() -> &'static [MediaPair] {
    static PAIRS: OnceLock<Vec<MediaPair>> = OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = Vec::new();
        for from in &CONTAINERS {
            for to in &CONTAINERS {
                if from.reads & to.writes == 0 {
                    continue;
                }
                let name = format!("{}-to-{}", from.format.id, to.format.id);
                pairs.push(MediaPair {
                    name: Box::leak(name.into_boxed_str()),
                    from: from.format,
                    to: to.format,
                    read: from.container,
                    write: to,
                });
            }
        }
        pairs
    })
}

/// The pairs between two different containers: what the registry lists.
pub fn pairs() -> impl Iterator<Item = &'static MediaPair> {
    every_pair()
        .iter()
        .filter(|pair| pair.from.id != pair.to.id)
}

/// The pair that reads and writes `format`: a file is cut, muted or
/// stripped into its own container, and a Matroska, WebM or Ogg file is
/// rewritten whole (a browser's recording gets its seek index and its
/// length). `None` when `format` is not a container written here, and
/// for a FLAC file with nothing asked (`optioned`): there would be
/// nothing to do.
pub fn same_format(format: &'static Format, optioned: bool) -> Option<&'static Entry> {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    let entries = ENTRIES.get_or_init(|| {
        every_pair()
            .iter()
            .filter(|pair| pair.from.id == pair.to.id)
            .map(MediaPair::entry)
            .collect()
    });
    if format.id == formats::FLAC.id && !optioned {
        return None;
    }
    entries.iter().find(|entry| entry.from.id == format.id)
}

/// Every container's format: what the registry lists.
pub fn containers() -> impl Iterator<Item = &'static Format> {
    CONTAINERS.iter().map(|kindred| kindred.format)
}

/// Whether a container pair reads or writes `format`.
pub fn is_media_format(format: &'static Format) -> bool {
    CONTAINERS
        .iter()
        .any(|kindred| kindred.format.id == format.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_join_containers_that_share_a_codec() {
        let names: Vec<&str> = pairs().map(|pair| pair.name).collect();
        for expected in [
            "mkv-to-webm",
            "webm-to-mkv",
            "webm-to-opus",
            "webm-to-ogg",
            "ogg-to-flac",
            "flac-to-ogg",
            "flac-to-mkv",
            "ts-to-mkv",
            "opus-to-webm",
        ] {
            assert!(names.contains(&expected), "{expected}");
        }
        for absent in ["ts-to-webm", "flac-to-webm", "opus-to-flac", "mkv-to-ts"] {
            assert!(!names.contains(&absent), "{absent}");
        }
        // Two stream copies in a row could carry nothing the direct pair
        // does not: no such path is planned.
        let options = crate::planner::PlanOptions::default();
        let plans = |from: &'static Format, to: &'static Format| {
            crate::registry::plan(from, to, &options, false).is_ok()
        };
        assert!(!plans(&formats::OPUS, &formats::WAV));
        assert!(!plans(&formats::MPEGTS, &formats::WEBM));
        assert!(!plans(&formats::WAV, &formats::OPUS));
        assert!(plans(&formats::WAV, &formats::OGG));
        assert!(plans(&formats::OGG, &formats::WAV));
        assert!(plans(&formats::MKV, &formats::WAV));
        assert!(same_format(&formats::WEBM, false).is_some());
        assert!(same_format(&formats::FLAC, false).is_none());
        assert!(same_format(&formats::FLAC, true).is_some());
        assert!(same_format(&formats::MPEGTS, true).is_none());
        assert!(same_format(&formats::WAV, true).is_none());
    }
}
