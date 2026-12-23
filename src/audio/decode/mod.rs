//! Decoding a file to samples a chunk at a time, without holding the
//! file or its samples: what a page that edits audio asks for. The file
//! is read through a `Window` (`audio::window`: the slices its host has
//! fed, and nothing else), and the samples come out as planar `f32` at
//! the file's own rate, in chunks of the size asked for. An hour of
//! audio decodes in the memory of one slice of the file and one chunk.
//!
//! Three parts, each knowing nothing of the others' insides:
//!
//! - A **packet source** (`Packets`) finds the coded packets of one
//!   stream in a file and says what the stream is (`Described`): the
//!   WAV and AIFF chunk walks (`io::wav::locate`, `io::aiff::locate`
//!   over `pcm::PcmFile`), the FLAC, MP3 and ADTS framers
//!   (`io::flac::packets`, `io::mp3::packets`, `io::aac::packets`), the
//!   packets of an ASF file (`io::asf::packets`), and,
//!   in a build with the media family, the
//!   first audio track of an MP4, MOV, M4A, Matroska, WebM, Ogg or
//!   MPEG-TS file through the containers' own demuxers (`carried`).
//! - A **packet decoder** (`PacketDecoder`) turns one packet into
//!   samples: PCM, FLAC, MP3, AAC, ALAC, WMA, Vorbis and Opus
//!   (`codecs`). `decoder_for` is the list of them; a codec there is no
//!   decoder for is refused by name (`DecodeError::Unsupported`), and
//!   adding one is an `impl PacketDecoder` and a line in that list.
//! - The **reading** (`reader::Reading`) drives the two: it sniffs the
//!   file, describes it (`Info`, which is all a probe asks for), seeks
//!   to the first frame wanted, decodes, cuts the first and last chunk
//!   to the frame, and stops between any two reads to ask for more of
//!   the file.
//!
//! Times count in frames of the file's rate along two lines. The decode
//! line is what a decoder puts out from the stream's first packet on.
//! The presentation line is the audio itself: the decode line less its
//! `lead` (what an encoder put before the audio, and what a decoder's
//! filters hold back), ended where the stream says the audio ends.

pub mod codecs;
pub mod pcm;
pub mod reader;
pub mod refused;

#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub mod carried;

use std::cell::RefCell;
use std::fmt;
use std::io::{self, Read};
use std::rc::Rc;

use super::pcm::Endian;
use super::source::Seekable;
use super::window::{Front, Window};
use super::{AudioError, Layout, Metadata, SampleFormat};

pub use reader::{Info, Options, Reading, Step, decode_slice, probe_slice};

/// Why a file could not be described or decoded. `code` is the name a
/// host is given for each.
#[derive(Debug)]
pub enum DecodeError {
    /// The file is sound and holds audio there is no decoder for.
    Unsupported {
        /// The codec's name (`aac`, `opus`, `Microsoft ADPCM`).
        codec: String,
        message: String,
    },
    /// The file is not what its format says.
    Damaged(String),
    /// The file is no audio file, or holds no audio.
    NotAudio(String),
    /// The span asked for is none of the file's.
    RangeInvalid(String),
    /// The source failed; a read that waits for bytes (`waits`) is not
    /// a failure.
    Io(io::Error),
    /// A packet's bytes end inside it. Only between a source and a
    /// decoder: the reading asks the source for more, or says the file
    /// is damaged.
    Incomplete,
}

impl DecodeError {
    #[cold]
    #[inline(never)]
    pub fn damaged(message: impl Into<String>) -> DecodeError {
        DecodeError::Damaged(message.into())
    }

    #[cold]
    #[inline(never)]
    pub fn unsupported(codec: impl Into<String>, message: impl Into<String>) -> DecodeError {
        DecodeError::Unsupported {
            codec: codec.into(),
            message: message.into(),
        }
    }

    /// The error's name for a host.
    pub fn code(&self) -> &'static str {
        match self {
            DecodeError::Unsupported { .. } => "codec-unsupported",
            DecodeError::Damaged(_) | DecodeError::Incomplete => "damaged",
            DecodeError::NotAudio(_) => "not-audio",
            DecodeError::RangeInvalid(_) => "range-invalid",
            DecodeError::Io(_) => "failed",
        }
    }

    /// The codec an `Unsupported` names.
    pub fn codec(&self) -> Option<&str> {
        match self {
            DecodeError::Unsupported { codec, .. } => Some(codec),
            _ => None,
        }
    }

    /// Whether this is a read waiting for bytes that are not fed yet:
    /// the step that met it is taken again once they are.
    pub fn waits(&self) -> bool {
        matches!(self, DecodeError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Unsupported { message, .. } => formatter.write_str(message),
            DecodeError::Damaged(message) => formatter.write_str(message),
            DecodeError::NotAudio(message) => formatter.write_str(message),
            DecodeError::RangeInvalid(message) => formatter.write_str(message),
            DecodeError::Io(error) => write!(formatter, "{error}"),
            DecodeError::Incomplete => formatter.write_str("the file ends inside a packet"),
        }
    }
}

impl std::error::Error for DecodeError {}

impl From<io::Error> for DecodeError {
    fn from(error: io::Error) -> DecodeError {
        DecodeError::Io(error)
    }
}

impl From<AudioError> for DecodeError {
    fn from(error: AudioError) -> DecodeError {
        match error {
            AudioError::Io(error) => DecodeError::Io(error),
            AudioError::Malformed(message) => DecodeError::Damaged(message),
            AudioError::Unsupported(message) => DecodeError::Unsupported {
                codec: String::new(),
                message,
            },
        }
    }
}

/// How uncompressed samples lie in a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcmLayout {
    pub format: SampleFormat,
    /// Bytes one sample takes: 1 to 4 for an integer, 4 or 8 a float.
    pub bytes: usize,
    pub endian: Endian,
    /// One-byte samples run 0 to 255 around 128.
    pub offset_binary: bool,
}

/// What a stream's packets are coded with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Coding {
    /// Uncompressed: a packet is any whole number of frames.
    Pcm(PcmLayout),
    /// A packet is a FLAC frame; the setup is the stream description
    /// (STREAMINFO's 34 bytes, or `fLaC` and the metadata blocks with
    /// it first, as Matroska and MP4 store it).
    Flac,
    /// A packet is an MPEG Layer III frame, header included. No setup.
    Mp3,
    /// AAC (LC, or the LC core of HE-AAC): the setup is an
    /// AudioSpecificConfig. A packet is one raw access unit, or with
    /// `adts` a whole ADTS frame, header included (a `.aac` file).
    Aac { adts: bool },
    /// Apple Lossless: the setup is the ALACSpecificConfig (the magic
    /// cookie), bare or in its box.
    Alac,
    /// Vorbis: the setup is the three header packets, Xiph-laced.
    Vorbis,
    /// Opus: the setup is the `OpusHead`.
    Opus,
    /// Windows Media Audio 1 or 2: the setup is the WAVEFORMATEX and
    /// what follows it. A packet is one or more of the codec's packets,
    /// end to end; an empty one, after the last, gives the last overlap.
    Wma,
    /// A codec there is no decoder for, by the name a host is given.
    Other(String),
}

impl Coding {
    /// Whether the codec gives back the source's samples, whose bit
    /// depth is then the source's.
    pub fn is_lossless(&self) -> bool {
        matches!(self, Coding::Pcm(_) | Coding::Flac | Coding::Alac)
    }

    /// The codec's name for a host: `pcm`, `flac`, `mp3`, `aac`.
    pub fn name(&self) -> &str {
        match self {
            Coding::Pcm(_) => "pcm",
            Coding::Flac => "flac",
            Coding::Mp3 => "mp3",
            Coding::Aac { .. } => "aac",
            Coding::Alac => "alac",
            Coding::Vorbis => "vorbis",
            Coding::Opus => "opus",
            Coding::Wma => "wma",
            Coding::Other(name) => name,
        }
    }
}

/// What a decoder is made from.
#[derive(Debug, Clone, Copy)]
pub struct Setup<'a> {
    pub coding: &'a Coding,
    /// The codec's own configuration, as its container stores it;
    /// empty for a codec that has none.
    pub private: &'a [u8],
    /// What the container states of the stream: a decoder whose setup
    /// says otherwise goes by its setup.
    pub sample_rate: u32,
    pub channels: u16,
}

/// Decoded samples, a `Vec` for each channel, all of one length.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Planar {
    pub channels: Vec<Vec<f32>>,
}

impl Planar {
    pub fn new(channels: usize) -> Planar {
        Planar {
            channels: vec![Vec::new(); channels],
        }
    }

    /// The frames held.
    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    pub fn clear(&mut self) {
        for channel in &mut self.channels {
            channel.clear();
        }
    }

    /// Adds interleaved samples, each through `convert`: as many whole
    /// frames as `interleaved` holds for the channels there are.
    pub fn spread<T: Copy>(&mut self, interleaved: &[T], convert: impl Fn(T) -> f32) {
        let count = self.channels.len();
        if count == 0 {
            return;
        }
        let frames = interleaved.len() / count;
        for (index, channel) in self.channels.iter_mut().enumerate() {
            let samples = interleaved.iter().skip(index).step_by(count).take(frames);
            channel.extend(samples.map(|sample| convert(*sample)));
        }
    }

    /// Adds frames `from..to` of `other`, which has the same channels.
    pub fn append(&mut self, other: &Planar, from: usize, to: usize) {
        for (channel, source) in self.channels.iter_mut().zip(&other.channels) {
            if let Some(samples) = source.get(from..to) {
                channel.extend_from_slice(samples);
            }
        }
    }
}

/// The factor that takes a signed integer sample of `bits` bits to full
/// scale at 1.0: a 16-bit sample is divided by 32768.
pub fn full_scale(bits: u32) -> f32 {
    let shift = bits.clamp(1, 32) - 1;
    1.0 / (1u64 << shift) as f32
}

/// A decoder of one codec: packets in, samples out. Made from the
/// stream's setup, handed the stream's packets in order, and reset when
/// the next packet does not follow the last (a seek).
///
/// To add a codec: write its decoder as a module of its own under
/// `src/io/<codec>/`, implement this trait for it in `codecs.rs` (or
/// beside the decoder), name it in `Coding`, and add its line to
/// `decoder_for`, to `codecs::decoded_rate` when its decoder's rate is
/// not what a container states, and, for the containers, to
/// `carried::shared_coding` and `StreamPackets::open`.
pub trait PacketDecoder {
    /// A decoder for the stream `setup` describes. `Unsupported` for a
    /// stream of this codec the decoder does not take (a profile, a
    /// channel layout), `Damaged` for a setup that is not one.
    fn new(setup: &Setup<'_>) -> Result<Self, DecodeError>
    where
        Self: Sized;

    /// Frames a second of what `decode` puts out.
    fn sample_rate(&self) -> u32;

    /// The channels of what `decode` puts out: `out` has this many.
    fn channels(&self) -> u16;

    /// Decodes the packet at the start of `packet` and adds its frames
    /// to `out`, full scale at 1.0, not clipped. Returns the bytes the
    /// packet took: all of `packet` for a packet a container framed,
    /// and for a stream that frames itself (FLAC in its own file,
    /// handed bytes that run on past the frame) the frame's length.
    /// `Incomplete` when the bytes end inside the packet.
    ///
    /// A packet that cannot be decoded and can be stepped over (a
    /// damaged MP3 frame) is silence of its length, not an error; an
    /// error ends the decoding.
    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError>;

    /// The frames `packet` decodes to, read from its header without
    /// decoding it: a seek counts packets by it. `None` when the
    /// packet does not say.
    fn frames_in(&self, packet: &[u8]) -> Option<u32>;

    /// The frames `packet` decodes to when it follows `before`: for a
    /// codec whose packets' lengths hang on the packet before (Vorbis),
    /// which `frames_in` cannot say. `None` when the two do not say.
    fn frames_after(&self, _before: &[u8], packet: &[u8]) -> Option<u32> {
        self.frames_in(packet)
    }

    /// Whether the first packet after a `reset` decodes to nothing, only
    /// starting the overlap the next is finished with.
    fn starts_empty(&self) -> bool {
        false
    }

    /// Forgets everything carried from packet to packet: the next
    /// packet does not follow the last.
    fn reset(&mut self);

    /// `reset`, told the decode-line frame the next packet starts at: for
    /// a decoder part of whose output goes by its place in the stream
    /// (WMA's noise), so that it is the same wherever the decoding
    /// started.
    fn reset_at(&mut self, _frame: u64) {
        self.reset();
    }

    /// The packets before a seek point that must be decoded, and their
    /// output thrown away, for the output from the seek point on to be
    /// what decoding from the start gives (a bit reservoir, an
    /// overlap). Zero for a codec whose packets stand alone.
    fn warmup(&self) -> u32 {
        0
    }

    /// Whether the stream's first packet is decoded (and its output
    /// thrown away) before a seek: it carries what later packets only
    /// restate now and then, and `reset` keeps (HE-AAC's band
    /// replication header and parametric stereo's modes).
    fn primes(&self) -> bool {
        false
    }

    /// What of the stream the decoder leaves out or could not decode so
    /// far (HE-AAC's band replication, damaged packets made silence),
    /// each said once: for the host's warnings.
    fn notes(&self) -> Vec<String> {
        Vec::new()
    }

    /// Where the channels of what `decode` puts out are meant to sound,
    /// in WAV's order: what a conversion writes beside the samples.
    fn layout(&self) -> Layout {
        Layout::implied(self.channels())
    }
}

/// The decoder for a stream, or that there is none for its codec.
pub fn decoder_for(setup: &Setup<'_>) -> Result<Box<dyn PacketDecoder>, DecodeError> {
    Ok(match setup.coding {
        Coding::Pcm(_) => Box::new(codecs::PcmDecoder::new(setup)?),
        Coding::Flac => Box::new(codecs::FlacDecoder::new(setup)?),
        Coding::Mp3 => Box::new(codecs::Mp3Decoder::new(setup)?),
        Coding::Aac { .. } => Box::new(codecs::AacDecoder::new(setup)?),
        Coding::Alac => Box::new(codecs::AlacDecoder::new(setup)?),
        Coding::Vorbis => codecs::vorbis(setup)?,
        Coding::Opus => Box::new(codecs::OpusDecoder::new(setup)?),
        Coding::Wma => Box::new(codecs::WmaDecoder::new(setup)?),
        Coding::Other(name) => {
            let message = refused::words(name, setup.private)
                .unwrap_or_else(|| format!("{name} audio is not decoded in this build"));
            return Err(DecodeError::unsupported(name.clone(), message));
        }
    })
}

/// A warning's name for a host, from its words (`PacketDecoder::notes`
/// and the reading's warnings): `he-aac-core-only`, `he-aac-ps-left-out`,
/// `aac-channel-left-out`, `aac-coupling-left-out`,
/// `aac-damaged-silence`, `wma-damaged-silence`, `packets-dropped`,
/// `opus-concealed`, `ogg-links-dropped`, `ogg-start-by-position`,
/// `asf-start-by-time`, `asf-cut-short`, and
/// `decoder-note` for any other. The words stay the decoders'; a new
/// note gets its name here (`tests::every_note_has_a_name`).
pub fn warning_code(message: &str) -> &'static str {
    if message.starts_with("the stream has spectral band replication") {
        "he-aac-core-only"
    } else if message.starts_with("the stream has parametric stereo") {
        "he-aac-ps-left-out"
    } else if message.starts_with("a link of the chained file is coded otherwise") {
        "ogg-links-dropped"
    } else if message.starts_with("the stream has a channel its setup does not list") {
        "aac-channel-left-out"
    } else if message.starts_with("the stream's coupling channel") {
        "aac-coupling-left-out"
    } else if message.ends_with("damaged AAC packets are silence") {
        "aac-damaged-silence"
    } else if message.ends_with("damaged WMA frames are silence") {
        "wma-damaged-silence"
    } else if message.ends_with("packets whose framing is damaged are dropped") {
        "packets-dropped"
    } else if message.contains("Opus frames were empty or switched modes") {
        "opus-concealed"
    } else if message.starts_with("the start was found by the Ogg pages' positions") {
        "ogg-start-by-position"
    } else if message.starts_with("the start was found by the times of the ASF file") {
        "asf-start-by-time"
    } else if message.starts_with("the file is cut short:") {
        "asf-cut-short"
    } else {
        "decoder-note"
    }
}

/// Whether a note says how the work was done and not that anything is
/// wrong with it. A healthy file's jump is no loss, and a warning said of
/// every file is read by nobody.
pub fn is_remark(message: &str) -> bool {
    matches!(
        warning_code(message),
        "ogg-start-by-position" | "asf-start-by-time"
    )
}

/// What a packet source says of its stream, settled before the first
/// packet.
#[derive(Debug, Clone, PartialEq)]
pub struct Described {
    /// The file's format: `wav`, `aiff`, `flac`, `mp3`, `mp4`, `mov`,
    /// `matroska`, `webm`, `ogg`, `mpegts`, `asf`.
    pub container: &'static str,
    pub coding: Coding,
    /// The codec's setup, for `Setup::private`.
    pub private: Vec<u8>,
    pub sample_rate: u32,
    pub channels: u16,
    /// Bits a sample, where the file states them (a lossy codec's are
    /// whatever its decoder makes).
    pub bits: Option<u16>,
    /// Frames on the decode line before the audio starts.
    pub lead: u64,
    /// Frames of audio, when the file says exactly: the decoding stops
    /// there. `None` decodes to the last packet.
    pub frames: Option<u64>,
    /// Seconds of audio when `frames` is not known: what the container
    /// states, or with `estimated` what the file's size suggests.
    pub duration: Option<f64>,
    pub estimated: bool,
    /// Where the first frame given sits on the file's own clock, in
    /// microseconds: zero for a file that is audio alone, an MP4's
    /// edit list and late start folded in, and none where only the
    /// packets' times would say (Matroska, Ogg, MPEG-TS).
    pub start_us: Option<i64>,
}

/// One packet as a source hands it out.
#[derive(Debug, Clone, Copy)]
pub struct Packet<'a> {
    pub data: &'a [u8],
    /// The stream frames itself: `data` starts at a packet and runs
    /// past its end, or ends short of it (`Packets::grow`).
    pub open: bool,
    /// Frames of what the packet decodes to that are dropped from its
    /// end: the padding the last packet of an Opus or Vorbis stream
    /// was cut in (Matroska's DiscardPadding, the last Ogg page's
    /// position).
    pub trim_end: u64,
    /// The packet starts a later link of a chained Ogg file, coded with
    /// this setup: the decoder is made again from it before the packet
    /// is decoded.
    pub restart: Option<&'a [u8]>,
    /// With `restart`, the frames to drop from the start of what the
    /// link decodes to (its pre-skip, its first page's start cut): they
    /// are not on the decode line.
    pub trim_start: u64,
}

/// What a file holds beside the stream decoded, for a conversion to
/// keep or to say it left out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Beside {
    /// The file's tags and pictures.
    pub metadata: Metadata,
    /// A line for each track (and the chapters) the decoding leaves out.
    pub left_out: Vec<String>,
}

/// The packets of one audio stream of a file read through a `Window`.
/// Every call that reads may fail with a wait (`DecodeError::waits`)
/// and is then made again, once the bytes are fed, to go on from where
/// it was: nothing a call did before it waited is lost or done twice.
pub trait Packets {
    /// Reads what describes the stream. Called first, until it
    /// answers.
    fn open(&mut self) -> Result<Described, DecodeError>;

    /// Moves to the packet that holds frame `frame` of the decode
    /// line, less the `decoder.warmup()` packets before it; a source
    /// that cannot go there exactly stops at any packet before it. The
    /// decode-line frame the packet now next starts at.
    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError>;

    /// The packet now next: the same one until `advance`. `None` after
    /// the last.
    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError>;

    /// More bytes for an open packet that ended short. False when the
    /// file has no more.
    fn grow(&mut self) -> Result<bool, DecodeError> {
        Ok(false)
    }

    /// The packet handed out was `taken` bytes long: on to the next.
    /// Never waits: the packet was decoded before it is called, and a
    /// wait here would have it decoded twice.
    fn advance(&mut self, taken: usize) -> Result<(), DecodeError>;

    /// What the file holds beside the stream, once open: a container's
    /// tags and the tracks it has besides.
    fn beside(&self) -> Beside {
        Beside::default()
    }

    /// Bytes met so far where a packet was looked for that are none (a
    /// tag aside), and whether the last packet is cut short and dropped:
    /// for a source that finds its packets in the file's bytes.
    fn passed(&self) -> (u64, bool) {
        (0, false)
    }

    /// What the file's reader passed over or could not read so far,
    /// each said once.
    fn notes(&self) -> Vec<String> {
        Vec::new()
    }
}

/// A file behind a `Window`, read at offsets: what the sources written
/// here read through.
pub struct Bytes {
    window: Rc<RefCell<Window>>,
    front: Front,
    /// What the window asks for at a time when reading on.
    chunk: u64,
}

impl Bytes {
    pub fn new(window: Rc<RefCell<Window>>, chunk: u64) -> Bytes {
        Bytes {
            front: Front::new(window.clone()),
            window,
            chunk,
        }
    }

    pub fn window(&self) -> Rc<RefCell<Window>> {
        self.window.clone()
    }

    pub fn length(&self) -> u64 {
        self.window.borrow().length()
    }

    /// Reads at `offset` until `buffer` is full or the file ends; the
    /// bytes read. All of them or, with a wait, none.
    pub fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> Result<usize, DecodeError> {
        self.front.seek_to(offset)?;
        let read = self.front.read(buffer)?;
        Ok(read)
    }

    /// Fills `buffer` from `offset`; the file ending first is damage.
    pub fn exact_at(&mut self, offset: u64, buffer: &mut [u8]) -> Result<(), DecodeError> {
        let read = self.read_at(offset, buffer)?;
        if read < buffer.len() {
            return Err(DecodeError::damaged("the file ends inside a chunk"));
        }
        Ok(())
    }

    /// A step is done: what was fed for it may be let go.
    pub fn progress(&self) {
        self.window.borrow_mut().progress();
    }

    /// Asks for little at a time (a seek that jumps about), or for the
    /// usual again.
    pub fn sparing(&self, bytes: Option<u64>) {
        let chunk = bytes.unwrap_or(self.chunk);
        self.window.borrow_mut().set_chunk(chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::warning_code;

    /// The notes the decoders write (`codecs.rs`, `io::aac::decode`), as
    /// they word them, each to its name. HE-AAC's is checked on a real
    /// stream in `tests/decode_suite.rs`.
    #[test]
    fn every_note_has_a_name() {
        let notes = [
            (
                "the stream has spectral band replication (HE-AAC) that is not decoded: it first appears after the stream's first frame, or keeps the core's sampling rate, so its AAC-LC core is given alone and the audio has nothing above a quarter of the stream's stated rate",
                "he-aac-core-only",
            ),
            (
                "the stream has parametric stereo that its setup rules out or its first frame did not have, which is left out: the audio is mono",
                "he-aac-ps-left-out",
            ),
            (
                "a link of the chained file is coded otherwise than the first (another codec, rate or channels, or for a copy other settings): it and the links after it are dropped",
                "ogg-links-dropped",
            ),
            (
                "the stream has a channel its setup does not list, which is left out",
                "aac-channel-left-out",
            ),
            (
                "the stream's coupling channel, which adds to other channels, is left out",
                "aac-coupling-left-out",
            ),
            ("3 damaged AAC packets are silence", "aac-damaged-silence"),
            (
                "2 packets whose framing is damaged are dropped",
                "packets-dropped",
            ),
            (
                "4 Opus frames were empty or switched modes without a redundant frame; libopus conceals them, here they are silence or start cold",
                "opus-concealed",
            ),
            (
                "the start was found by the Ogg pages' positions without reading all before it: if pages are missing there, what is given lies later than in a whole decode",
                "ogg-start-by-position",
            ),
            ("2 damaged WMA frames are silence", "wma-damaged-silence"),
            (
                "the start was found by the times of the ASF file's packets without reading all before it: if packets are missing there, what is given lies later than in a whole decode",
                "asf-start-by-time",
            ),
            (
                "the file is cut short: 7 of the data packets its header counts are there",
                "asf-cut-short",
            ),
            ("anything else", "decoder-note"),
        ];
        for (note, code) in notes {
            assert_eq!(warning_code(note), code, "{note}");
        }
    }
}
