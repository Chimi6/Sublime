//! The media hub: tracks and packets, the model every container reads
//! into and writes from. A demuxer describes what a file holds (`Media`:
//! its tracks, its tags) and then hands out the tracks' packets; a muxer
//! takes the same description and the same packets. Nothing here decodes:
//! a packet is one coded frame (one access unit, one audio frame) as the
//! codec wrote it, so moving a stream between two containers copies bytes
//! and rewrites the index around them.
//!
//! `DOCS/formats/media.md` is the contract in prose: what each field
//! means, the form of each codec's configuration, and what a container
//! module owes the model. Read it before writing a demuxer or a muxer.

pub mod carried;
pub mod configs;
pub mod index;
pub mod language;
pub mod options;
pub mod params;
pub mod said;
pub mod scan;
pub mod stream;
pub mod webcodecs;

use std::fmt;
use std::io;

use crate::audio::Metadata;
use crate::converter::RewindableRead;
use crate::io::subtitle::Dialect;

/// What a track carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
    /// Anything else a container times against the rest: timecode,
    /// chapters, timed metadata. Carried between containers of one family
    /// and dropped, with a loss, between families.
    Other,
}

impl TrackKind {
    pub fn name(self) -> &'static str {
        match self {
            TrackKind::Video => "video",
            TrackKind::Audio => "audio",
            TrackKind::Subtitle => "subtitle",
            TrackKind::Other => "other",
        }
    }
}

/// The codec of a track's packets. `Track::config` holds the codec's
/// configuration in the one form given here for each, whatever container
/// it came from; these are the forms Matroska's `CodecPrivate` and
/// WebCodecs' `description` use, so both pass through unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Codec {
    /// H.264. Packets are length-prefixed NAL units (not Annex B); the
    /// configuration is an `AVCDecoderConfigurationRecord` (`avcC`'s
    /// payload).
    H264,
    /// HEVC. Length-prefixed NAL units; an
    /// `HEVCDecoderConfigurationRecord` (`hvcC`'s payload).
    Hevc,
    /// AV1. Packets are temporal units of OBUs with sizes ("low-overhead"
    /// form); an `AV1CodecConfigurationRecord` (`av1C`'s payload).
    Av1,
    /// VP8. No configuration.
    Vp8,
    /// VP9. The configuration is the eight bytes of a
    /// `VPCodecConfigurationRecord` after its version and flags (profile,
    /// level, bit depth and subsampling, colour, and a zero length), or
    /// empty when the source had none (Matroska and WebCodecs give none).
    Vp9,
    /// AAC. Packets are raw access units (no ADTS header); the
    /// configuration is an `AudioSpecificConfig`.
    Aac,
    /// Opus. The configuration is the `OpusHead` identification header,
    /// magic included.
    Opus,
    /// FLAC. Packets are FLAC frames; the configuration is `fLaC` and
    /// the metadata blocks, STREAMINFO first (a native file's start).
    Flac,
    /// Apple Lossless. The configuration is the 24-byte
    /// `ALACSpecificConfig` (the "magic cookie" without its box headers).
    Alac,
    /// MPEG-1/2 Layer III. No configuration.
    Mp3,
    /// Dolby Digital. The configuration is `dac3`'s payload, or empty.
    Ac3,
    /// Dolby Digital Plus. The configuration is `dec3`'s payload, or
    /// empty.
    Eac3,
    /// Vorbis. The three headers, Xiph-laced as Matroska stores them.
    Vorbis,
    /// Uncompressed audio: a packet is any whole number of frames, and
    /// `Track::frame` gives the size of one.
    Pcm {
        bits: u8,
        float: bool,
        big_endian: bool,
    },
    /// Timed text (3GPP `tx3g`, Matroska `S_TEXT/UTF8`): a packet is a
    /// `tx3g` sample in ISO BMFF, SubRip text anywhere else.
    /// `io::isobmff::text` converts between the two.
    Text,
    /// WebVTT. A packet is a sample of cue boxes in ISO BMFF, elsewhere
    /// one cue (`io::subtitle::split_webvtt`); the configuration is the
    /// file's header, with its style sheets, or empty.
    WebVtt,
    /// A codec the model has no name for, by the identifier of the
    /// container it came from (`mp4:tmcd`, `mkv:V_MPEG2`). It is carried
    /// to a container of the same family and refused by any other.
    Unknown(String),
}

impl Codec {
    /// The form of text a packet of the codec holds, outside MP4;
    /// `None` for what is not text.
    pub fn dialect(&self) -> Option<Dialect> {
        match self {
            Codec::Text => Some(Dialect::SubRip),
            Codec::WebVtt => Some(Dialect::WebVtt),
            Codec::Unknown(id) if matches!(id.as_str(), "mkv:S_TEXT/ASS" | "mkv:S_TEXT/SSA") => {
                Some(Dialect::Ass)
            }
            _ => None,
        }
    }

    /// The codec's short name, as `sublime` prints it.
    pub fn name(&self) -> &str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
            Codec::Vp8 => "vp8",
            Codec::Vp9 => "vp9",
            Codec::Aac => "aac",
            Codec::Opus => "opus",
            Codec::Flac => "flac",
            Codec::Alac => "alac",
            Codec::Mp3 => "mp3",
            Codec::Ac3 => "ac3",
            Codec::Eac3 => "eac3",
            Codec::Vorbis => "vorbis",
            Codec::Pcm { .. } => "pcm",
            Codec::Text => "text",
            Codec::WebVtt => "webvtt",
            Codec::Unknown(id) => id,
        }
    }

    /// The codec a WebCodecs codec string names (`avc1.64001f`,
    /// `hvc1.1.6.L93.B0`, `av01.0.04M.08`, `vp09.00.10.08`, `mp4a.40.2`,
    /// `opus`, `flac`), by its first part.
    pub fn from_webcodecs(text: &str) -> Option<Codec> {
        let lowered = text.trim().to_ascii_lowercase();
        let family = lowered.split('.').next().unwrap_or("");
        Some(match family {
            "avc1" | "avc3" => Codec::H264,
            "hvc1" | "hev1" => Codec::Hevc,
            "av01" => Codec::Av1,
            "vp09" | "vp9" => Codec::Vp9,
            "vp8" | "vp08" => Codec::Vp8,
            "mp4a" => match lowered.as_str() {
                "mp4a.69" | "mp4a.6b" => Codec::Mp3,
                _ => Codec::Aac,
            },
            "opus" => Codec::Opus,
            "flac" => Codec::Flac,
            "alac" => Codec::Alac,
            "mp3" => Codec::Mp3,
            "vorbis" => Codec::Vorbis,
            "ac-3" => Codec::Ac3,
            "ec-3" => Codec::Eac3,
            _ => return None,
        })
    }
}

/// What a video track states about its pictures.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Video {
    /// The coded picture's size in pixels.
    pub width: u32,
    pub height: u32,
    /// Quarter turns clockwise a player gives the picture before showing
    /// it: 0, 90, 180 or 270. The pictures themselves are not turned.
    pub rotation: u16,
    /// The colour the container states (MP4's `colr`, else the VP9
    /// record; Matroska's `Colour`): what only the stream says is not
    /// here.
    pub colour: Option<stream::Colour>,
    /// The display the picture was graded on and its light levels, as
    /// the container states them.
    pub mastering: Option<params::Mastering>,
    pub light: Option<params::Light>,
}

/// What an audio track states about its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Audio {
    pub sample_rate: u32,
    pub channels: u16,
    /// Bits a sample as the container states them; 0 when it does not
    /// (a lossy codec's is whatever its decoder makes).
    pub bits: u16,
}

/// One entry of a track's edit list: a stretch of the presentation, and
/// what of the track's media plays in it. A track with no edits plays its
/// media from timestamp zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edit {
    /// How long the stretch lasts, in `Media::timescale`.
    pub duration: u64,
    /// The media timestamp it starts from, in the track's timescale;
    /// `None` is a gap (nothing of this track plays).
    pub media_time: Option<i64>,
}

/// One track.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// The container's own number for the track, unique in the file and
    /// never zero. A muxer keeps it when its container can.
    pub id: u32,
    pub kind: TrackKind,
    pub codec: Codec,
    /// The codec's configuration, in the form `Codec` gives for it.
    pub config: Vec<u8>,
    /// Ticks a second of this track's timestamps and durations.
    pub timescale: u32,
    /// The length of the track's media in its timescale, when the
    /// container states it or the demuxer has counted it.
    pub duration: Option<u64>,
    /// ISO 639-2 (`eng`, `jpn`) or a BCP 47 tag; `und` when unstated.
    pub language: String,
    /// The track's title, when it has one.
    pub name: String,
    /// Whether a player should play the track unasked.
    pub enabled: bool,
    /// Of subtitles: whether a player shows this track when nothing else
    /// decides, and whether it is one to show with subtitles off (what is
    /// said in another language than the film's).
    pub default: bool,
    pub forced: bool,
    /// The text track that names an MP4's chapters: not subtitles.
    pub chapters: bool,
    /// A subtitle file put in (`--subtitles`), which leaving the source's
    /// own out does not leave out.
    pub added: bool,
    pub video: Option<Video>,
    pub audio: Option<Audio>,
    /// The edit list; empty when the media plays from its start.
    pub edits: Vec<Edit>,
    /// For a track whose every frame is the same size and length
    /// (uncompressed audio): the bytes and the ticks of one. Such a
    /// track's packets each hold a whole number of frames.
    pub frame: Option<ConstantFrame>,
    /// The track's description exactly as the source container stored
    /// it, for a muxer of the same family to copy: what the model above
    /// does not name (pixel aspect, bit rates) rides here. A
    /// muxer of another family ignores it.
    pub native: Option<Native>,
}

/// The size and length of every frame of a constant track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConstantFrame {
    pub bytes: u32,
    pub ticks: u32,
}

/// A track's description in its source container's own form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Native {
    /// An ISO BMFF or QuickTime sample entry, whole (its size and type
    /// included).
    SampleEntry(Vec<u8>),
    /// A Matroska `TrackEntry` element's payload.
    TrackEntry(Vec<u8>),
}

impl Track {
    /// A track of `kind` with nothing else stated.
    pub fn new(id: u32, kind: TrackKind, codec: Codec, timescale: u32) -> Track {
        Track {
            id,
            kind,
            codec,
            config: Vec::new(),
            timescale,
            duration: None,
            language: "und".to_string(),
            name: String::new(),
            enabled: true,
            default: true,
            forced: false,
            chapters: false,
            added: false,
            video: None,
            audio: None,
            edits: Vec::new(),
            frame: None,
            native: None,
        }
    }
}

/// What a file holds: its tracks and what it carries beside them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Media {
    /// Ticks a second of the presentation's own clock, in which edits
    /// and `duration` are counted. A container without one says 1000.
    pub timescale: u32,
    /// The presentation's length in `timescale`, when known.
    pub duration: Option<u64>,
    pub tracks: Vec<Track>,
    /// Tags and cover art, in the audio hub's model.
    pub metadata: Metadata,
}

/// Where a packet's bytes are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Data {
    /// In the source file: a demuxer of a seekable file gives ranges, so
    /// a remux copies from file to file and never holds a packet.
    Range { offset: u64, length: u64 },
    /// In hand.
    Bytes(Vec<u8>),
}

impl Data {
    pub fn length(&self) -> u64 {
        match self {
            Data::Range { length, .. } => *length,
            Data::Bytes(bytes) => bytes.len() as u64,
        }
    }
}

/// One coded frame of one track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    /// The index of its track in `Media::tracks` (not the track's id).
    pub track: usize,
    /// When the packet is decoded, in the track's timescale. Never
    /// decreases along a track.
    pub dts: i64,
    /// When it is shown. Differs from `dts` only where frames are
    /// reordered (B-frames).
    pub pts: i64,
    /// How long it lasts, in the track's timescale.
    pub duration: u32,
    /// Whether decoding can start here (a sync sample). Every audio
    /// packet of the usual codecs is one.
    pub keyframe: bool,
    pub data: Data,
}

/// Why reading or writing media failed.
#[derive(Debug)]
pub enum MediaError {
    /// The file is not what its format says.
    Malformed(String),
    /// The file is sound but holds what this code does not handle, or
    /// what the target container cannot hold.
    Unsupported(String),
    /// The target container cannot hold these tracks of the source, and
    /// dropping them was not asked for: each with its place among the
    /// source's tracks, from 0. Whoever knows the containers makes the
    /// refusal a caller reads from it
    /// (`options::StreamsUnsupported`).
    Unheld(Vec<(usize, Track)>),
    /// These tracks, which the target container cannot hold, were
    /// dropped as asked (`--drop-unsupported`), and no track was left
    /// to write; each with its place among the source's tracks.
    NothingLeft(Vec<(usize, Track)>),
    Io(io::Error),
}

impl MediaError {
    #[cold]
    pub fn malformed(message: impl Into<String>) -> MediaError {
        MediaError::Malformed(message.into())
    }

    #[cold]
    pub fn unsupported(message: impl Into<String>) -> MediaError {
        MediaError::Unsupported(message.into())
    }
}

impl fmt::Display for MediaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MediaError::Malformed(message) | MediaError::Unsupported(message) => {
                formatter.write_str(message)
            }
            MediaError::Unheld(tracks) => write!(
                formatter,
                "the target container cannot hold {} of the file's tracks",
                tracks.len()
            ),
            MediaError::NothingLeft(tracks) => write!(
                formatter,
                "nothing is left to write: {} of the file's tracks were dropped and no other is kept",
                tracks.len()
            ),
            MediaError::Io(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for MediaError {}

impl From<io::Error> for MediaError {
    fn from(error: io::Error) -> MediaError {
        MediaError::Io(error)
    }
}

impl From<crate::limits::LimitError> for MediaError {
    fn from(error: crate::limits::LimitError) -> MediaError {
        MediaError::Malformed(error.message().to_string())
    }
}

/// A file a demuxer reads from any offset: media files are large and
/// their index may be at either end, so a demuxer asks for the ranges it
/// needs and never for the whole.
pub trait Source {
    /// Fills `buffer` from `offset`, or fails: fewer bytes than asked is
    /// an error (`UnexpectedEof`).
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()>;
    /// The bytes the file holds.
    fn length(&self) -> u64;
}

impl Source for &[u8] {
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        let range = usize::try_from(offset)
            .ok()
            .and_then(|start| Some(start..start.checked_add(buffer.len())?))
            .and_then(|range| self.get(range))
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        buffer.copy_from_slice(range);
        Ok(())
    }

    fn length(&self) -> u64 {
        self.len() as u64
    }
}

/// A converter's rewindable input as a `Source`.
pub struct FileSource<'a> {
    reader: &'a mut dyn RewindableRead,
    length: u64,
    /// Where the reader is, so reading on from there does not seek.
    position: Option<u64>,
}

impl<'a> FileSource<'a> {
    /// `None` when the input cannot say how long it is (it is not a
    /// file).
    pub fn new(reader: &'a mut dyn RewindableRead) -> Option<FileSource<'a>> {
        let length = reader.length()?;
        Some(FileSource {
            reader,
            length,
            position: None,
        })
    }
}

impl Source for FileSource<'_> {
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        if self.position != Some(offset) {
            self.position = None;
            self.reader.seek_to(offset)?;
        }
        let read = self.reader.read_exact(buffer);
        self.position = read.is_ok().then_some(offset + buffer.len() as u64);
        read
    }

    fn length(&self) -> u64 {
        self.length
    }
}

/// Reads a file's tracks' packets, in the order a muxer wants them:
/// by time across tracks, each track's in decoding order.
pub trait Demuxer {
    /// What the file holds. Fixed once the demuxer is opened.
    fn media(&self) -> &Media;
    /// The next packet, or `None` after the last.
    fn next_packet(&mut self) -> Result<Option<Packet>, MediaError>;
}

/// Takes packets: a muxer, mostly. The description of the tracks goes to
/// whatever makes the sink; `data` is the packet's bytes, read by the
/// caller when the packet names a range.
pub trait PacketSink {
    fn packet(&mut self, packet: &Packet, data: &[u8]) -> Result<(), MediaError>;
}

/// Compares two timestamps in different timescales without rounding.
pub fn earlier(left: i64, left_scale: u32, right: i64, right_scale: u32) -> std::cmp::Ordering {
    let left = i128::from(left) * i128::from(right_scale.max(1));
    let right = i128::from(right) * i128::from(left_scale.max(1));
    left.cmp(&right)
}

/// `value` ticks of `from` a second as ticks of `to`, rounded to the
/// nearest.
pub fn rescale(value: i64, from: u32, to: u32) -> i64 {
    let from = i128::from(from.max(1));
    let scaled = i128::from(value) * i128::from(to);
    let rounded = if scaled >= 0 {
        (scaled + from / 2) / from
    } else {
        (scaled - from / 2) / from
    };
    i64::try_from(rounded).unwrap_or(if rounded < 0 { i64::MIN } else { i64::MAX })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webcodecs_strings_name_their_codecs() {
        assert_eq!(Codec::from_webcodecs("avc1.64001f"), Some(Codec::H264));
        assert_eq!(Codec::from_webcodecs("hev1.1.6.L93.B0"), Some(Codec::Hevc));
        assert_eq!(Codec::from_webcodecs("av01.0.04M.08"), Some(Codec::Av1));
        assert_eq!(Codec::from_webcodecs("vp09.00.10.08"), Some(Codec::Vp9));
        assert_eq!(Codec::from_webcodecs("mp4a.40.2"), Some(Codec::Aac));
        assert_eq!(Codec::from_webcodecs("mp4a.6B"), Some(Codec::Mp3));
        assert_eq!(Codec::from_webcodecs("Opus"), Some(Codec::Opus));
        assert_eq!(Codec::from_webcodecs("theora"), None);
    }

    #[test]
    fn timestamps_compare_and_rescale_across_timescales() {
        use std::cmp::Ordering;
        assert_eq!(earlier(1, 2, 500, 1000), Ordering::Equal);
        assert_eq!(earlier(1024, 48_000, 1, 30), Ordering::Less);
        assert_eq!(rescale(48_000, 48_000, 1000), 1000);
        assert_eq!(rescale(1, 3, 1000), 333);
        assert_eq!(rescale(-1, 3, 1000), -333);
        assert_eq!(rescale(i64::MAX, 1, 1000), i64::MAX);
    }

    #[test]
    fn a_slice_is_a_source() {
        let mut source: &[u8] = &[1, 2, 3, 4];
        let mut two = [0u8; 2];
        source.read_at(1, &mut two).unwrap();
        assert_eq!(two, [2, 3]);
        assert!(source.read_at(3, &mut two).is_err());
        assert!(source.read_at(u64::MAX, &mut two).is_err());
        assert_eq!(Source::length(&source), 4);
    }
}
