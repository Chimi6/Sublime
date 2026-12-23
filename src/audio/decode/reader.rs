//! The reading: a file told apart, described, sought in and decoded a
//! chunk at a time, by whoever feeds it the file (`Reading`), and the
//! same for a file already in memory (`decode_slice`, `probe_slice`).

use std::cell::RefCell;
use std::rc::Rc;

use super::pcm::PcmFile;
use super::refused::Refused;
use super::{
    Beside, Bytes, DecodeError, Described, PacketDecoder, Packets, Planar, Setup, decoder_for,
};
use crate::audio::Layout;
use crate::audio::window::Window;
use crate::audio::{MAX_BLOCK_SAMPLES, MAX_CHANNELS};
use crate::io::aac::packets::{self as adts, AdtsPackets};
use crate::io::aiff::locate::AiffLocate;
use crate::io::asf::{self, AsfPackets};
use crate::io::flac::packets::FlacPackets;
use crate::io::id3;
use crate::io::mp3::packets::{self as mp3, Mp3Packets};
use crate::io::wav::locate::WavLocate;

/// The frames of a chunk when none are asked for.
pub const CHUNK_FRAMES: usize = 1 << 16;

/// The bytes of the file asked for at a time when none are said: what
/// its host reads and the window holds.
pub const SOURCE_CHUNK: u64 = 1 << 20;

/// The bytes of a file's start it is told apart by.
const SNIFF_BYTES: usize = 1 << 12;

/// How a file is read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// Seconds into the audio the first frame wanted lies; none is the
    /// start.
    pub start: Option<f64>,
    /// Seconds into the audio the frame after the last wanted lies;
    /// none is the end.
    pub end: Option<f64>,
    /// The frames of every chunk but the last.
    pub chunk_frames: usize,
    /// Describe the file and decode nothing.
    pub probe: bool,
    /// The bytes of the file asked for at a time.
    pub source_chunk: u64,
    /// The audio track decoded, from one, of a file that has several;
    /// none is the first.
    pub track: Option<u32>,
    /// Hand out the stream's packets as they are, not decoded
    /// (`Step::Packet`): what a stream copy of the codec takes. Every
    /// packet from the start to the last, or with `start` and `end`
    /// those that hold the frames asked for and the `preroll` before the
    /// first of them (whose overlap the first decodes with); the
    /// priming, the padding and a link's trims are not cut.
    pub packets: bool,
    /// With `packets` and `start`, the packets handed out before the one
    /// the start falls in: one, or more for a codec whose packets need
    /// more before them, at most the decoder's `warmup`.
    pub preroll: u32,
    /// Makes every read of the file wait once (`Window::reluctant`):
    /// for tests.
    #[doc(hidden)]
    pub reluctant: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            start: None,
            end: None,
            chunk_frames: CHUNK_FRAMES,
            probe: false,
            source_chunk: SOURCE_CHUNK,
            track: None,
            packets: false,
            preroll: 1,
            reluctant: false,
        }
    }
}

/// What a file's audio is: all a probe asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    /// The file's format: `wav`, `aiff`, `flac`, `mp3`, `mp4`, `mov`,
    /// `matroska`, `webm`, `ogg`, `mpegts`, `asf`.
    pub container: &'static str,
    /// The codec's name: `pcm`, `flac`, `mp3`, `aac`, `opus`, ...
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Bits a sample of the source, where the file states them, for
    /// the codecs that keep them (PCM, FLAC, ALAC); none for a lossy
    /// codec, whose decoder makes floats.
    pub bits: Option<u16>,
    /// Frames of audio at `sample_rate`: exact when the file counts
    /// them, else `duration` at the rate; none when `duration` is none.
    pub frames: Option<u64>,
    /// Seconds of audio: `frames` at the rate, else what the container
    /// states, else with `estimated` what the file's size suggests;
    /// none when nothing says.
    pub duration: Option<f64>,
    /// `duration` and `frames` are worked out from the file's size.
    pub estimated: bool,
    /// Whether this build decodes the codec.
    pub decodable: bool,
    /// What of the audio is not decoded as it was made, each said once:
    /// HE-AAC decoded as its AAC-LC core, damaged packets made silence
    /// or dropped. What the description is given knows of; the reading
    /// adds what it finds as it decodes (`Reading::warnings`).
    pub warnings: Vec<String>,
    /// What a host may like to know though nothing is known to be wrong
    /// (`is_remark`): how a span's start was found. Complete once the
    /// reading is done.
    pub remarks: Vec<String>,
    /// Where the first frame sits on the file's own clock, in
    /// microseconds (`Described::start_us`).
    pub start_us: Option<i64>,
}

/// What `Reading::advance` came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Feed these bytes of the file (`Reading::feed`) and advance
    /// again. A length of zero asks for nothing: advance again.
    Need { offset: u64, length: u64 },
    /// The file is described: `Reading::info`. Once, before any chunk.
    Info,
    /// A chunk is ready: `Reading::chunk`, good until the next advance.
    Chunk,
    /// With `Options::packets`, a packet is ready: `Reading::packet`,
    /// good until the next advance.
    Packet,
    /// The span asked for has been handed out whole.
    Done,
}

/// What kind of file the first bytes show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Wav,
    Aiff,
    Flac,
    Mp3,
    /// AAC in ADTS frames: a `.aac` file.
    Adts,
    /// Windows Media: `.wma`, `.asf`, `.wmv`.
    Asf,
    Carried(&'static str),
}

enum Stage {
    Sniff,
    /// An ID3 tag starts the file and ends past what was read: the
    /// bytes after it tell.
    Tagged(u64),
    Open,
    Described,
    Seek,
    Decode,
    Flush,
    Done,
}

/// A file being decoded by a host that feeds it.
pub struct Reading {
    window: Rc<RefCell<Window>>,
    options: Options,
    stage: Stage,
    source: Option<Box<dyn Packets>>,
    decoder: Option<Result<Box<dyn PacketDecoder>, DecodeError>>,
    described: Option<Described>,
    info: Option<Info>,
    /// The frames of the decode line wanted: from `first` to before
    /// `last`, or to the last packet.
    first: u64,
    last: Option<u64>,
    /// The decode-line frame the next decoded frame is.
    position: u64,
    /// One packet's frames, and the frames kept and not yet handed
    /// out, the first of them frame `pending_at` of the audio.
    scratch: Planar,
    pending: Planar,
    pending_at: u64,
    /// The chunk handed out, and its first frame.
    chunk: Planar,
    chunk_at: u64,
    /// Whether the packets are over: what is pending is all there is.
    ended: bool,
    /// Frames still to drop from the start of what is decoded: a link
    /// of a chain's start.
    skip: u64,
    /// With `Options::packets`, the packet handed out and the
    /// decode-line frame it starts at.
    packet: Vec<u8>,
    packet_at: u64,
    packet_frames: u64,
    packet_trim: u64,
}

fn kind_of(head: &[u8]) -> Option<Kind> {
    let at = |offset: usize, magic: &[u8]| head.get(offset..offset + magic.len()) == Some(magic);
    let riff = at(0, b"RIFF") || at(0, b"RF64") || at(0, b"BW64");
    if riff && at(8, b"WAVE") {
        return Some(Kind::Wav);
    }
    if at(0, b"FORM") && (at(8, b"AIFF") || at(8, b"AIFC")) {
        return Some(Kind::Aiff);
    }
    if at(0, b"fLaC") {
        return Some(Kind::Flac);
    }
    if adts::sniff(head) {
        return Some(Kind::Adts);
    }
    if asf::sniff(head) {
        return Some(Kind::Asf);
    }
    if at(0, b"OggS") {
        return Some(Kind::Carried("ogg"));
    }
    if at(0, &[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some(Kind::Carried("matroska"));
    }
    let boxes: [&[u8]; 8] = [
        b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"pnot", b"styp",
    ];
    if boxes.iter().any(|kind| at(4, kind)) {
        return Some(Kind::Carried("mp4"));
    }
    let synced = |first: usize, step: usize| {
        (0..3).all(|packet| {
            head.get(first + packet * step)
                .is_none_or(|byte| *byte == 0x47)
        }) && head.get(first) == Some(&0x47)
    };
    if synced(0, 188) || synced(4, 192) {
        return Some(Kind::Carried("mpegts"));
    }
    None
}

impl Reading {
    /// A reading of a file of `length` bytes, of which nothing is here
    /// yet.
    pub fn new(length: u64, options: Options) -> Reading {
        let mut window = Window::new(length, options.source_chunk);
        if options.reluctant {
            window.reluctant();
        }
        Reading {
            window: Rc::new(RefCell::new(window)),
            options,
            stage: Stage::Sniff,
            source: None,
            decoder: None,
            described: None,
            info: None,
            first: 0,
            last: None,
            position: 0,
            scratch: Planar::default(),
            pending: Planar::default(),
            pending_at: 0,
            chunk: Planar::default(),
            chunk_at: 0,
            ended: false,
            skip: 0,
            packet: Vec::new(),
            packet_at: 0,
            packet_frames: 0,
            packet_trim: 0,
        }
    }

    /// What the file's source says of the stream, once described.
    pub fn described(&self) -> Option<&Described> {
        self.described.as_ref()
    }

    /// What the file holds beside the stream, once described.
    pub fn beside(&self) -> Beside {
        self.source
            .as_ref()
            .map_or_else(Beside::default, |source| source.beside())
    }

    /// Where the decoded channels are meant to sound.
    pub fn layout(&self) -> Layout {
        match (&self.decoder, &self.info) {
            (Some(Ok(decoder)), _) => decoder.layout(),
            (_, Some(info)) => Layout::implied(info.channels),
            _ => Layout::UNSPECIFIED,
        }
    }

    /// Takes the file's bytes at `offset`: what `Step::Need` asked for.
    pub fn feed(&mut self, offset: u64, bytes: Vec<u8>) -> Result<(), &'static str> {
        self.window.borrow_mut().feed(offset, bytes)
    }

    /// What the file's audio is, once `Step::Info` has said so.
    pub fn info(&self) -> Option<&Info> {
        self.info.as_ref()
    }

    /// The chunk `Step::Chunk` announced, and which frame of the audio
    /// its first is.
    pub fn chunk(&self) -> (&Planar, u64) {
        (&self.chunk, self.chunk_at)
    }

    /// The packet `Step::Packet` announced, the frame of the decode line
    /// (the priming included) it starts at, and the frames it decodes
    /// to (zero when there is no decoder to say).
    pub fn packet(&self) -> (&[u8], u64, u64) {
        (&self.packet, self.packet_at, self.packet_frames)
    }

    /// Bytes passed over so far that are no packet, and whether the
    /// file ends inside its last (`Packets::passed`).
    pub fn passed(&self) -> (u64, bool) {
        self.source
            .as_ref()
            .map_or((0, false), |source| source.passed())
    }

    /// The frames the file says to drop from the end of what the packet
    /// `Step::Packet` announced decodes to (`Packet::trim_end`).
    pub fn packet_trim(&self) -> u64 {
        self.packet_trim
    }

    /// Bytes of the file fed so far, and the most held at once.
    pub fn read(&self) -> (u64, u64) {
        let window = self.window.borrow();
        (window.fed(), window.peak())
    }

    /// Runs until the file has to be fed, the file is described, a
    /// chunk is ready, or the span is done. After an error nothing
    /// more comes.
    pub fn advance(&mut self) -> Result<Step, DecodeError> {
        loop {
            match self.step() {
                Ok(step) => {
                    let mut window = self.window.borrow_mut();
                    if window.waits() {
                        return Err(DecodeError::Io(std::io::Error::other(
                            "a read that waited for more of the file was passed over",
                        )));
                    }
                    window.progress();
                    if let Some(step) = step {
                        return Ok(step);
                    }
                }
                Err(error) if error.waits() => {
                    let need = self.window.borrow_mut().need()?;
                    let Some((offset, length)) = need else {
                        return Err(DecodeError::Io(std::io::Error::other(
                            "a read waited for nothing",
                        )));
                    };
                    return Ok(Step::Need { offset, length });
                }
                Err(error) => {
                    self.stage = Stage::Done;
                    return Err(error);
                }
            }
        }
    }

    fn bytes(&self) -> Bytes {
        Bytes::new(self.window.clone(), self.options.source_chunk)
    }

    /// Audio that is refused by name (MPEG audio of Layer I or II):
    /// its description made the reading's source. False when `head` (the
    /// file's start past any tag, `length` bytes from there on) is none
    /// of those, or is an MP3.
    fn refuse(&mut self, head: Option<&[u8]>, length: u64) -> bool {
        let Some(head) = head else {
            return false;
        };
        if mp3::sniff(head) {
            return false;
        }
        let Some(refused) = Refused::sniff(head, 0, length) else {
            return false;
        };
        self.source = Some(Box::new(refused));
        self.stage = Stage::Open;
        true
    }

    fn source_of(&self, kind: Kind) -> Result<Box<dyn Packets>, DecodeError> {
        let alone = !matches!(kind, Kind::Carried(_) | Kind::Asf);
        if alone && self.options.track.is_some_and(|track| track != 1) {
            return Err(DecodeError::RangeInvalid(
                "the file holds one audio stream: no other track can be chosen".to_string(),
            ));
        }
        Ok(match kind {
            Kind::Wav => Box::new(PcmFile::new(self.bytes(), WavLocate::new())),
            Kind::Aiff => Box::new(PcmFile::new(self.bytes(), AiffLocate::new())),
            Kind::Flac => Box::new(FlacPackets::new(self.bytes())),
            Kind::Mp3 => Box::new(Mp3Packets::new(self.window.clone())),
            Kind::Adts => Box::new(AdtsPackets::new(self.bytes())),
            Kind::Asf => Box::new(AsfPackets::new(self.bytes(), self.options.track)),
            #[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
            Kind::Carried(container) => {
                super::carried::open(container, self.bytes(), self.options.track)?
            }
            #[cfg(not(any(all(feature = "audio", feature = "media"), not(feature = "trimmed"))))]
            Kind::Carried(container) => {
                return Err(DecodeError::unsupported(
                    container,
                    format!(
                        "{container} files are not read in this build: the containers come with the media family"
                    ),
                ));
            }
        })
    }

    /// One step of the reading. A step that waits for bytes has changed
    /// nothing it will not find again.
    fn step(&mut self) -> Result<Option<Step>, DecodeError> {
        match self.stage {
            Stage::Sniff => {
                let length = self.window.borrow().length();
                let mut head = vec![0u8; (length.min(SNIFF_BYTES as u64)) as usize];
                self.bytes().read_at(0, &mut head)?;
                let kind = match (kind_of(&head), id3::tag_length(&head)) {
                    (Some(kind), _) => kind,
                    (None, Some(tag)) => match head.get(tag..tag + 4) {
                        Some(b"fLaC") => Kind::Flac,
                        Some(_) if head.get(tag..).is_some_and(adts::sniff) => Kind::Adts,
                        Some(_) if self.refuse(head.get(tag..), length - tag as u64) => {
                            return Ok(None);
                        }
                        Some(_) => Kind::Mp3,
                        None => {
                            self.stage = Stage::Tagged(tag as u64);
                            return Ok(None);
                        }
                    },
                    (None, None) if mp3::sniff(&head) => Kind::Mp3,
                    (None, None) if self.refuse(Some(&head), length) => return Ok(None),
                    (None, None) => {
                        return Err(DecodeError::NotAudio(
                            "the file is not audio in a format read here".to_string(),
                        ));
                    }
                };
                self.source = Some(self.source_of(kind)?);
                self.stage = Stage::Open;
                Ok(None)
            }
            Stage::Tagged(tag) => {
                let length = self.window.borrow().length();
                let mut marker = vec![0u8; SNIFF_BYTES];
                let got = self.bytes().read_at(tag, &mut marker)?;
                marker.truncate(got);
                let kind = if marker.starts_with(b"fLaC") {
                    Kind::Flac
                } else if adts::sniff(&marker) {
                    Kind::Adts
                } else if self.refuse(Some(&marker), length.saturating_sub(tag)) {
                    return Ok(None);
                } else {
                    Kind::Mp3
                };
                self.source = Some(self.source_of(kind)?);
                self.stage = Stage::Open;
                Ok(None)
            }
            Stage::Open => {
                let Some(source) = self.source.as_mut() else {
                    return Err(DecodeError::damaged("no file was opened"));
                };
                let described = source.open()?;
                if described.sample_rate == 0
                    || described.channels == 0
                    || described.channels > MAX_CHANNELS
                {
                    return Err(DecodeError::damaged(
                        "the audio declares no sample rate, no channels, or more than 255",
                    ));
                }
                let setup = Setup {
                    coding: &described.coding,
                    private: &described.private,
                    sample_rate: described.sample_rate,
                    channels: described.channels,
                };
                let decoder = decoder_for(&setup);
                // A decoder knows its stream better than its container.
                let (sample_rate, channels) = match &decoder {
                    Ok(decoder) => (decoder.sample_rate(), decoder.channels()),
                    Err(_) => (described.sample_rate, described.channels),
                };
                let rate = f64::from(sample_rate.max(1));
                let duration = match described.frames {
                    Some(frames) => Some(frames as f64 / rate),
                    None => described.duration,
                };
                self.info = Some(Info {
                    start_us: described.start_us,
                    container: described.container,
                    codec: described.coding.name().to_string(),
                    sample_rate,
                    channels,
                    // A lossy codec's samples have no depth of their own.
                    bits: if described.coding.is_lossless() {
                        described.bits
                    } else {
                        None
                    },
                    // Both or neither: frames from the seconds a
                    // container states (or, `estimated`, suggests).
                    frames: described.frames.or_else(|| {
                        duration
                            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                            .map(|seconds| (seconds * rate).round() as u64)
                    }),
                    duration,
                    estimated: described.frames.is_none() && described.estimated,
                    decodable: decoder.is_ok(),
                    remarks: Vec::new(),
                    warnings: match &decoder {
                        Ok(decoder) => decoder.notes(),
                        Err(_) => Vec::new(),
                    },
                });
                self.decoder = Some(decoder);
                self.described = Some(described);
                self.stage = Stage::Described;
                Ok(Some(Step::Info))
            }
            Stage::Described => {
                if self.options.probe {
                    self.stage = Stage::Done;
                    return Ok(Some(Step::Done));
                }
                // A copy of packets needs no decoder unless it cuts.
                let cut = self.options.start.is_some() || self.options.end.is_some();
                let needed = !self.options.packets || cut;
                if needed
                    && let Some(Err(_)) = &self.decoder
                    && let Some(Err(error)) = self.decoder.take()
                {
                    return Err(error);
                }
                self.span()?;
                self.stage = Stage::Seek;
                Ok(None)
            }
            Stage::Seek if self.options.packets && self.first == 0 => {
                self.stage = Stage::Decode;
                Ok(None)
            }
            Stage::Seek => {
                let (Some(source), Some(Ok(decoder))) =
                    (self.source.as_mut(), self.decoder.as_mut())
                else {
                    return Err(DecodeError::damaged("no file was opened"));
                };
                if self.first > 0 {
                    if decoder.primes()
                        && !self.options.packets
                        && let Some(packet) = source.next()?
                    {
                        // What the first packet says that later ones
                        // may not: its output is not wanted.
                        self.scratch.clear();
                        let _ = decoder.decode(packet.data, &mut self.scratch);
                        self.scratch.clear();
                    }
                    self.position = source.seek(self.first, decoder.as_ref())?;
                    decoder.reset_at(self.position);
                }
                self.stage = Stage::Decode;
                Ok(None)
            }
            Stage::Decode if self.options.packets => self.hand_packet(),
            Stage::Decode => self.decode(),
            Stage::Flush => {
                self.stage = Stage::Done;
                self.gather_warnings();
                if self.pending.frames() == 0 {
                    return Ok(Some(Step::Done));
                }
                let frames = self.pending.frames();
                self.hand_out(frames);
                Ok(Some(Step::Chunk))
            }
            Stage::Done => Ok(Some(Step::Done)),
        }
    }

    /// What the decoder has found to say since the description, added
    /// to its warnings.
    fn gather_warnings(&mut self) {
        let (Some(info), Some(Ok(decoder))) = (self.info.as_mut(), self.decoder.as_ref()) else {
            return;
        };
        let source_notes = self
            .source
            .as_ref()
            .map_or_else(Vec::new, |source| source.notes());
        for note in decoder.notes().into_iter().chain(source_notes) {
            let list = if super::is_remark(&note) {
                &mut info.remarks
            } else {
                &mut info.warnings
            };
            if !list.contains(&note) {
                list.push(note);
            }
        }
    }

    /// The warnings of the description and those found while
    /// decoding: complete once the reading is done.
    pub fn warnings(&self) -> &[String] {
        self.info.as_ref().map_or(&[], |info| &info.warnings)
    }

    /// What was noted while decoding that is no warning (`is_remark`).
    pub fn remarks(&self) -> &[String] {
        self.info.as_ref().map_or(&[], |info| &info.remarks)
    }

    /// Settles the frames wanted from the seconds asked for.
    fn span(&mut self) -> Result<(), DecodeError> {
        let (Some(info), Some(described)) = (&self.info, &self.described) else {
            return Err(DecodeError::damaged("no file was opened"));
        };
        let rate = f64::from(info.sample_rate);
        let invalid = |message: String| Err(DecodeError::RangeInvalid(message));
        let frame_at = |seconds: f64| (seconds * rate).round().min(u64::MAX as f64) as u64;
        let start = match self.options.start {
            None => 0,
            Some(start) if start.is_finite() && start >= 0.0 => frame_at(start),
            Some(start) => {
                return invalid(format!("the start, {start}, is not a time in the file"));
            }
        };
        let mut end = match self.options.end {
            None => None,
            Some(end) if end.is_finite() && end >= 0.0 => Some(frame_at(end)),
            Some(end) => return invalid(format!("the end, {end}, is not a time in the file")),
        };
        if end.is_some_and(|end| end <= start) {
            return invalid("the end is not after the start".to_string());
        }
        if let Some(frames) = described.frames {
            if self.options.start.is_some() && start >= frames && start > 0 {
                return invalid(format!(
                    "the start is at or past the end of the audio, which lasts {:.3} seconds",
                    frames as f64 / rate
                ));
            }
            end = Some(end.map_or(frames, |end| end.min(frames)));
        }
        let channels = usize::from(info.channels);
        let most = (MAX_BLOCK_SAMPLES / channels.max(1)).max(1);
        self.options.chunk_frames = self.options.chunk_frames.clamp(1, most);
        self.first = start.saturating_add(described.lead);
        self.last = end.map(|end| end.saturating_add(described.lead));
        if self.options.packets {
            // Every packet unless a cut is asked for: the priming and
            // the padding are the copy's.
            if self.options.start.is_none() {
                self.first = 0;
            }
            if self.options.end.is_none() {
                self.last = None;
            }
        }
        self.scratch = Planar::new(channels);
        self.pending = Planar::new(channels);
        self.chunk = Planar::new(channels);
        Ok(())
    }

    /// Moves the first `frames` pending frames into the chunk.
    fn hand_out(&mut self, frames: usize) {
        self.chunk.clear();
        self.chunk.append(&self.pending, 0, frames);
        for channel in &mut self.pending.channels {
            channel.drain(..frames.min(channel.len()));
        }
        self.chunk_at = self.pending_at;
        self.pending_at += frames as u64;
    }

    /// Hands out a chunk when one is full, and otherwise decodes one
    /// packet.
    fn decode(&mut self) -> Result<Option<Step>, DecodeError> {
        let chunk_frames = self.options.chunk_frames;
        if self.pending.frames() >= chunk_frames {
            self.hand_out(chunk_frames);
            return Ok(Some(Step::Chunk));
        }
        if self.ended || self.last.is_some_and(|last| self.position >= last) {
            self.stage = Stage::Flush;
            return Ok(None);
        }
        let (Some(source), Some(Ok(decoder)), Some(described), Some(info)) = (
            self.source.as_mut(),
            self.decoder.as_mut(),
            &self.described,
            self.info.as_mut(),
        ) else {
            return Err(DecodeError::damaged("no file was opened"));
        };
        let Some(packet) = source.next()? else {
            self.ended = true;
            return Ok(None);
        };
        if let Some(private) = packet.restart {
            // A later link of a chain: its own decoder, which must put
            // out what the first did.
            for note in decoder.notes() {
                if !info.warnings.contains(&note) {
                    info.warnings.push(note);
                }
            }
            let setup = Setup {
                coding: &described.coding,
                private,
                sample_rate: info.sample_rate,
                channels: info.channels,
            };
            let made = decoder_for(&setup)
                .ok()
                .filter(|made| made.sample_rate() == info.sample_rate)
                .filter(|made| made.channels() == info.channels);
            let Some(made) = made else {
                let note = "a link of the chained file cannot be decoded as the first is (another rate or channels, or damaged headers): the decoding stops where it starts".to_string();
                if !info.warnings.contains(&note) {
                    info.warnings.push(note);
                }
                self.ended = true;
                return Ok(None);
            };
            *decoder = made;
            self.skip = packet.trim_start;
        }
        self.scratch.clear();
        let taken = match decoder.decode(packet.data, &mut self.scratch) {
            Ok(taken) => taken,
            Err(DecodeError::Incomplete) if packet.open => {
                if source.grow()? {
                    return Ok(None);
                }
                return Err(DecodeError::damaged("the file ends inside a frame"));
            }
            Err(DecodeError::Incomplete) => {
                return Err(DecodeError::damaged("a packet ends inside a frame"));
            }
            Err(error) => return Err(error),
        };
        let trim_end = packet.trim_end;
        source.advance(taken)?;
        let decoded = self.scratch.frames();
        let ending = decoded.saturating_sub(usize::try_from(trim_end).unwrap_or(usize::MAX));
        // A link's start skipped is not on the decode line.
        let skipped = self.skip.min(ending as u64) as usize;
        self.skip -= skipped as u64;
        let frames = ending - skipped;
        let from = self.position;
        self.position += frames as u64;
        let keep_from = self.first.saturating_sub(from).min(frames as u64) as usize;
        let keep_to = match self.last {
            Some(last) => last.saturating_sub(from).min(frames as u64) as usize,
            None => frames,
        };
        if keep_to > keep_from {
            if self.pending.frames() == 0 {
                let at = from + keep_from as u64;
                self.pending_at = at.saturating_sub(described.lead);
            }
            self.pending
                .append(&self.scratch, skipped + keep_from, skipped + keep_to);
        }
        Ok(None)
    }
}

impl Reading {
    /// Hands out the next packet the copy keeps, as it is.
    fn hand_packet(&mut self) -> Result<Option<Step>, DecodeError> {
        if self.ended || self.last.is_some_and(|last| self.position >= last) {
            self.stage = Stage::Done;
            self.gather_warnings();
            return Ok(Some(Step::Done));
        }
        let Some(source) = self.source.as_mut() else {
            return Err(DecodeError::damaged("no file was opened"));
        };
        let Some(packet) = source.next()? else {
            self.ended = true;
            return Ok(None);
        };
        if packet.open {
            return Err(DecodeError::damaged(
                "the stream frames itself: its packets are not copied whole",
            ));
        }
        let decoder = match &self.decoder {
            Some(Ok(decoder)) => Some(decoder),
            _ => None,
        };
        let frames = decoder
            .and_then(|decoder| decoder.frames_in(packet.data))
            .map_or(0, u64::from);
        let from = self.position;
        self.position += frames;
        // The packet that holds the first frame asked for is kept, and
        // those before it that were asked for.
        let kept = frames.saturating_mul(u64::from(self.options.preroll) + 1);
        let wanted = self.first == 0 || from.saturating_add(kept) > self.first;
        if wanted {
            self.packet.clear();
            self.packet.extend_from_slice(packet.data);
            self.packet_at = from;
            self.packet_frames = frames;
            self.packet_trim = packet.trim_end;
        }
        let taken = packet.data.len();
        source.advance(taken)?;
        Ok(wanted.then_some(Step::Packet))
    }
}

/// Runs a reading of a file that is all in `bytes`, handing `on_chunk`
/// each chunk and the frame of the audio its first is.
pub fn decode_slice(
    bytes: &[u8],
    options: Options,
    on_chunk: &mut dyn FnMut(&Planar, u64),
) -> Result<Info, DecodeError> {
    let mut reading = Reading::new(bytes.len() as u64, options);
    loop {
        match reading.advance()? {
            Step::Need { offset, length } => {
                let end = offset.saturating_add(length).min(bytes.len() as u64);
                let slice = bytes.get(offset as usize..end as usize).unwrap_or(&[]);
                reading
                    .feed(offset, slice.to_vec())
                    .map_err(|message| DecodeError::Io(std::io::Error::other(message)))?;
            }
            Step::Info | Step::Packet => {}
            Step::Chunk => {
                let (chunk, at) = reading.chunk();
                on_chunk(chunk, at);
            }
            Step::Done => break,
        }
    }
    match reading.info() {
        Some(info) => Ok(info.clone()),
        None => Err(DecodeError::damaged("the file was not described")),
    }
}

/// Describes the audio of a file that is all in `bytes`, decoding
/// nothing.
pub fn probe_slice(bytes: &[u8]) -> Result<Info, DecodeError> {
    let options = Options {
        probe: true,
        ..Options::default()
    };
    decode_slice(bytes, options, &mut |_, _| {})
}
