//! Every pair that has Matroska, WebM, Ogg, an Opus file, a FLAC file
//! or an MPEG transport stream at one end: one demuxer into the
//! streaming hub (`media::stream`), one muxer out of it, and the filter
//! between them. Nothing is decoded: packets are copied, so a pair
//! exists wherever the two containers share a codec. A video, audio or
//! subtitle track the target cannot hold is not dropped unasked: the
//! copy is refused, naming each such track and the containers that
//! hold it (`StreamsUnsupported`), unless the track was left out
//! (`--no-video`, `--no-audio`, `--no-subtitles`, `--audio-track`) or dropping was asked
//! for (`--drop-unsupported`), which reports each as a loss. A target
//! that is sound alone (Ogg as written here, Opus, FLAC, M4A) leaves
//! pictures and text out by its nature, with a loss each.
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
use crate::converters::subtitles::{self, Added, WithText};
use crate::event::{Context, Event};
use crate::format::formats;
use crate::format::{Format, Setting};
use crate::io::flac::stream::{FlacPacketReader, FlacStreamWriter, read_flac_packets};
use crate::io::isobmff::demux::Mp4Demuxer;
use crate::io::isobmff::mux::Brand;
use crate::io::matroska::{MatroskaReader, MatroskaWriter, read_matroska};
use crate::io::mpegts::{MpegTsReader, read_mpegts};
use crate::io::ogg::{OggReader, OggWriter, read_ogg};
use crate::media::options::{Layout, StreamsUnsupported, UnsupportedStream};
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
    "streams are copied bit for bit, never re-encoded; a file with a video, audio or subtitle track the target container does not hold is refused unless the track is left out or --drop-unsupported drops it (a loss), and a target that is sound alone leaves pictures and subtitles out; into WebM, text subtitles are rewritten as WebVTT, without fonts, sizes and what SubStation Alpha says beside the text; what the target has no place for is dropped (attachments and chapters outside Matroska, tags of single chapters), as is data added to blocks; times are kept to the target's precision (a millisecond in Matroska and WebM)",
);

/// What a FLAC file into FLAC keeps: everything but a cut is the
/// frames as they are.
const FLAC_CUT: Fidelity = Fidelity::Conditional(
    "the frames are copied as they are; a cut (--start, --end) is to the sample, the frames at its two edges decoded and encoded again without loss and every frame's header numbered for the stream cut, the stream description restating its length and MD5 signature; the seek table, cue sheet and application blocks are dropped from a cut",
);

pub struct MediaPair {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    read: Container,
    write: &'static Kindred,
    fidelity: Fidelity,
}

/// Whether `container`, written here, holds `track`.
pub(crate) fn holds(container: Container, track: &Track) -> bool {
    match container {
        Container::Matroska => crate::io::matroska::holds(track, false),
        // Text of any kind, which is written as WebVTT (`Filter`).
        Container::WebM => {
            crate::io::matroska::holds(track, true)
                || (track.kind == Kind::Subtitle && track.codec.dialect().is_some())
        }
        Container::Ogg => crate::io::ogg::holds(track, false),
        Container::Opus => crate::io::ogg::holds(track, true),
        Container::Flac => track.kind == Kind::Audio && track.codec == Codec::Flac,
        Container::MpegTs => false,
    }
}

/// The subtitle files asked to be put into a file of `write`, read;
/// none where it holds no subtitles (the option is no option of the pair).
fn added_into(
    write: Container,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<Vec<Added>, ConvertError> {
    if !holds_text(write) || context.options.copy.subtitles.is_empty() {
        return Ok(Vec::new());
    }
    let files = context.options.copy.subtitles.clone();
    subtitles::read_added(&files, name, context)
}

/// Whether a file of `write` holds subtitles.
fn holds_text(write: Container) -> bool {
    matches!(write, Container::Matroska | Container::WebM)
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

/// Whether a file of `kindred`, as written here, is sound alone: it
/// leaves pictures and text out by its nature, as M4A does.
fn sound_only(kindred: &Kindred) -> bool {
    kindred.writes & (codecs::WEB_VIDEO | codecs::THEORA | codecs::BROADCAST) == 0
}

/// The ids of the containers written here that hold `track` as it is,
/// for a refusal to list: Matroska, WebM, Ogg, Opus and FLAC by what
/// their writers take, MP4, MOV and M4A by whether there is a sample
/// entry for the codec. `iso_source` is the flavor of the file the
/// track was read from when that is MP4's family: a track described
/// there by its own sample entry (a subtitle track, a codec this code
/// does not name) is held by the files of that flavor and no other.
pub fn holdable_in(
    track: &media::Track,
    iso_source: Option<crate::io::isobmff::demux::Flavor>,
) -> Vec<&'static str> {
    use media::TrackKind;
    let mut ids = Vec::new();
    let kind = match track.kind {
        TrackKind::Video => Some(Kind::Video),
        TrackKind::Audio => Some(Kind::Audio),
        // Text crosses; what is no text from an MP4 (closed captions,
        // pictures) has no form in Matroska.
        TrackKind::Subtitle if iso_source.is_none() || track.codec.dialect().is_some() => {
            Some(Kind::Subtitle)
        }
        TrackKind::Subtitle | TrackKind::Other => None,
    };
    if let (Some(kind), Some(codec)) = (kind, bridge::stream_codec(&track.codec)) {
        let stand_in = Track::new(track.id, kind, codec, track.timescale);
        for kindred in &CONTAINERS {
            if kindred.writes != 0 && holds(kindred.container, &stand_in) {
                ids.push(kindred.format.id);
            }
        }
    }
    for (format, _, brand) in iso_formats() {
        let Some(brand) = brand else {
            continue;
        };
        let same_flavor = iso_source == Some(brand.flavor());
        // A codec this code does not name is described by its source's
        // own sample entry, which a file of the other flavor cannot take.
        let described = || {
            let named = same_flavor || !matches!(track.codec, media::Codec::Unknown(_));
            named && crate::io::isobmff::entry::write(track, brand.flavor(), same_flavor).is_ok()
        };
        let held = match track.kind {
            TrackKind::Video => brand != Brand::M4a && described(),
            TrackKind::Audio => described(),
            TrackKind::Subtitle => {
                brand != Brand::M4a && (same_flavor || track.codec.dialect().is_some())
            }
            TrackKind::Other => false,
        };
        if held {
            ids.push(format.id);
        }
    }
    ids
}

/// The refusal of a copy into `target` for `tracks` of the shared
/// model, each with its place among the source's tracks.
pub fn refusal(
    target: &'static str,
    tracks: &[(usize, media::Track)],
    iso_source: Option<crate::io::isobmff::demux::Flavor>,
) -> StreamsUnsupported {
    let streams = tracks
        .iter()
        .map(|(index, track)| UnsupportedStream {
            index: *index,
            kind: track.kind.name(),
            codec: track.codec.name().to_string(),
            holdable_in: holdable_in(track, iso_source),
        })
        .collect();
    StreamsUnsupported {
        target,
        streams,
        nothing_left: false,
    }
}

/// The error of a copy that was refused for streams the target cannot
/// hold, after the event that carries the refusal whole.
pub fn refuse(
    context: &mut Context<'_>,
    converter: &'static str,
    refusal: StreamsUnsupported,
) -> ConvertError {
    let message = refusal.to_string();
    context.emit(Event::StreamsUnsupported { converter, refusal });
    ConvertError::Unsupported(message)
}

/// Why a copy through the filter failed: an error, or the tracks the
/// target cannot hold (their places among the tracks the filter was
/// given, and the tracks).
enum Stopped {
    Error(MediaError),
    /// The tracks, and whether they were dropped as asked with nothing
    /// left to write (`Filter::left_nothing`).
    Unheld(Vec<(usize, Track)>, bool),
}

impl From<MediaError> for Stopped {
    fn from(error: MediaError) -> Stopped {
        Stopped::Error(error)
    }
}

/// The refusal of a copy into `target` for `tracks` of the stream
/// model; with `nothing_left`, the tracks were dropped as asked and
/// nothing was left to write (`Filter::left_nothing`).
pub(crate) fn stream_refusal(
    target: &'static str,
    tracks: &[(usize, Track)],
    nothing_left: bool,
) -> StreamsUnsupported {
    let shared: Vec<(usize, media::Track)> = tracks
        .iter()
        .map(|(index, track)| (*index, bridge::shared_track(track, *index, None)))
        .collect();
    let refusal = refusal(target, &shared, None);
    if nothing_left {
        refusal.left_nothing()
    } else {
        refusal
    }
}

/// Moves the packets of a file of `read` from `source` into a file of
/// `write` on `output`, through the filter `options` describe. A copy
/// refused for a stream `write` cannot hold fails with the refusal's
/// words; a converter (`MediaPair`) hands the refusal itself to its
/// caller as an event.
pub fn remux(
    read: Container,
    write: Container,
    source: &mut Source<'_>,
    output: &mut dyn Write,
    options: MediaOptions,
) -> Result<Remuxed, MediaError> {
    remux_or_stop(read, write, source, output, options, Vec::new()).map_err(|stopped| match stopped
    {
        Stopped::Error(error) => error,
        Stopped::Unheld(tracks, nothing_left) => {
            MediaError::unsupported(stream_refusal(id_of(write), &tracks, nothing_left).to_string())
        }
    })
}

/// The id of the format a container is written as.
fn id_of(container: Container) -> &'static str {
    CONTAINERS
        .iter()
        .find(|kindred| kindred.container == container)
        .map_or("", |kindred| kindred.format.id)
}

fn remux_or_stop(
    read: Container,
    write: Container,
    source: &mut Source<'_>,
    output: &mut dyn Write,
    options: MediaOptions,
    mut added: Vec<Added>,
) -> Result<Remuxed, Stopped> {
    // What a Matroska file says of itself has no place in an Ogg or a
    // FLAC file's comments.
    let matroska = |container| matches!(container, Container::Matroska | Container::WebM);
    let foreign = matroska(read) && !matroska(write);
    write_through(write, output, options, foreign, &mut |sink| {
        read_media(
            read,
            source,
            &mut WithText::new(sink, std::mem::take(&mut added)),
        )
    })
}

/// Writes a file of `write` on `output` from whatever `feed` pushes
/// into the sink it is given: the filter `options` describe, and behind
/// it the container's muxer. `foreign`: the source is a Matroska or MP4
/// file and `write` another family, so the tags that describe the
/// source file itself stay behind (`media::carried`).
fn write_through(
    write: Container,
    output: &mut dyn Write,
    options: MediaOptions,
    foreign: bool,
    feed: &mut dyn FnMut(&mut dyn MediaSink) -> Result<Notes, MediaError>,
) -> Result<Remuxed, Stopped> {
    let Some(target) = CONTAINERS
        .iter()
        .find(|kindred| kindred.container == write && kindred.writes != 0)
    else {
        return Err(MediaError::unsupported("MPEG-TS is not written").into());
    };
    let accepts = move |track: &Track| holds(write, track);
    // The filter between `feed` and a muxer; a copy the filter refused
    // for tracks the target cannot hold stops with those tracks.
    let mut pass = |writer: &mut dyn MediaSink| -> Result<Notes, Stopped> {
        let mut filter = Filter::new(writer, options, &accepts, target.name, target.most)
            .foreign(foreign)
            .target(target.format.id, sound_only(target));
        let fed = feed(&mut filter);
        let unheld = filter.take_refused();
        if !unheld.is_empty() {
            return Err(Stopped::Unheld(unheld, filter.left_nothing()));
        }
        let mut notes = fed?;
        filter.notes(&mut notes);
        Ok(notes)
    };
    let mut amendments = Vec::new();
    let notes;
    match write {
        Container::Matroska | Container::WebM => {
            let mut writer = MatroskaWriter::new(output, write == Container::WebM);
            notes = pass(&mut writer)?;
            amendments = writer.amendments();
        }
        Container::Ogg | Container::Opus => {
            let mut writer = OggWriter::new(output);
            notes = pass(&mut writer)?;
        }
        Container::Flac | Container::MpegTs => {
            let mut writer = FlacStreamWriter::new(output);
            notes = pass(&mut writer)?;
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

/// The tracks of `header` that a copy into `write` with `options`
/// would be refused for, without writing anything: what the filter
/// itself decides, asked ahead of the copy.
fn unheld_ahead(
    write: Container,
    options: MediaOptions,
    header: &crate::media::stream::Header,
) -> Vec<(usize, Track)> {
    let Some(target) = CONTAINERS
        .iter()
        .find(|kindred| kindred.container == write && kindred.writes != 0)
    else {
        return Vec::new();
    };
    let accepts = move |track: &Track| holds(write, track);
    let mut nowhere = crate::media::stream::Collect::default();
    let mut filter = Filter::new(&mut nowhere, options, &accepts, target.name, target.most)
        .target(target.format.id, sound_only(target));
    // Refused or not, nothing is kept of this start.
    let _ = filter.start(header);
    filter.take_refused()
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

/// A demuxer of a Matroska file without the tags that describe the
/// file itself (`media::carried`): what goes into another family.
struct Carried<'d> {
    inner: &'d mut dyn Demuxer,
    media: Media,
}

impl<'d> Carried<'d> {
    fn new(inner: &'d mut dyn Demuxer, foreign: bool) -> Carried<'d> {
        let mut media = inner.media().clone();
        if foreign {
            media::carried::keep_what_crosses(&mut media.metadata);
        }
        Carried { inner, media }
    }
}

impl Demuxer for Carried<'_> {
    fn media(&self) -> &Media {
        &self.media
    }

    fn next_packet(&mut self) -> Result<Option<media::Packet>, media::MediaError> {
        self.inner.next_packet()
    }
}

const INTO_ISO: Fidelity = Fidelity::Conditional(
    "streams are copied bit for bit, never re-encoded, into an MP4, QuickTime or M4A file with its index after the media; a file with a track MP4 has no description for (Vorbis, Theora, MPEG-2 video, subtitles that are pictures) is refused unless the track is left out or --drop-unsupported drops it (a loss), and M4A leaves pictures and subtitles out; text subtitles are rewritten as timed text (tx3g) and keep bold, italic, underline and colour, not positions or style sheets, and cues shown at once are joined; chapters and attached files other than pictures are dropped; video decode times are worked out from the order of the frames where the source has none; a cut (--start, --end) is refused",
);

const FROM_ISO: Fidelity = Fidelity::Conditional(
    "streams are copied bit for bit, never re-encoded; a file with a video, audio or subtitle track the target container does not hold is refused unless the track is left out or --drop-unsupported drops it (a loss), and a target that is sound alone leaves pictures and subtitles out; timed text (tx3g) becomes SubRip in Matroska and WebVTT in WebM, bold, italic, underline and colour kept; chapters, timecode and timed-metadata tracks are dropped, as are the picture's rotation and what only the MP4 sample entry stated (pixel aspect, an ICC profile, a Dolby Vision configuration; the colour's code points and the HDR10 metadata are carried); an edit list becomes a start offset and a codec delay; times are kept to the target's precision (a millisecond in Matroska and WebM)",
);

/// The warning of a copy into MP4, MOV or M4A from another family
/// asked for `--layout faststart`: the index goes last. Said once the
/// file is written, after what the copy itself said.
pub const LAYOUT_CROSSED: &str = "the index is written after the media when the container changes; convert the result into its own format to move it to the front";

/// A pair from one of this module's containers into MP4, MOV or M4A.
pub struct IntoIso {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    read: Container,
    brand: Brand,
    fidelity: Fidelity,
}

impl IntoIso {
    fn run(
        &self,
        source: &mut Source<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut pulled = pull(self.read, source)?;
        let foreign = matches!(self.read, Container::Matroska | Container::WebM);
        let mut held = Carried::new(&mut pulled, foreign);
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
        let notes = pulled.take_notes();
        for warning in notes.warnings {
            context.warning(warning);
        }
        for loss in notes.losses {
            context.loss(self.name, Location::default(), loss);
        }
        // Said of a file written, not of a copy refused or failed.
        if written.is_ok() && context.options.copy.layout == Some(Layout::FastStart) {
            context.warning(LAYOUT_CROSSED);
        }
        written
    }

    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: self.fidelity,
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
        // M4A holds no Vorbis: a file whose sound is Vorbis alone is
        // decoded and its sound encoded as AAC, where the input can be
        // read twice.
        #[cfg(any(feature = "audio", not(feature = "trimmed")))]
        let input = match input {
            Input::Rewindable(reader) if self.brand == Brand::M4a => {
                if vorbis_alone(self.read, reader)? {
                    crate::converters::decoded::decode_into(
                        reader,
                        crate::converters::audio::AudioFormat::M4a,
                        self.name,
                        output,
                        context,
                    )?;
                    context.loss(
                        self.name,
                        Location::default(),
                        "the Vorbis stream, which M4A cannot hold, was decoded and encoded as AAC, with loss".to_string(),
                    );
                    return Ok(());
                }
                Input::Rewindable(reader)
            }
            other => other,
        };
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
        let mut options = vec![
            Setting::AudioTrack,
            Setting::StripMetadata,
            Setting::Layout,
            Setting::DropUnsupported,
        ];
        if self.brand != Brand::M4a {
            options.push(Setting::Rotate);
            options.push(Setting::NoAudio);
            options.push(Setting::NoVideo);
            options.push(Setting::NoSubtitles);
            options.push(Setting::Subtitles);
        }
        // A FLAC file's frames are what `--codec copy` and `flac` keep.
        if self.brand == Brand::M4a && self.read == Container::Flac {
            options.push(Setting::Codec);
        }
        // The encoder's, for Vorbis encoded as AAC.
        #[cfg(any(feature = "audio", not(feature = "trimmed")))]
        if self.fidelity != INTO_ISO {
            options.extend([
                Setting::Quality { default: 80 },
                Setting::Bitrate,
                Setting::Effort,
            ]);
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
    /// The tracks of an MP4, MOV or M4A file that a copy into this
    /// pair's container with `options` is refused for, each with its
    /// place in the file: subtitles that are no text, a codec the stream
    /// model does not name, and
    /// whatever the target's writer does not take. None when dropping
    /// was asked for. A target that is sound alone leaves pictures and
    /// text out by its nature.
    pub(crate) fn unheld(
        &self,
        media: &Media,
        options: MediaOptions,
    ) -> Vec<(usize, media::Track)> {
        use media::TrackKind;
        if options.drop_unsupported {
            return Vec::new();
        }
        let sound_alone = CONTAINERS
            .iter()
            .find(|kindred| kindred.container == self.write)
            .is_some_and(sound_only);
        let (header, lanes, _) = bridge::stream_header(media);
        let mut unheld = Vec::new();
        let mut audio_number = 0u32;
        for (index, (track, lane)) in media.tracks.iter().zip(&lanes).enumerate() {
            if track.kind == TrackKind::Audio {
                audio_number += 1;
            }
            if lane.is_some() {
                continue;
            }
            // No form in the stream model: was it asked for?
            let asked = match track.kind {
                TrackKind::Video => !sound_alone && !options.no_video,
                TrackKind::Audio => {
                    !options.no_audio
                        && options
                            .audio_track
                            .is_none_or(|wanted| wanted == audio_number)
                }
                TrackKind::Subtitle => !sound_alone && !options.no_subtitles && !track.chapters,
                TrackKind::Other => false,
            };
            if asked {
                unheld.push((index, track.clone()));
            }
        }
        // What the filter would refuse of the tracks that do cross.
        for (place, _) in unheld_ahead(self.write, options, &header) {
            let source = lanes
                .iter()
                .position(|lane| lane.is_some_and(|lane| lane.output == place));
            if let Some(index) = source
                && let Some(track) = media.tracks.get(index)
            {
                unheld.push((index, track.clone()));
            }
        }
        crate::order::sort_by_key(&mut unheld, |(index, _)| *index);
        unheld
    }

    /// The flavor of the files read, for a refusal to say where a track
    /// described by its own sample entry is held.
    pub(crate) fn flavor(&self) -> crate::io::isobmff::demux::Flavor {
        match self.from.id {
            "mov" => crate::io::isobmff::demux::Flavor::QuickTime,
            _ => crate::io::isobmff::demux::Flavor::Iso,
        }
    }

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
        let unheld = self.unheld(demuxer.media(), options);
        if !unheld.is_empty() {
            let refusal = refusal(self.to.id, &unheld, Some(self.flavor()));
            return Err(refuse(context, self.name, refusal));
        }
        let mut added = added_into(self.write, self.name, context)?;
        // Out of the MP4 family: what the file says of itself stays.
        let remuxed = write_through(self.write, output, options, true, &mut |sink| {
            let mut sink = WithText::new(sink, std::mem::take(&mut added));
            bridge::drain(&mut demuxer, source, &mut sink)
        });
        let remuxed = match remuxed {
            Ok(remuxed) => remuxed,
            Err(Stopped::Error(error)) => return Err(error.into()),
            // A refusal is not reached here (`unheld` asked the filter
            // the same question); tracks dropped as asked that left
            // nothing to write are.
            Err(Stopped::Unheld(tracks, nothing_left)) => {
                let refusal = stream_refusal(self.to.id, &tracks, nothing_left);
                return Err(refuse(context, self.name, refusal));
            }
        };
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
            Setting::DropUnsupported,
        ];
        if from.id != formats::M4A.id {
            options.push(Setting::NoAudio);
            options.push(Setting::NoVideo);
            options.push(Setting::NoSubtitles);
        }
        if holds_text(self.write) {
            options.push(Setting::Subtitles);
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
                        fidelity: into_iso_fidelity(kindred, brand),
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
        // A FLAC file cut into FLAC: to the sample, the edges encoded
        // again, where the build has the codec.
        #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
        if self.read == Container::Flac && self.write.container == Container::Flac {
            let copy = &context.options.copy;
            if copy.start.is_some() || copy.end.is_some() {
                let mut rewound = input.into_rewindable()?;
                return crate::converters::flac_cut::cut_file(
                    &mut rewound,
                    self.name,
                    output,
                    context,
                );
            }
        }
        let options = MediaOptions::from_copy(&context.options.copy);
        let write = self.write.container;
        let added = added_into(write, self.name, context)?;
        let remuxed = match input {
            Input::Rewindable(reader) => {
                let mut file = File(reader);
                let mut source = Source::seekable(&mut file);
                remux_or_stop(self.read, write, &mut source, output, options, added)
            }
            Input::Stream(reader) => {
                let mut source = Source::stream(reader);
                remux_or_stop(self.read, write, &mut source, output, options, added)
            }
        };
        let remuxed = match remuxed {
            Ok(remuxed) => remuxed,
            Err(Stopped::Error(error)) => return Err(error.into()),
            Err(Stopped::Unheld(tracks, nothing_left)) => {
                let refusal = stream_refusal(self.to.id, &tracks, nothing_left);
                return Err(refuse(context, self.name, refusal));
            }
        };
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
        let mut options = vec![
            Setting::StripMetadata,
            Setting::Start,
            Setting::End,
            Setting::DropUnsupported,
        ];
        let source = CONTAINERS
            .iter()
            .find(|kindred| kindred.container == self.read);
        let reads = source.map_or(0, |kindred| kindred.reads);
        if reads & (codecs::WEB_VIDEO | codecs::THEORA | codecs::BROADCAST) != 0 {
            options.push(Setting::NoAudio);
            options.push(Setting::NoVideo);
            options.push(Setting::NoSubtitles);
        }
        if self.read != Container::Flac {
            options.push(Setting::AudioTrack);
        }
        if holds_text(self.write.container) {
            options.push(Setting::Subtitles);
        }
        options
    }
}

/// What a copy into MP4, MOV or M4A declares: the copy's fidelity, and
/// into M4A from a container that may hold Vorbis, in a build that
/// decodes it, what decoding such a stream and encoding it as AAC loses.
fn into_iso_fidelity(from: &Kindred, brand: Brand) -> Fidelity {
    #[cfg(any(feature = "audio", not(feature = "trimmed")))]
    if brand == Brand::M4a && from.reads & codecs::VORBIS != 0 {
        static ENCODING: OnceLock<Fidelity> = OnceLock::new();
        return *ENCODING.get_or_init(|| {
            let Fidelity::Conditional(copy) = INTO_ISO else {
                return INTO_ISO;
            };
            let text = format!(
                "{copy}; a file whose sound is a Vorbis stream alone, which M4A cannot hold, is decoded and encoded as AAC instead when the input is a file (not a pipe): {}",
                crate::converters::audio::M4A_WRITE
            );
            Fidelity::Conditional(Box::leak(text.into_boxed_str()))
        });
    }
    let _ = (from, brand);
    INTO_ISO
}

/// Whether a file of `read` holds sound alone, Vorbis alone: its header
/// is read, then the input is rewound.
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
fn vorbis_alone(
    read: Container,
    reader: &mut dyn crate::converter::RewindableRead,
) -> Result<bool, ConvertError> {
    let Some(header) = peek_header(read, reader)? else {
        return Ok(false);
    };
    // Subtitles an M4A file leaves out anyway.
    let mut kept = header
        .tracks
        .iter()
        .filter(|track| track.kind != Kind::Subtitle)
        .peekable();
    let any = kept.peek().is_some();
    let vorbis = kept.all(|track| track.kind == Kind::Audio && track.codec == Codec::Vorbis);
    Ok(any && vorbis)
}

/// The header of a file of `read`; the input is rewound after.
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
fn peek_header(
    read: Container,
    reader: &mut dyn crate::converter::RewindableRead,
) -> Result<Option<crate::media::stream::Header>, ConvertError> {
    struct Peek {
        header: Option<crate::media::stream::Header>,
    }
    impl MediaSink for Peek {
        fn start(&mut self, header: &crate::media::stream::Header) -> std::io::Result<()> {
            self.header = Some(header.clone());
            Ok(())
        }
        fn packet(&mut self, _packet: &crate::media::stream::Packet<'_>) -> std::io::Result<()> {
            Ok(())
        }
        fn finish(&mut self) -> std::io::Result<()> {
            Ok(())
        }
        fn done(&self) -> bool {
            self.header.is_some()
        }
    }
    let mut peek = Peek { header: None };
    {
        let mut file = File(&mut *reader);
        let mut source = Source::seekable(&mut file);
        // A file that cannot be read is the copy's to report.
        let _ = read_media(read, &mut source, &mut peek);
    }
    reader.rewind()?;
    Ok(peek.header)
}

impl MediaPair {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: self.fidelity,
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
                // A FLAC file cut into FLAC has its edges encoded again,
                // where the build has the codec.
                let cut_to_the_sample = cfg!(any(
                    all(feature = "audio", feature = "media"),
                    not(feature = "trimmed")
                )) && from.container == Container::Flac
                    && to.container == Container::Flac;
                pairs.push(MediaPair {
                    name: Box::leak(name.into_boxed_str()),
                    from: from.format,
                    to: to.format,
                    read: from.container,
                    write: to,
                    fidelity: if cut_to_the_sample {
                        FLAC_CUT
                    } else {
                        FIDELITY
                    },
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

/// The pair that copies a FLAC file's frames into M4A, whatever else
/// joins the two formats (with the audio family, the pair that encodes
/// AAC): what `--codec copy` and `--codec flac` take.
pub fn flac_into_m4a() -> Option<&'static Entry> {
    static ENTRY: OnceLock<Option<Entry>> = OnceLock::new();
    ENTRY
        .get_or_init(|| {
            let (into, _) = crossings();
            into.iter()
                .find(|pair| pair.from.id == formats::FLAC.id && pair.brand == Brand::M4a)
                .map(IntoIso::entry)
        })
        .as_ref()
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
        /// What the target is called, the most tracks it holds, its
        /// format's id, and whether it is sound alone.
        target: &'static str,
        most: usize,
        id: &'static str,
        sound_only: bool,
    },
    /// Into MP4, MOV or M4A: a demuxer pulled into `Mp4Writer`.
    Iso {
        name: &'static str,
        read: Container,
        brand: Brand,
    },
    /// Out of MP4, MOV, M4A or 3GP: the index read, its samples drained
    /// into the filter and a muxer (`bridge::Drain`). The target as in
    /// `Stream`.
    FromIso {
        pair: &'static FromIso,
        write: Container,
        target: &'static str,
        most: usize,
        sound_only: bool,
    },
}

/// Whether `entry` is `converter`'s: two pairs may join the same
/// formats (M4A into FLAC is a stream copy and, with the audio family,
/// the audio pair, under one name), and only the one planned is run.
fn is(entry: &Entry, converter: &'static dyn Converter) -> bool {
    std::ptr::addr_eq(entry.converter, converter)
}

/// What the planned pair `entry` is made of, when it is one of this
/// module's.
pub(crate) fn route(entry: &Entry) -> Option<Route> {
    let stream = every_pair()
        .iter()
        .find(|pair| is(entry, *pair))
        .map(|pair| Route::Stream {
            name: pair.name,
            read: pair.read,
            write: pair.write.container,
            target: pair.write.name,
            most: pair.write.most,
            id: pair.write.format.id,
            sound_only: sound_only(pair.write),
        });
    let (into, out_of) = crossings();
    stream
        .or_else(|| {
            into.iter()
                .find(|pair| is(entry, *pair))
                .map(|pair| Route::Iso {
                    name: pair.name,
                    read: pair.read,
                    brand: pair.brand,
                })
        })
        .or_else(|| {
            let pair = out_of.iter().find(|pair| is(entry, *pair))?;
            let kindred = CONTAINERS
                .iter()
                .find(|kindred| kindred.container == pair.write && kindred.writes != 0)?;
            Some(Route::FromIso {
                pair,
                write: pair.write,
                target: kindred.name,
                most: kindred.most,
                sound_only: sound_only(kindred),
            })
        })
}

/// Whether a copy out of `read` into `write` crosses out of Matroska's
/// family, so that the tags that describe the source file itself stay
/// behind (`media::carried`).
pub(crate) fn leaves_matroska(read: Container, write: Option<Container>) -> bool {
    let matroska = |container| matches!(container, Container::Matroska | Container::WebM);
    matroska(read) && !write.is_some_and(matroska)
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
        assert!(!plans(&formats::MPEGTS, &formats::WEBM));
        assert!(!plans(&formats::WAV, &formats::OPUS));
        // Through FLAC, which takes its codec: with the audio family.
        let decodes = cfg!(any(feature = "audio", not(feature = "trimmed")));
        assert_eq!(plans(&formats::WAV, &formats::OGG), decodes);
        assert_eq!(plans(&formats::OGG, &formats::WAV), decodes);
        assert_eq!(plans(&formats::MKV, &formats::WAV), decodes);
        // An Opus file's sound is decoded with both families.
        let both = cfg!(any(
            all(feature = "audio", feature = "media"),
            not(feature = "trimmed")
        ));
        assert_eq!(plans(&formats::OPUS, &formats::WAV), both);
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
