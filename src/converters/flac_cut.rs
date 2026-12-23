//! A FLAC file cut to the sample (`--start`, `--end` into FLAC), for
//! the command line and for a copy fed in slices (`converters::sliced`)
//! alike: a step at a time over a `Window` of the source.
//!
//! The start is reached as `decodeAudio` reaches it (`io::flac::packets`:
//! the seek table, then a bisection on frame headers checked by their
//! CRC), so only the frames of the span are read, not the file up to it.
//! Every frame inside the span is copied byte for byte; the frame the
//! start falls in and the one the end falls in are decoded and the
//! samples kept encoded again with our encoder, at their own block size
//! and the stream's bits, rate and channels, so the cut is exact and
//! lossless. (A first block of fewer than 16 samples, which a stream
//! may only end with, is encoded together with the frame after it.)
//! Each frame's header is numbered for the new stream, from zero: by
//! frame where every block but the last has the source's one size, by
//! first sample where the first block is cut short or the source's
//! blocks vary; the header's checksums are made again, and the audio
//! after it is the source's byte for byte. The stream description is
//! written over at the end:
//! the new length, block and frame sizes, and the MD5 signature of the
//! samples kept, every frame decoded to take it.
//!
//! The metadata blocks are copied as they are (the tags and pictures;
//! none with `--strip-metadata`) but for those of the uncut stream: the
//! seek table, a cue sheet, and padding.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use crate::audio::decode::{
    Bytes, Coding, DecodeError, PacketDecoder, Packets, Setup, decoder_for,
};
use crate::audio::window::Window;
use crate::converter::{ConvertError, Location};
use crate::format::Effort;
use crate::io::flac::crc::{crc8, crc16_update};
use crate::io::flac::decode::{Decoder, FrameError};
use crate::io::flac::encode::{FrameEncoder, Params};
use crate::io::flac::header::parse_header;
use crate::io::flac::md5::Md5;
use crate::io::flac::meta::{
    BLOCK_APPLICATION, BLOCK_CUESHEET, BLOCK_PADDING, BLOCK_PICTURE, BLOCK_SEEKTABLE,
    BLOCK_STREAMINFO, BLOCK_VORBIS_COMMENT, StreamInfo,
};
use crate::io::flac::packets::FlacPackets;

/// The bytes of a file read at a time on the command line: a cut of a
/// minute near the end of an hour reads that minute and what the seek
/// looks at, not a megabyte more each time.
const FILE_CHUNK: u64 = 256 << 10;

/// The bytes asked for at a time while the metadata blocks are read.
const HEAD_CHUNK: u64 = 64 << 10;

/// The most bytes of tags and pictures kept: a file of more has the
/// rest dropped (a loss).
const MAX_KEPT_BYTES: usize = 64 << 20;

/// The most metadata blocks walked.
const MAX_BLOCKS: u32 = 1 << 16;

/// The fewest samples a block may hold, but the last.
const LEAST_BLOCK: usize = 16;

/// What `FlacCut::advance` came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutStep {
    /// Feed these bytes of the source, then advance again.
    Need { offset: u64, length: u64 },
    /// The output is whole: take `finish`.
    Done,
}

/// What a finished cut has to say.
#[derive(Debug, Default)]
pub struct CutDone {
    pub warnings: Vec<String>,
    pub losses: Vec<String>,
    /// The stream description to write over the output's, and where.
    pub amendment: (u64, Vec<u8>),
}

enum Stage {
    /// The marker and the metadata blocks, one at a time.
    Head,
    /// Opening the frames and jumping to the start.
    Seek,
    Frames,
    Over,
}

/// Samples of a first frame too short to stand alone, held to be
/// encoded with the next: interleaved, and the number its frame header
/// would have.
struct Held {
    samples: Vec<i32>,
}

/// A FLAC file being cut, fed by whoever holds it.
pub struct FlacCut {
    window: Rc<RefCell<Window>>,
    blocks: Bytes,
    packets: FlacPackets,
    stage: Stage,
    /// The seconds asked for, and the frames wanted once the rate is
    /// known: from `start` to before `end`.
    asked: (Option<f64>, Option<f64>),
    start: u64,
    end: Option<u64>,
    strip: bool,
    rate: u32,
    /// The walk of the metadata blocks: where it is (zero before the
    /// marker), how many were read, and those kept.
    walk_at: u64,
    walked: u32,
    kept_blocks: Vec<(u8, Vec<u8>)>,
    dropped: Vec<&'static str>,
    /// Tags and pictures past `MAX_KEPT_BYTES` were dropped.
    too_many: bool,
    info: Option<StreamInfo>,
    decoder: Option<Box<dyn PacketDecoder>>,
    frames: Option<Decoder>,
    /// The sample of the source the next frame starts at.
    position: u64,
    /// Whether the output numbers its frames by their first samples,
    /// once its first frame is settled.
    variable: Option<bool>,
    samples: Vec<i32>,
    held: Option<Held>,
    md5: Md5,
    /// Output bytes written, samples written, and the frames' sizes.
    written: u64,
    kept: u64,
    frame_sizes: (u32, u32),
    block_sizes: (u16, u16),
    last_block: u16,
    copied: u64,
    encoded: u64,
    /// The first sample kept and the sample after the last.
    span: Option<(u64, u64)>,
}

impl FlacCut {
    /// A cut of a FLAC file of `length` bytes to the seconds from
    /// `start` to `end`.
    pub fn new(
        window: Rc<RefCell<Window>>,
        start: Option<f64>,
        end: Option<f64>,
        strip: bool,
    ) -> FlacCut {
        let seconds = |value: Option<f64>| value.filter(|value| value.is_finite() && *value >= 0.0);
        // As much at a time as the window's host asks for.
        let chunk = window.borrow().chunk();
        let blocks = Bytes::new(window.clone(), chunk);
        let packets = FlacPackets::new(Bytes::new(window.clone(), chunk));
        FlacCut {
            window,
            blocks,
            packets,
            stage: Stage::Head,
            asked: (seconds(start), seconds(end)),
            start: 0,
            end: None,
            strip,
            rate: 0,
            walk_at: 0,
            walked: 0,
            kept_blocks: Vec::new(),
            dropped: Vec::new(),
            too_many: false,
            info: None,
            decoder: None,
            frames: None,
            position: 0,
            variable: None,
            samples: Vec::new(),
            held: None,
            md5: Md5::default(),
            written: 0,
            kept: 0,
            frame_sizes: (u32::MAX, 0),
            block_sizes: (u16::MAX, 0),
            last_block: 0,
            copied: 0,
            encoded: 0,
            span: None,
        }
    }

    /// Bytes of the source fed so far, and the most held at once.
    pub fn read(&self) -> (u64, u64) {
        let window = self.window.borrow();
        (window.fed(), window.peak())
    }

    /// Runs until the source must be fed or the output is whole, writing
    /// it to `output` as it goes.
    pub fn advance(&mut self, output: &mut dyn Write) -> Result<CutStep, ConvertError> {
        loop {
            match self.step(output) {
                Ok(done) => {
                    self.window.borrow_mut().progress();
                    if done {
                        return Ok(CutStep::Done);
                    }
                }
                Err(error) if error.waits() => {
                    let need = self
                        .window
                        .borrow_mut()
                        .need()
                        .map_err(ConvertError::from)?;
                    let Some((offset, length)) = need else {
                        return Err(ConvertError::Io(std::io::Error::other(
                            "a read waited for nothing",
                        )));
                    };
                    return Ok(CutStep::Need { offset, length });
                }
                Err(error) => {
                    self.stage = Stage::Over;
                    return Err(crate::converters::decoded::convert_error(error));
                }
            }
        }
    }

    /// One step: true when the output is whole. A step that waits for
    /// bytes has written nothing.
    fn step(&mut self, output: &mut dyn Write) -> Result<bool, DecodeError> {
        match self.stage {
            Stage::Head => {
                // The blocks are read a little at a time: the seek
                // jumps past what follows them.
                self.blocks.sparing(Some(HEAD_CHUNK));
                while !self.walk()? {
                    self.blocks.progress();
                }
                self.blocks.sparing(None);
                self.write_head(output)?;
                self.stage = Stage::Seek;
                Ok(false)
            }
            Stage::Seek => {
                let described = self.packets.open()?;
                let decoder = match self.decoder.take() {
                    Some(decoder) => decoder,
                    None => decoder_for(&Setup {
                        coding: &Coding::Flac,
                        private: &described.private,
                        sample_rate: described.sample_rate,
                        channels: described.channels,
                    })?,
                };
                if self.start > 0 {
                    let found = self.packets.seek(self.start, decoder.as_ref());
                    self.decoder = Some(decoder);
                    self.position = found?;
                } else {
                    self.decoder = Some(decoder);
                }
                self.stage = Stage::Frames;
                Ok(false)
            }
            Stage::Frames => self.frame(output),
            Stage::Over => Ok(true),
        }
    }

    /// Reads the marker or the next metadata block; true once the last
    /// is read.
    fn walk(&mut self) -> Result<bool, DecodeError> {
        if self.walk_at == 0 {
            let mut start = [0u8; 10];
            let got = self.blocks.read_at(0, &mut start)?;
            let mut marker_at = 0u64;
            if got == 10 && &start[..3] == b"ID3" {
                let size = start[6..]
                    .iter()
                    .fold(0u64, |size, byte| (size << 7) | u64::from(byte & 0x7F));
                marker_at = 10 + size;
            }
            let mut marker = [0u8; 4];
            let got = self.blocks.read_at(marker_at, &mut marker)?;
            if got < 4 || &marker != b"fLaC" {
                return Err(DecodeError::NotAudio("not a FLAC file".to_string()));
            }
            self.walk_at = marker_at + 4;
            return Ok(false);
        }
        let mut header = [0u8; 4];
        self.blocks.exact_at(self.walk_at, &mut header)?;
        let last = header[0] & 0x80 != 0;
        let kind = header[0] & 0x7F;
        let length = u32::from_be_bytes([0, header[1], header[2], header[3]]);
        let body_at = self.walk_at + 4;
        let read = |cut: &mut FlacCut| -> Result<Vec<u8>, DecodeError> {
            let mut body = vec![0u8; length as usize];
            cut.blocks.exact_at(body_at, &mut body)?;
            Ok(body)
        };
        match kind {
            BLOCK_STREAMINFO if self.info.is_none() => {
                let body = read(self)?;
                let info = StreamInfo::parse(&body)?;
                if info.sample_rate == 0 {
                    return Err(DecodeError::damaged("the FLAC declares no sample rate"));
                }
                self.info = Some(info);
            }
            _ if self.info.is_none() => {
                return Err(DecodeError::damaged(
                    "the FLAC does not start with its stream description",
                ));
            }
            BLOCK_STREAMINFO => {
                return Err(DecodeError::damaged("the FLAC has two stream descriptions"));
            }
            BLOCK_VORBIS_COMMENT | BLOCK_PICTURE if self.strip => {}
            BLOCK_VORBIS_COMMENT | BLOCK_PICTURE => {
                let held: usize = self.kept_blocks.iter().map(|(_, body)| body.len()).sum();
                if held.saturating_add(length as usize) > MAX_KEPT_BYTES {
                    self.too_many = true;
                } else {
                    let body = read(self)?;
                    self.kept_blocks.push((kind, body));
                }
            }
            BLOCK_SEEKTABLE | BLOCK_PADDING => {}
            BLOCK_CUESHEET => self.dropped.push("the cue sheet"),
            BLOCK_APPLICATION => self.dropped.push("an application block"),
            _ => self
                .dropped
                .push("a metadata block of a kind not known here"),
        }
        self.walk_at = body_at + u64::from(length);
        self.walked += 1;
        if !last && self.walked >= MAX_BLOCKS {
            return Err(DecodeError::damaged(
                "the FLAC has more metadata blocks than any real file",
            ));
        }
        Ok(last)
    }

    /// The marker, the stream description (written over at the end)
    /// and the blocks kept; the span settled in frames.
    fn write_head(&mut self, output: &mut dyn Write) -> Result<(), DecodeError> {
        let Some(info) = self.info else {
            return Err(DecodeError::damaged(
                "the FLAC does not start with its stream description",
            ));
        };
        self.rate = info.sample_rate;
        let rate = f64::from(info.sample_rate);
        let frame_at = |seconds: f64| (seconds * rate).round().min(u64::MAX as f64) as u64;
        self.start = self.asked.0.map_or(0, frame_at);
        self.end = self.asked.1.map(frame_at);
        if info.total_samples > 0 {
            if self.start >= info.total_samples {
                return Err(DecodeError::RangeInvalid(format!(
                    "the start is at or past the end of the audio, which lasts {:.3} seconds",
                    info.total_samples as f64 / rate
                )));
            }
            self.end = Some(
                self.end
                    .map_or(info.total_samples, |end| end.min(info.total_samples)),
            );
        }
        if self.end.is_some_and(|end| end <= self.start) {
            return Err(DecodeError::RangeInvalid(
                "the end is not after the start".to_string(),
            ));
        }
        self.frames = Some(Decoder::new(&info));
        let mut head = Vec::new();
        head.extend_from_slice(b"fLaC");
        let count = self.kept_blocks.len();
        let last_flag = if count == 0 { 0x80 } else { 0 };
        head.extend_from_slice(&[last_flag | BLOCK_STREAMINFO, 0, 0, StreamInfo::BYTES as u8]);
        head.extend_from_slice(&info.to_bytes());
        for (number, (kind, body)) in self.kept_blocks.iter().enumerate() {
            let last = if number + 1 == count { 0x80 } else { 0 };
            head.push(last | kind);
            head.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
            head.extend_from_slice(body);
        }
        self.kept_blocks = Vec::new();
        output.write_all(&head)?;
        self.written = head.len() as u64;
        Ok(())
    }

    /// Takes the next frame: passes it, copies it, or encodes the part
    /// of it the span keeps. True once the span is whole.
    fn frame(&mut self, output: &mut dyn Write) -> Result<bool, DecodeError> {
        if self.end.is_some_and(|end| self.position >= end) {
            return self.finish(output);
        }
        let Some(frames) = self.frames.as_mut() else {
            return Err(DecodeError::damaged("no file was opened"));
        };
        let Some(packet) = self.packets.next()? else {
            return self.finish(output);
        };
        self.samples.clear();
        let decoded = match frames.decode(packet.data, &mut self.samples) {
            Ok(decoded) => decoded,
            Err(FrameError::Incomplete) => {
                if self.packets.grow()? {
                    return Ok(false);
                }
                return Err(DecodeError::damaged("the file ends inside a frame"));
            }
            Err(FrameError::Malformed(message)) => return Err(DecodeError::damaged(message)),
        };
        let bytes = packet.data[..decoded.bytes].to_vec();
        self.packets.advance(decoded.bytes)?;
        let header = decoded.header;
        let block = header.block_size as u64;
        let from = self.position;
        self.position += block;
        if from + block <= self.start {
            return Ok(false);
        }
        let keep_from = self.start.saturating_sub(from);
        let keep_to = self
            .end
            .map_or(block, |end| end.saturating_sub(from).min(block));
        let whole = keep_from == 0 && keep_to == block && self.held.is_none();
        let channels = header.channels();
        let first_kept = from + keep_from;
        if self.span.is_none() {
            self.span = Some((first_kept, first_kept));
        }
        let all = std::mem::take(&mut self.samples);
        let samples = &all[keep_from as usize * channels..keep_to as usize * channels];
        self.signed(samples);
        // A stream whose first block is cut short numbers its frames by
        // their first samples: a frame's index times one block size
        // would not say where the second starts.
        let variable = *self
            .variable
            .get_or_insert(header.variable || keep_from > 0);
        if whole {
            let number = self.number(variable);
            let restated = restate(&bytes, variable, number)
                .ok_or_else(|| DecodeError::damaged("a FLAC frame's header does not read"))?;
            output.write_all(&restated)?;
            self.copied += 1;
            self.counted(restated.len(), block);
        } else {
            let mut joined = match self.held.take() {
                Some(held) => {
                    let mut joined = held.samples;
                    joined.extend_from_slice(samples);
                    joined
                }
                None => samples.to_vec(),
            };
            let frames_kept = joined.len() / channels.max(1);
            let ends_here = self.end.is_some_and(|end| from + block >= end);
            if frames_kept < LEAST_BLOCK && !ends_here {
                // Too short for any frame but the last: encoded with the
                // next.
                self.held = Some(Held {
                    samples: std::mem::take(&mut joined),
                });
            } else {
                self.encode(&joined, variable, output)?;
            }
        }
        if let Some((first, _)) = self.span {
            self.span = Some((first, from + keep_to));
        }
        self.samples = all;
        Ok(false)
    }

    /// Adds kept samples to the signature: each little-endian in whole
    /// bytes of the stream's bits.
    fn signed(&mut self, samples: &[i32]) {
        let bits = self.info.map_or(16, |info| info.bits);
        let width = usize::from(bits.div_ceil(8));
        let mut bytes = Vec::with_capacity(samples.len() * width);
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes()[..width]);
        }
        self.md5.update(&bytes);
    }

    fn counted(&mut self, bytes: usize, block: u64) {
        let size = u32::try_from(bytes).unwrap_or(u32::MAX);
        let block = u16::try_from(block).unwrap_or(u16::MAX);
        // The last block may be the shortest; the one before it is
        // counted now that it is not the last.
        if self.kept > 0 {
            let before = self.last_block;
            self.block_sizes = (
                self.block_sizes.0.min(before),
                self.block_sizes.1.max(before),
            );
        }
        self.block_sizes.1 = self.block_sizes.1.max(block);
        self.last_block = block;
        self.frame_sizes = (self.frame_sizes.0.min(size), self.frame_sizes.1.max(size));
        self.kept += u64::from(block);
        self.written += bytes as u64;
    }

    /// The next frame's number in its header: the first sample it holds
    /// where the blocks vary, else how many frames come before it.
    fn number(&self, variable: bool) -> u64 {
        if variable {
            self.kept
        } else {
            self.copied + self.encoded
        }
    }

    /// Encodes `samples` as the next frame.
    fn encode(
        &mut self,
        samples: &[i32],
        variable: bool,
        output: &mut dyn Write,
    ) -> Result<(), DecodeError> {
        let Some(info) = self.info else {
            return Err(DecodeError::damaged("no file was opened"));
        };
        let channels = usize::from(info.channels);
        let block = samples.len() / channels.max(1);
        if block == 0 {
            return Ok(());
        }
        let mut params = Params::new(Effort::Max, info.sample_rate);
        params.block_size = block;
        let mut encoder =
            FrameEncoder::new(params, channels, u32::from(info.bits), info.sample_rate);
        let mut frame = Vec::new();
        let number = self.number(variable);
        encoder.encode(samples, number, &mut frame);
        if variable {
            frame = restate(&frame, variable, number)
                .ok_or_else(|| DecodeError::damaged("a frame encoded here did not read back"))?;
        }
        output.write_all(&frame)?;
        self.encoded += 1;
        self.counted(frame.len(), block as u64);
        Ok(())
    }

    /// Ends the output: what is held, and the stream description.
    fn finish(&mut self, output: &mut dyn Write) -> Result<bool, DecodeError> {
        if let Some(held) = self.held.take() {
            let variable = self.variable.unwrap_or(true);
            self.encode(&held.samples, variable, output)?;
        }
        self.stage = Stage::Over;
        Ok(true)
    }

    /// What the cut came to, once `advance` is done.
    pub fn done(&mut self) -> CutDone {
        let mut info = self.info.unwrap_or_default();
        info.total_samples = self.kept;
        info.md5 = std::mem::take(&mut self.md5).finish();
        if self.kept > 0 {
            // The shortest block but the last, which may be shorter.
            let (least, most) = self.block_sizes;
            let least = if least == u16::MAX {
                self.last_block
            } else {
                least
            };
            info.min_block_size = least;
            info.max_block_size = most;
            info.min_frame_size = self.frame_sizes.0;
            info.max_frame_size = self.frame_sizes.1;
        }
        let rate = f64::from(self.rate.max(1));
        let (first, last) = self.span.unwrap_or((self.start, self.start));
        let mut warnings = vec![format!(
            "the FLAC is cut to the sample, from {:.6} s to {:.6} s (samples {first} to {last}): {} frames copied as they are and {} at the edges decoded and encoded again, losslessly",
            first as f64 / rate,
            last as f64 / rate,
            self.copied,
            self.encoded
        )];
        let mut losses = vec![crate::media::said::cut(
            first as f64 / rate,
            Some(last as f64 / rate),
        )];
        if self.too_many {
            losses.push("tags and pictures past 64 MB of them are dropped".to_string());
        }
        for dropped in &self.dropped {
            losses.push(format!("{dropped} is dropped: it is of the uncut stream"));
        }
        if self.kept == 0 {
            warnings.push("the cut keeps no audio".to_string());
        }
        CutDone {
            warnings,
            losses,
            amendment: (8, info.to_bytes().to_vec()),
        }
    }
}

/// `frame` with its header's strategy and number restated: `number` is
/// the first sample's where `variable`, else the frame's index. Both
/// checksums are made again; the subframes are the same bytes. A frame
/// that says so already is as it is.
fn restate(frame: &[u8], variable: bool, number: u64) -> Option<Vec<u8>> {
    let header = parse_header(frame).ok()?;
    if header.variable == variable && header.number == number {
        return Some(frame.to_vec());
    }
    // The number's coded length, from its first byte.
    let first = *frame.get(4)?;
    let coded = match first.leading_ones() {
        0 => 1,
        count @ 2..=7 => count as usize,
        _ => return None,
    };
    let after_number = 4 + coded;
    // The block size and rate stated at the end of the header, before
    // its checksum.
    let tail = frame.get(after_number..header.length - 1)?;
    let mut out = Vec::with_capacity(frame.len() + 6);
    out.push(0xFF);
    out.push(0xF8 | u8::from(variable));
    out.extend_from_slice(frame.get(2..4)?);
    out.extend_from_slice(&utf8_number(number)?);
    out.extend_from_slice(tail);
    out.push(crc8(&out));
    let body = frame.get(header.length..frame.len().checked_sub(2)?)?;
    out.extend_from_slice(body);
    let crc = crc16_update(0, &out);
    out.extend_from_slice(&crc.to_be_bytes());
    Some(out)
}

/// A frame header's number in FLAC's extension of UTF-8: up to 36 bits.
fn utf8_number(number: u64) -> Option<Vec<u8>> {
    if number < 0x80 {
        return Some(vec![number as u8]);
    }
    let continuation = match number {
        0..0x800 => 1,
        0x800..0x1_0000 => 2,
        0x1_0000..0x20_0000 => 3,
        0x20_0000..0x400_0000 => 4,
        0x400_0000..0x8000_0000 => 5,
        0x8000_0000..0x10_0000_0000 => 6,
        _ => return None,
    };
    let mut bytes = Vec::with_capacity(continuation + 1);
    let lead_bits = 6 - continuation as u32;
    let lead_mark: u8 = !(0xFFu8 >> (continuation + 1));
    let lead_value = (number >> (6 * continuation)) as u8 & ((1u8 << lead_bits).wrapping_sub(1));
    bytes.push(lead_mark | lead_value);
    for index in (0..continuation).rev() {
        bytes.push(0x80 | ((number >> (6 * index)) & 0x3F) as u8);
    }
    Some(bytes)
}

/// A cut that waits for nothing: the whole file is in `reader`, read
/// where the cut asks.
pub fn cut_file(
    reader: &mut dyn crate::converter::RewindableRead,
    name: &'static str,
    output: &mut dyn Write,
    context: &mut crate::event::Context<'_>,
) -> Result<(), ConvertError> {
    let length = crate::converters::decoded::length_of(reader)?;
    let window = Rc::new(RefCell::new(Window::new(length, FILE_CHUNK)));
    let copy = &context.options.copy;
    let seconds = |microseconds: u64| microseconds as f64 / 1_000_000.0;
    let mut cut = FlacCut::new(
        window.clone(),
        copy.start.map(seconds),
        copy.end.map(seconds),
        copy.strip_metadata,
    );
    // What the window asks for is within what it may hold
    // (`Window::need`), so it is read whole.
    while let CutStep::Need { offset, length } = cut.advance(output)? {
        reader.seek_to(offset)?;
        let mut bytes = vec![0u8; usize::try_from(length).unwrap_or(0)];
        let mut filled = 0;
        while filled < bytes.len() {
            let read = reader.read(&mut bytes[filled..])?;
            if read == 0 {
                break;
            }
            filled += read;
        }
        bytes.truncate(filled);
        window
            .borrow_mut()
            .feed(offset, bytes)
            .map_err(|message| ConvertError::Io(std::io::Error::other(message)))?;
    }
    let done = cut.done();
    for warning in done.warnings {
        context.warning(warning);
    }
    for loss in done.losses {
        context.loss(name, Location::default(), loss);
    }
    let (offset, bytes) = done.amendment;
    context.amend(
        offset,
        bytes,
        "the FLAC stream's description after the cut: its length, block and frame sizes and MD5 signature",
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_coded_as_flac_codes_them() {
        assert_eq!(utf8_number(0x41), Some(vec![0x41]));
        assert_eq!(utf8_number(0x7FF), Some(vec![0xDF, 0xBF]));
        assert_eq!(utf8_number(0x800), Some(vec![0xE0, 0xA0, 0x80]));
        assert_eq!(
            utf8_number(1 << 35),
            Some(vec![0xFE, 0xA0, 0x80, 0x80, 0x80, 0x80, 0x80])
        );
        assert_eq!(utf8_number(1 << 36), None);
    }
}
