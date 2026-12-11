//! Every pair that has Matroska, WebM, Ogg, an Opus file, a FLAC file
//! or an MPEG transport stream at one end: one demuxer into the
//! streaming hub (`media::stream`), one muxer out of it, and the filter
//! between them. Nothing is decoded: packets are copied, so a pair
//! exists wherever the two containers share a codec, and a track the
//! target cannot hold is dropped and reported.
//!
//! The pairs that cross into MP4, MOV and M4A (`IntoIso`) and out of
//! them and 3GP (`FromIso`) go through the shared model: a stream
//! demuxer pulled as a `media::Demuxer` (`bridge::Pull`) into
//! `container::write_from`, and `Mp4Demuxer` drained into the filter
//! and a stream muxer (`bridge::drain`). The pairs among MP4, MOV, M4A
//! and 3GP themselves are `converters::container`'s.

use std::io::Write;
use std::sync::OnceLock;

use crate::audio::Source;
use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::source::File;
use crate::event::Context;
use crate::format::formats;
use crate::format::{Format, Setting};
use crate::io::flac::stream::{FlacPacketReader, FlacStreamWriter, read_flac_packets};
use crate::io::isobmff::demux::Mp4Demuxer;
use crate::io::isobmff::mux::Brand;
use crate::io::matroska::{MatroskaReader, MatroskaWriter, read_matroska};
use crate::io::mpegts::{MpegTsReader, read_mpegts};
use crate::io::ogg::{OggReader, OggWriter, read_ogg};
use crate::media::options::Layout;
use crate::media::stream::bridge::{self, Pull};
use crate::media::stream::filter::{Filter, MediaOptions};
use crate::media::stream::{Codec, Kind, MediaError, MediaSink, Notes, Steps, Track};
use crate::media::{self, Demuxer, FileSource, Media};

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
pub(crate) fn holds(container: Container, track: &Track) -> bool {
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
    write_through(write, output, options, &mut |sink| {
        read_media(read, source, sink)
    })
}

/// Writes a file of `write` on `output` from whatever `feed` pushes
/// into the sink it is given: the filter `options` describe, and behind
/// it the container's muxer.
fn write_through(
    write: Container,
    output: &mut dyn Write,
    options: MediaOptions,
    feed: &mut dyn FnMut(&mut dyn MediaSink) -> Result<Notes, MediaError>,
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
            notes = feed(&mut filter)?;
            filter.notes(&mut notes);
            drop(filter);
            amendments = writer.amendments();
        }
        Container::Ogg | Container::Opus => {
            let mut writer = OggWriter::new(output);
            let mut filter = Filter::new(&mut writer, options, &accepts, target.name, target.most);
            notes = feed(&mut filter)?;
            filter.notes(&mut notes);
        }
        Container::Flac | Container::MpegTs => {
            let mut writer = FlacStreamWriter::new(output);
            let mut filter = Filter::new(&mut writer, options, &accepts, target.name, target.most);
            notes = feed(&mut filter)?;
            filter.notes(&mut notes);
            drop(filter);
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

/// A stepping demuxer of a file of `container` over `source`.
pub fn reader<'s, 'a>(container: Container, source: &'s mut Source<'a>) -> Box<dyn Steps + 's>
where
    'a: 's,
{
    match container {
        Container::Matroska | Container::WebM => Box::new(MatroskaReader::new(source)),
        Container::Ogg | Container::Opus => Box::new(OggReader::new(source)),
        Container::Flac => Box::new(FlacPacketReader::new(source)),
        Container::MpegTs => Box::new(MpegTsReader::new(source)),
    }
}

/// A file of `container` over `source` as a demuxer of the shared
/// model: what `container::write_from` and any other `media::Demuxer`
/// consumer reads.
pub fn pull<'s, 'a>(
    container: Container,
    source: &'s mut Source<'a>,
) -> Result<Pull<'s>, media::MediaError>
where
    'a: 's,
{
    Pull::open(reader(container, source))
}

/// The tracks of a demuxer that a file of `brand` can describe, and
/// only those: `container::write_from` refuses a file with a codec MP4
/// has no sample entry for, where the pairs of this module drop the
/// track and say so.
struct Held<'d> {
    inner: &'d mut dyn Demuxer,
    media: Media,
    /// For each of the inner demuxer's tracks, its index here.
    places: Vec<Option<usize>>,
}

/// `media` with only the tracks a file of `brand` can describe, and
/// for each of its tracks its index among those (`None`: dropped, and
/// `notes` says so).
pub(crate) fn described(
    mut media: Media,
    brand: Brand,
    notes: &mut Notes,
) -> (Media, Vec<Option<usize>>) {
    let mut places = Vec::with_capacity(media.tracks.len());
    let mut kept = Vec::new();
    for track in std::mem::take(&mut media.tracks) {
        let streams = matches!(
            track.kind,
            media::TrackKind::Video | media::TrackKind::Audio
        );
        let described =
            !streams || crate::io::isobmff::entry::write(&track, brand.flavor(), false).is_ok();
        if !described {
            notes.lose(format!(
                "the {} track ({}) is dropped: MP4 and QuickTime files do not hold it",
                track.kind.name(),
                track.codec.name()
            ));
            places.push(None);
            continue;
        }
        places.push(Some(kept.len()));
        kept.push(track);
    }
    media.tracks = kept;
    (media, places)
}

impl<'d> Held<'d> {
    fn new(inner: &'d mut dyn Demuxer, brand: Brand, notes: &mut Notes) -> Held<'d> {
        let (media, places) = described(inner.media().clone(), brand, notes);
        Held {
            inner,
            media,
            places,
        }
    }
}

impl Demuxer for Held<'_> {
    fn media(&self) -> &Media {
        &self.media
    }

    fn next_packet(&mut self) -> Result<Option<media::Packet>, media::MediaError> {
        while let Some(mut packet) = self.inner.next_packet()? {
            if let Some(place) = self.places.get(packet.track).copied().flatten() {
                packet.track = place;
                return Ok(Some(packet));
            }
        }
        Ok(None)
    }
}

const INTO_ISO: Fidelity = Fidelity::Conditional(
    "streams are copied bit for bit, never re-encoded, into an MP4, QuickTime or M4A file with its index after the media; a track MP4 has no description for (Vorbis, Theora, MPEG-2 video) and subtitle tracks are dropped, as are chapters and attachments; video decode times are worked out from the order of the frames where the source has none; a cut (--start, --end) is refused",
);

const FROM_ISO: Fidelity = Fidelity::Conditional(
    "streams are copied bit for bit, never re-encoded; a track whose codec the target container does not hold is dropped, as are subtitle, timecode and timed-metadata tracks, the picture's rotation and what only the MP4 sample entry stated (colour, pixel aspect); an edit list becomes a start offset and a codec delay; times are kept to the target's precision (a millisecond in Matroska and WebM)",
);

/// A pair from one of this module's containers into MP4, MOV or M4A.
pub struct IntoIso {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    read: Container,
    brand: Brand,
}

impl IntoIso {
    fn run(
        &self,
        source: &mut Source<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        if context.options.copy.layout == Some(Layout::FastStart) {
            context.warning(
                "the index is written after the media when the container changes; convert the result into its own format to move it to the front",
            );
        }
        let mut pulled = pull(self.read, source)?;
        let mut notes = Notes::default();
        let mut held = Held::new(&mut pulled, self.brand, &mut notes);
        // Every packet comes with its bytes: there are no ranges to
        // read.
        let mut nothing: &[u8] = &[];
        let written = crate::converters::container::write_from(
            &mut held,
            &mut nothing,
            self.brand,
            self.name,
            output,
            context,
        );
        notes.append(pulled.take_notes());
        for warning in notes.warnings {
            context.warning(warning);
        }
        for loss in notes.losses {
            context.loss(self.name, Location::default(), loss);
        }
        written
    }

    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: INTO_ISO,
            tier: Tier::Native,
            converter: self,
        }
    }
}

impl Converter for IntoIso {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        match input {
            Input::Rewindable(reader) => {
                let mut file = File(reader);
                let mut source = Source::seekable(&mut file);
                self.run(&mut source, output, context)
            }
            Input::Stream(reader) => {
                let mut source = Source::stream(reader);
                self.run(&mut source, output, context)
            }
        }
    }

    fn copies_streams(&self) -> bool {
        true
    }

    /// What `container::write_from` honours: the tracks kept, tags
    /// removed, the picture turned, and the index in pieces
    /// (`--layout fragmented`) or after the media. Not a cut.
    fn options(&self, _from: &'static Format, _to: &'static Format) -> Vec<Setting> {
        let mut options = vec![Setting::AudioTrack, Setting::StripMetadata, Setting::Layout];
        if self.brand != Brand::M4a {
            options.push(Setting::Rotate);
            options.push(Setting::NoAudio);
            options.push(Setting::NoVideo);
        }
        options
    }
}

/// A pair from MP4, MOV, M4A or 3GP into one of this module's
/// containers.
pub struct FromIso {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    write: Container,
}

impl FromIso {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: FROM_ISO,
            tier: Tier::Native,
            converter: self,
        }
    }
}

impl Converter for FromIso {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        // A file is read where it lies; a pipe has to be held to be
        // read from both ends (the index may be at either).
        let mut rewound = input.into_rewindable()?;
        let held;
        let mut memory: &[u8];
        let mut file;
        let source: &mut dyn media::Source = match FileSource::new(&mut rewound) {
            Some(source) => {
                file = source;
                &mut file
            }
            None => {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut rewound, &mut bytes)?;
                held = bytes;
                memory = &held;
                &mut memory
            }
        };
        let options = MediaOptions::from_copy(&context.options.copy);
        let mut demuxer = Mp4Demuxer::open(source)?;
        let remuxed = write_through(self.write, output, options, &mut |sink| {
            bridge::drain(&mut demuxer, source, sink)
        })?;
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

    /// The filter's options, as for every pair that ends in one of
    /// these containers.
    fn options(&self, from: &'static Format, _to: &'static Format) -> Vec<Setting> {
        let mut options = vec![
            Setting::StripMetadata,
            Setting::Start,
            Setting::End,
            Setting::AudioTrack,
        ];
        if from.id != formats::M4A.id {
            options.push(Setting::NoAudio);
            options.push(Setting::NoVideo);
        }
        options
    }
}

/// What MP4 and QuickTime hold of the codecs this module's containers
/// carry, and what M4A (sound alone) and 3GP (read only: H.264 and AAC)
/// do.
const ISO_MOVIE: u32 = codecs::WEB_VIDEO | codecs::OPUS | codecs::FLAC | codecs::BROADCAST;
const ISO_SOUND: u32 = codecs::OPUS | codecs::FLAC | codecs::BROADCAST;

/// The ISO BMFF formats: what each reads and writes of those codecs,
/// and the brand written (none for 3GP, which is only read).
fn iso_formats() -> [(&'static Format, u32, Option<Brand>); 4] {
    [
        (&formats::MP4, ISO_MOVIE, Some(Brand::Mp4)),
        (&formats::MOV, ISO_MOVIE, Some(Brand::Mov)),
        (&formats::M4A, ISO_SOUND, Some(Brand::M4a)),
        (&formats::THREE_GP, codecs::BROADCAST, None),
    ]
}

/// Every pair that crosses between this module's containers and the
/// ISO BMFF family, built once: into MP4, MOV and M4A wherever the
/// source may hold a codec they describe, and out of them wherever the
/// target holds one of theirs.
fn crossings() -> &'static (Vec<IntoIso>, Vec<FromIso>) {
    static CROSSINGS: OnceLock<(Vec<IntoIso>, Vec<FromIso>)> = OnceLock::new();
    CROSSINGS.get_or_init(|| {
        let mut into = Vec::new();
        let mut from = Vec::new();
        for (iso, holds, brand) in iso_formats() {
            for kindred in &CONTAINERS {
                if let Some(brand) = brand
                    && kindred.reads & holds != 0
                {
                    let name = format!("{}-to-{}", kindred.format.id, iso.id);
                    into.push(IntoIso {
                        name: Box::leak(name.into_boxed_str()),
                        from: kindred.format,
                        to: iso,
                        read: kindred.container,
                        brand,
                    });
                }
                // A 3GP file's sound is AAC or AMR: nothing a FLAC or
                // Ogg file holds.
                let sound_only = kindred.reads & (codecs::WEB_VIDEO | codecs::BROADCAST) == 0;
                let shares = if iso.id == formats::THREE_GP.id && sound_only {
                    0
                } else {
                    kindred.writes & holds
                };
                if shares != 0 {
                    let name = format!("{}-to-{}", iso.id, kindred.format.id);
                    from.push(FromIso {
                        name: Box::leak(name.into_boxed_str()),
                        from: iso,
                        to: kindred.format,
                        write: kindred.container,
                    });
                }
            }
        }
        (into, from)
    })
}

/// The entries of the pairs that cross into and out of the ISO BMFF
/// family: what the registry lists beside `pairs`.
pub fn crossing_entries() -> impl Iterator<Item = Entry> {
    let (into, from) = crossings();
    into.iter()
        .map(IntoIso::entry)
        .chain(from.iter().map(FromIso::entry))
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

/// What one of this module's pairs is made of, for a copy that runs it
/// a step at a time (`converters::sliced`).
pub(crate) enum Route {
    /// Between two of this module's containers: a demuxer, the filter,
    /// a muxer.
    Stream {
        name: &'static str,
        read: Container,
        write: Container,
        /// What the target is called, and the most tracks it holds.
        target: &'static str,
        most: usize,
    },
    /// Into MP4, MOV or M4A: a demuxer pulled into `Mp4Writer`.
    Iso {
        name: &'static str,
        read: Container,
        brand: Brand,
    },
}

/// The pair that copies `from` into `to`, when this module has it.
pub(crate) fn route(from: &Format, to: &Format) -> Option<Route> {
    let stream = every_pair()
        .iter()
        .find(|pair| pair.from.id == from.id && pair.to.id == to.id)
        .map(|pair| Route::Stream {
            name: pair.name,
            read: pair.read,
            write: pair.write.container,
            target: pair.write.name,
            most: pair.write.most,
        });
    stream.or_else(|| {
        crossings()
            .0
            .iter()
            .find(|pair| pair.from.id == from.id && pair.to.id == to.id)
            .map(|pair| Route::Iso {
                name: pair.name,
                read: pair.read,
                brand: pair.brand,
            })
    })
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
        // Through FLAC, which takes its codec: with the audio family.
        let decodes = cfg!(any(feature = "audio", not(feature = "trimmed")));
        assert_eq!(plans(&formats::WAV, &formats::OGG), decodes);
        assert_eq!(plans(&formats::OGG, &formats::WAV), decodes);
        assert_eq!(plans(&formats::MKV, &formats::WAV), decodes);
        // A FLAC file's frames are copied with no codec.
        assert!(plans(&formats::FLAC, &formats::OGG));
        assert!(plans(&formats::MKV, &formats::FLAC));
        assert!(same_format(&formats::WEBM, false).is_some());
        assert!(same_format(&formats::FLAC, false).is_none());
        assert!(same_format(&formats::FLAC, true).is_some());
        assert!(same_format(&formats::MPEGTS, true).is_none());
        assert!(same_format(&formats::WAV, true).is_none());
    }
}
