//! The media hub: the streams and packets every container reads into and
//! writes from, without decoding them. A demuxer hands a sink the file's
//! shape (`Header`: its tracks, tags, chapters and attachments), then the
//! packets in the order the file stores them, so a file of any length
//! moves between containers in the memory of a few packets.
//!
//! A track's codec is a `Codec`, which maps both to a Matroska CodecID
//! and to an MP4 sample-entry fourcc; its configuration (`private`) is in
//! the form both of those containers store (`avcC`, `hvcC`, `av1C`,
//! `OpusHead`, an AudioSpecificConfig, the Xiph-laced Vorbis headers,
//! `fLaC` and its metadata blocks). A packet's times count in its track's
//! `timescale` (ticks a second).

pub mod bridge;
pub mod buffer;
pub mod codec;
pub mod filter;
pub mod slices;
pub mod xiph;

use std::io;

use super::params::{Light, Mastering};
use crate::audio::Picture;
use crate::audio::metadata::sniff_mime;

pub use crate::audio::{AudioError as MediaError, Metadata, Notes, Tag, TagKey};
pub use codec::Codec;

/// The most tracks a file may declare: Matroska numbers them to 127 in
/// one byte, MPEG-TS programs hold a handful.
pub const MAX_TRACKS: usize = 127;

/// The most bytes one packet may hold: past any real frame (an 8K
/// intra frame is a few megabytes), and the hub's guard against a block
/// size that asks for memory instead.
pub const MAX_PACKET_BYTES: u64 = 256 << 20;

/// The most bytes of codec configuration a track may carry.
pub const MAX_PRIVATE_BYTES: u64 = 16 << 20;

/// The most chapters and attachments a reader keeps.
pub const MAX_ENTRIES: usize = 1 << 16;

/// What a track carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Video,
    Audio,
    Subtitle,
    Other,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Subtitle => "subtitle",
            Kind::Other => "data",
        }
    }
}

/// How a video track's samples map to light: the four code points of
/// ITU-T H.273, which Matroska's `Colour` and MP4's `colr nclx` both
/// store. 2 means "not stated", and so does the reserved zero of the
/// transfer and the primaries; a matrix of zero is RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
    pub matrix: u8,
    pub transfer: u8,
    pub primaries: u8,
    /// 1 limited (broadcast) range, 2 full range, 0 not stated.
    pub range: u8,
}

impl Default for Colour {
    fn default() -> Colour {
        Colour {
            matrix: 2,
            transfer: 2,
            primaries: 2,
            range: 0,
        }
    }
}

impl Colour {
    /// The matrix, transfer and primaries, each where it is stated.
    pub fn codes(&self) -> [Option<u8>; 3] {
        [
            Some(self.matrix).filter(|code| *code != 2),
            Some(self.transfer).filter(|code| !matches!(code, 0 | 2)),
            Some(self.primaries).filter(|code| !matches!(code, 0 | 2)),
        ]
    }

    /// Whether the range is stated, and is the full one.
    pub fn full_range(&self) -> Option<bool> {
        match self.range {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }

    /// Whether anything is stated.
    pub fn states(&self) -> bool {
        self.full_range().is_some() || self.codes().iter().any(Option::is_some)
    }
}

/// The picture of a video track.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Video {
    /// The coded size in pixels.
    pub width: u32,
    pub height: u32,
    /// The size to show the picture at, when it differs from the coded
    /// size (anamorphic video); zero when it does not.
    pub display_width: u32,
    pub display_height: u32,
    /// Quarter turns clockwise a player gives the picture: 0, 90, 180
    /// or 270 (Matroska's projection, read and not written).
    pub rotation: u16,
    pub colour: Option<Colour>,
    /// The display the picture was graded on and its light levels, as
    /// the container states them.
    pub mastering: Option<Mastering>,
    pub light: Option<Light>,
}

/// The sound of an audio track.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Audio {
    /// Samples a second, as the container states it.
    pub sample_rate: f64,
    pub channels: u16,
    /// Bits a sample, when the container states it; zero otherwise.
    pub bit_depth: u16,
}

/// One stream of a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// The track's number in its source, for messages.
    pub id: u32,
    pub kind: Kind,
    pub codec: Codec,
    /// The codec's configuration, in the form Matroska's CodecPrivate
    /// and the MP4 sample entry's configuration box share.
    pub private: Vec<u8>,
    /// Ticks a second of this track's packet times.
    pub timescale: u32,
    /// A BCP 47 or ISO 639-2 language tag; empty when not stated.
    pub language: String,
    pub name: String,
    pub video: Option<Video>,
    pub audio: Option<Audio>,
    /// Nanoseconds every packet lasts, when the track states one length
    /// for all (a constant frame rate).
    pub default_duration: Option<u64>,
    /// Nanoseconds of decoded sound to discard at the start (Opus
    /// pre-skip): packet times are presentation times, so the first
    /// packet of such a track starts this long before zero.
    pub codec_delay: u64,
    /// Nanoseconds a decoder must run before a seek point for its output
    /// to be right (80 ms for Opus).
    pub seek_preroll: u64,
    /// Whether a player picks this track when nothing else decides.
    pub default: bool,
    pub forced: bool,
    /// Subtitles that are not the source's (`media::Track::added`).
    pub added: bool,
    /// Tags of this track alone (Matroska tags aimed at a track, the
    /// comments of a second Ogg stream).
    pub tags: Vec<Tag>,
}

impl Track {
    pub fn new(id: u32, kind: Kind, codec: Codec, timescale: u32) -> Track {
        Track {
            id,
            kind,
            codec,
            private: Vec::new(),
            timescale: timescale.max(1),
            language: String::new(),
            name: String::new(),
            video: None,
            audio: None,
            default_duration: None,
            codec_delay: 0,
            seek_preroll: 0,
            default: true,
            forced: false,
            added: false,
            tags: Vec::new(),
        }
    }

    /// `ticks` of this track's timescale in nanoseconds.
    pub fn to_nanoseconds(&self, ticks: i64) -> i64 {
        rescale(ticks, 1_000_000_000, u64::from(self.timescale))
    }

    /// Nanoseconds in this track's timescale, rounded to the nearest
    /// tick.
    pub fn from_nanoseconds(&self, nanoseconds: i64) -> i64 {
        rescale(nanoseconds, u64::from(self.timescale), 1_000_000_000)
    }

    /// The track as a message names it: `track 2 (audio, Opus)`.
    pub fn describe(&self) -> String {
        format!(
            "track {} ({}, {})",
            self.id,
            self.kind.name(),
            self.codec.name()
        )
    }
}

/// `value * numerator / denominator`, rounded to nearest, without
/// overflow for any file's times.
pub fn rescale(value: i64, numerator: u64, denominator: u64) -> i64 {
    let denominator = i128::from(denominator.max(1));
    let product = i128::from(value) * i128::from(numerator);
    let half = denominator / 2;
    let rounded = if product >= 0 {
        (product + half) / denominator
    } else {
        (product - half) / denominator
    };
    rounded.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// A named point in the file's time.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Chapter {
    /// Nanoseconds from the start.
    pub start: u64,
    pub end: Option<u64>,
    pub title: String,
    pub language: String,
}

/// A file carried inside the file: a font for its subtitles, a cover.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub description: String,
    pub data: Vec<u8>,
}

/// A file's shape: settled before the first packet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Header {
    pub tracks: Vec<Track>,
    /// Tags and cover pictures of the file as a whole.
    pub metadata: Metadata,
    pub chapters: Vec<Chapter>,
    pub attachments: Vec<Attachment>,
    /// Nanoseconds the file lasts, when its source states it.
    pub duration: Option<u64>,
    /// When the file was made, in seconds from 1970, when its source
    /// states it (Matroska's date; read and not written).
    pub created: Option<i64>,
}

impl Header {
    /// The metadata as a file without attachments holds it, and the
    /// attachments it has no place for. Matroska keeps cover art as
    /// attached files: those that are pictures a tag carries join the
    /// metadata's, one named `cover` as the front cover.
    pub fn pictures_as_tags(&self) -> (Metadata, Vec<&Attachment>) {
        let mut metadata = self.metadata.clone();
        let mut left = Vec::new();
        for attachment in &self.attachments {
            let mime = sniff_mime(&attachment.data);
            if mime.is_empty() || !attachment.mime.starts_with("image/") {
                left.push(attachment);
                continue;
            }
            let is_cover = attachment.name.to_ascii_lowercase().starts_with("cover");
            let described = is_cover || !attachment.description.is_empty();
            let mut picture = Picture {
                kind: if is_cover { Picture::FRONT_COVER } else { 0 },
                mime: mime.to_string(),
                description: if described {
                    attachment.description.clone()
                } else {
                    attachment.name.clone()
                },
                data: attachment.data.clone(),
                ..Picture::default()
            };
            picture.measure();
            if !metadata.pictures.contains(&picture) {
                metadata.pictures.push(picture);
            }
        }
        (metadata, left)
    }
}

/// One coded frame (or, for audio, one codec packet) of one track.
#[derive(Debug, Clone, Copy)]
pub struct Packet<'a> {
    /// The index of the packet's track in `Header::tracks`.
    pub track: usize,
    /// When the packet is presented, in its track's timescale.
    pub pts: i64,
    /// When it is decoded, where the source says (MPEG-TS, MP4); the
    /// file's order otherwise.
    pub dts: Option<i64>,
    /// How long it lasts, in its track's timescale, when known.
    pub duration: Option<u64>,
    /// Whether decoding can start here.
    pub keyframe: bool,
    /// Ticks of decoded sound to drop from the packet's end (the last
    /// packet of an Opus or Vorbis stream cut mid-packet).
    pub discard_end: u64,
    pub data: &'a [u8],
    /// Where `data` lies in the source file, when the file holds these
    /// very bytes in one run (a Matroska frame stored plainly): a muxer
    /// writing a plan of the output (`slices`) names the range instead
    /// of the bytes. `None` when the packet was put together or
    /// changed on the way (an Ogg packet across pages, a transport
    /// stream's access unit, a frame that was compressed).
    pub origin: Option<u64>,
}

/// Where packets go as a file is read: `start` once, then `packet` in
/// the file's order, then `finish`. A muxer is a sink; so are the
/// adapters between a demuxer and a muxer (`filter::Filter`).
pub trait MediaSink {
    fn start(&mut self, header: &Header) -> io::Result<()>;

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()>;

    fn finish(&mut self) -> io::Result<()>;

    /// Whether the sink wants nothing more (the span asked for is
    /// over): a demuxer asks between packets and stops reading.
    fn done(&self) -> bool {
        false
    }

    /// Adds what the sink tolerated and what it could not hold to
    /// `notes`; asked once, after `finish`.
    fn notes(&mut self, _notes: &mut Notes) {}

    /// A later link of a chained Ogg file starts on `track`: the
    /// packets of the track that follow are coded with `private`, the
    /// link's own headers. True when the sink takes the link as a new
    /// stream (a decoder made again from `private`, the link's start
    /// skipped by it): then a link of other settings is joined too, so
    /// long as its codec, rate and channels are the track's. False, as
    /// a copy answers, joins only a link whose settings are the first's.
    fn link(&mut self, _track: usize, _private: &[u8]) -> io::Result<bool> {
        Ok(false)
    }

    /// The packets handed over from here on begin in the unit of the
    /// file that starts at `offset` (a Matroska cluster, the transport
    /// packet a PES packet starts in): a place `Steps::jump` goes on
    /// from to hand them over again. Said by the readers that can jump,
    /// for a sink that keeps an index of the file.
    fn unit(&mut self, _offset: u64) {}

    /// Whether the sink, once started, takes the packets of `track`:
    /// those of a track it drops need not be read.
    fn wants(&self, track: usize) -> bool {
        let _ = track;
        true
    }
}

impl<S: MediaSink + ?Sized> MediaSink for &mut S {
    fn wants(&self, track: usize) -> bool {
        (**self).wants(track)
    }

    fn start(&mut self, header: &Header) -> io::Result<()> {
        (**self).start(header)
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        (**self).packet(packet)
    }

    fn finish(&mut self) -> io::Result<()> {
        (**self).finish()
    }

    fn done(&self) -> bool {
        (**self).done()
    }

    fn notes(&mut self, notes: &mut Notes) {
        (**self).notes(notes);
    }

    fn link(&mut self, track: usize, private: &[u8]) -> io::Result<bool> {
        (**self).link(track, private)
    }

    fn unit(&mut self, offset: u64) {
        (**self).unit(offset);
    }
}

/// Whether `error` is a source saying that its next bytes are not here
/// yet (`slices::Window`: a file read a slice at a time). A demuxer's
/// step that fails so has passed nothing on and is taken again, from
/// where it began, once the bytes are in.
pub fn awaits(error: &MediaError) -> bool {
    matches!(error, MediaError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
}

/// A demuxer that reads its input a unit at a time (an element, a page,
/// a frame, a transport packet), so that whoever drives it can stop
/// between units and come back: the push entry points run it to the end
/// (`run`), and `bridge::Pull` runs it until it has a packet to hand
/// out.
pub trait Steps {
    /// Reads the next unit and hands `sink` whatever it completes: the
    /// header, when this unit settles it, and no packet, one, or
    /// several. `false` when the input has nothing more.
    fn step(&mut self, sink: &mut dyn MediaSink) -> Result<bool, MediaError>;

    /// After the last step: starts the sink if no step did, flushes
    /// what was held, and finishes the sink.
    fn end(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError>;

    /// What was tolerated and what was lost so far.
    fn take_notes(&mut self) -> Notes;

    /// Where a seek finds this file's units, once the header is out:
    /// `None` from a demuxer that cannot go on from elsewhere (`jump`).
    fn landmarks(&self) -> Option<Landmarks> {
        None
    }

    /// The pages of `track` in an Ogg file, for a seek to find: `None`
    /// from any other demuxer, before the header is out, and once the
    /// track's first link is over.
    fn pages(&self, _track: usize) -> Option<Pages> {
        None
    }

    /// Goes on from `offset`, the start of a unit (a Matroska cluster,
    /// a transport packet, an Ogg page), dropping what was held of the
    /// units before it: a seek. False from a demuxer that cannot, or
    /// before the header is out.
    fn jump(&mut self, _offset: u64) -> Result<bool, MediaError> {
        Ok(false)
    }
}

/// What a seek in a stream container finds the units of packets by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Landmarks {
    /// Where the first unit of packets starts: Matroska's first
    /// cluster, the first transport packet.
    pub first_unit: u64,
    /// The bytes from one unit's start to the next when all are of one
    /// size (a transport packet's 188, 192 or 204); zero otherwise.
    pub stride: u64,
    /// Matroska: where the Segment's body starts, which cue positions
    /// count from; where the seek head says the Cues lie; and the
    /// nanoseconds of a tick of the block times.
    pub segment: u64,
    pub cues: Option<u64>,
    pub scale: u64,
    /// Matroska: the document type is `webm`.
    pub webm: bool,
}

/// The pages of one track of an Ogg file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pages {
    /// The serial number of the track's stream.
    pub serial: u32,
    /// The serial numbers of every stream that begins the file: a page
    /// of any other is of a later link.
    pub serials: Vec<u32>,
    /// Where the next page read starts.
    pub next: u64,
    /// The number the next page of the track's stream must have.
    pub sequence: u32,
}

/// Runs `demuxer` into `sink` until the input ends or the sink wants no
/// more.
pub fn run(demuxer: &mut dyn Steps, sink: &mut dyn MediaSink) -> Result<Notes, MediaError> {
    while !sink.done() && demuxer.step(sink)? {}
    demuxer.end(sink)?;
    Ok(demuxer.take_notes())
}

/// An error a sink raises for a stream its container cannot hold.
pub use crate::audio::cannot_hold;

/// A sink that keeps everything: tests, and callers that want a small
/// file's packets in memory.
#[derive(Debug, Default)]
pub struct Collect {
    pub header: Header,
    pub packets: Vec<Collected>,
    pub finished: bool,
}

/// A packet `Collect` kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collected {
    pub track: usize,
    pub pts: i64,
    pub dts: Option<i64>,
    pub duration: Option<u64>,
    pub keyframe: bool,
    pub discard_end: u64,
    pub data: Vec<u8>,
}

impl MediaSink for Collect {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        self.header = header.clone();
        Ok(())
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        self.packets.push(Collected {
            track: packet.track,
            pts: packet.pts,
            dts: packet.dts,
            duration: packet.duration,
            keyframe: packet.keyframe,
            discard_end: packet.discard_end,
            data: packet.data.to_vec(),
        });
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.finished = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rescale_rounds_to_nearest_both_sides_of_zero() {
        assert_eq!(rescale(1, 1_000_000_000, 48_000), 20_833);
        assert_eq!(rescale(-312, 1_000_000_000, 48_000), -6_500_000);
        assert_eq!(rescale(6_500_000, 48_000, 1_000_000_000), 312);
        assert_eq!(rescale(-6_500_000, 48_000, 1_000_000_000), -312);
        assert_eq!(rescale(i64::MAX, u64::MAX, 1), i64::MAX);
    }
}
