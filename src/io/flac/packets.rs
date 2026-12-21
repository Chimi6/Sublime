//! A FLAC file as packets for the streaming decoder (`audio::decode`).
//! The metadata blocks are walked for the stream description and the
//! seek table; the frames are then handed out from a buffer on the
//! file, each as bytes that start at a frame and run on past it: a FLAC
//! frame does not say how long it is, so the decoder does (`open`
//! packets).
//!
//! A seek goes by the seek table when the file has one, and from there
//! (or from the whole file) by bisection: a jump into the file, the
//! first frame found after it, and that frame's own number. A frame is
//! taken for one when its header parses and checks, and the bytes from
//! it to a later header check as a frame does (CRC-16), so a sync code
//! that is only audio is not believed.

use super::crc::crc16_update;
use super::header::{Header, MAX_HEADER_BYTES, parse_header};
use super::meta::{BLOCK_SEEKTABLE, BLOCK_STREAMINFO, StreamInfo};
use crate::audio::decode::{Bytes, Coding, DecodeError, Described, Packet, PacketDecoder, Packets};

/// The bytes read at a time behind the decoder: several ordinary
/// frames.
const READ_BYTES: usize = 1 << 18;

/// The bytes kept ready ahead of the decoder.
const AHEAD: usize = 1 << 16;

/// The most the buffer grows to for one frame: past the largest frame
/// the format describes.
const MAX_FRAME_BYTES: usize = 1 << 23;

/// The bytes read at a jump of a seek, in which a frame is looked for.
const PROBE_BYTES: usize = 1 << 16;

/// The most bytes of a seek table read: 14,000 points.
const MAX_SEEKTABLE_BYTES: u64 = 1 << 18;

/// The most metadata blocks walked.
const MAX_BLOCKS: u32 = 1 << 16;

/// A seek under way: a frame known to start at or before the target,
/// and an offset past which the target's frame does not lie.
struct Bisect {
    target: u64,
    low_sample: u64,
    low_offset: u64,
    high_offset: u64,
    rounds: u32,
}

/// The frames of a FLAC file.
pub struct FlacPackets {
    bytes: Bytes,
    /// Where the walk of the blocks is; zero before the marker is read.
    at: u64,
    blocks: u32,
    info: Option<StreamInfo>,
    /// The seek table's points: a frame's first sample and its offset
    /// from the first frame.
    points: Vec<(u64, u64)>,
    /// The first frame's offset, once the blocks are walked.
    audio: Option<u64>,
    /// The file's bytes from `buffer_at`, and the next frame's offset.
    buffer: Vec<u8>,
    buffer_at: u64,
    position: u64,
    bisect: Option<Bisect>,
}

impl FlacPackets {
    pub fn new(bytes: Bytes) -> FlacPackets {
        FlacPackets {
            bytes,
            at: 0,
            blocks: 0,
            info: None,
            points: Vec::new(),
            audio: None,
            buffer: Vec::new(),
            buffer_at: 0,
            position: 0,
            bisect: None,
        }
    }

    /// Reads the marker (past an ID3 tag set before it) or the next
    /// metadata block.
    fn block(&mut self) -> Result<(), DecodeError> {
        if self.at == 0 {
            let mut start = [0u8; 10];
            let got = self.bytes.read_at(0, &mut start)?;
            let mut marker_at = 0u64;
            if got == 10 && &start[..3] == b"ID3" {
                let size = start[6..]
                    .iter()
                    .fold(0u64, |size, byte| (size << 7) | u64::from(byte & 0x7F));
                marker_at = 10 + size;
            }
            let mut marker = [0u8; 4];
            let got = self.bytes.read_at(marker_at, &mut marker)?;
            if got < 4 || &marker != b"fLaC" {
                return Err(DecodeError::NotAudio("not a FLAC file".to_string()));
            }
            self.at = marker_at + 4;
            return Ok(());
        }
        let mut header = [0u8; 4];
        self.bytes.exact_at(self.at, &mut header)?;
        let last = header[0] & 0x80 != 0;
        let kind = header[0] & 0x7F;
        let length = u64::from(u32::from_be_bytes([0, header[1], header[2], header[3]]));
        let body_at = self.at + 4;
        match (kind, self.info.is_some()) {
            (BLOCK_STREAMINFO, false) => {
                if length < StreamInfo::BYTES as u64 {
                    return Err(DecodeError::damaged(
                        "the FLAC stream description is too short",
                    ));
                }
                let mut body = [0u8; StreamInfo::BYTES];
                self.bytes.exact_at(body_at, &mut body)?;
                self.info = Some(StreamInfo::parse(&body)?);
            }
            (_, false) => {
                return Err(DecodeError::damaged(
                    "the FLAC does not start with its stream description",
                ));
            }
            (BLOCK_STREAMINFO, true) => {
                return Err(DecodeError::damaged("the FLAC has two stream descriptions"));
            }
            (BLOCK_SEEKTABLE, true) if length <= MAX_SEEKTABLE_BYTES && self.points.is_empty() => {
                let mut body = vec![0u8; length as usize];
                self.bytes.exact_at(body_at, &mut body)?;
                for point in body.chunks_exact(18) {
                    let mut sample = [0u8; 8];
                    let mut offset = [0u8; 8];
                    sample.copy_from_slice(&point[..8]);
                    offset.copy_from_slice(&point[8..16]);
                    let sample = u64::from_be_bytes(sample);
                    // A placeholder point is all ones.
                    if sample != u64::MAX {
                        self.points.push((sample, u64::from_be_bytes(offset)));
                    }
                }
            }
            _ => {}
        }
        self.at = body_at + length;
        self.blocks += 1;
        if last {
            self.audio = Some(self.at);
            self.position = self.at;
        } else if self.blocks >= MAX_BLOCKS {
            return Err(DecodeError::damaged(
                "the FLAC has more metadata blocks than any real file",
            ));
        }
        Ok(())
    }

    fn held(&self) -> &[u8] {
        let from = (self.position.saturating_sub(self.buffer_at) as usize).min(self.buffer.len());
        &self.buffer[from..]
    }

    /// Reads on behind what is held until `most` bytes are, or the
    /// file ends. False when nothing was added.
    fn refill(&mut self, most: usize) -> Result<bool, DecodeError> {
        let inside = self.position >= self.buffer_at
            && self.position - self.buffer_at <= self.buffer.len() as u64;
        if inside {
            let passed = (self.position - self.buffer_at) as usize;
            self.buffer.drain(..passed);
        } else {
            self.buffer.clear();
        }
        self.buffer_at = self.position;
        let held = self.buffer.len();
        let end = self.buffer_at + held as u64;
        let left = self.bytes.length().saturating_sub(end);
        let want = (most.saturating_sub(held) as u64).min(left) as usize;
        if want == 0 {
            return Ok(false);
        }
        self.buffer.resize(held + want, 0);
        match self.bytes.read_at(end, &mut self.buffer[held..]) {
            Ok(read) => {
                self.buffer.truncate(held + read);
                Ok(read > 0)
            }
            Err(error) => {
                self.buffer.truncate(held);
                Err(error)
            }
        }
    }

    /// The first sample of the frame `header` heads, when the stream's
    /// description lets it be told.
    fn first_sample(info: &StreamInfo, header: &Header) -> Option<u64> {
        if header.variable {
            return Some(header.number);
        }
        // A stream of one block size numbers its frames.
        (info.min_block_size == info.max_block_size && info.max_block_size > 0)
            .then(|| header.number * u64::from(info.max_block_size))
    }

    /// The first frame that starts in `probe`: where, and its first
    /// sample.
    fn find_frame(info: &StreamInfo, probe: &[u8]) -> Option<(usize, u64)> {
        let fits = |at: usize| {
            let header = parse_header(&probe[at..]).ok()?;
            let rate = header
                .sample_rate
                .is_none_or(|rate| rate == info.sample_rate);
            let bits = header.bits.is_none_or(|bits| bits == info.bits);
            let channels = header.channels() == usize::from(info.channels);
            let size =
                info.max_block_size == 0 || header.block_size <= usize::from(info.max_block_size);
            (rate && bits && channels && size).then_some(header)
        };
        let sync =
            |at: usize| probe[at] == 0xFF && probe.get(at + 1).is_some_and(|b| b & 0xFE == 0xF8);
        let mut at = 0;
        while at + MAX_HEADER_BYTES <= probe.len() {
            at += probe[at..].iter().position(|byte| *byte == 0xFF)?;
            if at + MAX_HEADER_BYTES > probe.len() {
                return None;
            }
            if sync(at)
                && let Some(header) = fits(at)
            {
                // A frame ends where a later header starts, and its
                // last two bytes are the CRC-16 of all before them.
                let mut crc = 0u16;
                let mut summed = at;
                let mut end = at + header.length + 2;
                while end + MAX_HEADER_BYTES <= probe.len() {
                    if sync(end) && fits(end).is_some() {
                        crc = crc16_update(crc, &probe[summed..end - 2]);
                        summed = end - 2;
                        let stored = u16::from_be_bytes([probe[end - 2], probe[end - 1]]);
                        if crc == stored
                            && let Some(sample) = Self::first_sample(info, &header)
                        {
                            return Some((at, sample));
                        }
                    }
                    end += 1;
                }
            }
            at += 1;
        }
        None
    }

    /// One jump of a seek. True when the seek is settled.
    fn jump(&mut self, info: &StreamInfo) -> Result<bool, DecodeError> {
        let Some(bisect) = &mut self.bisect else {
            return Ok(true);
        };
        let span = bisect.high_offset.saturating_sub(bisect.low_offset);
        if span <= 2 * PROBE_BYTES as u64 || bisect.rounds >= 64 {
            return Ok(true);
        }
        bisect.rounds += 1;
        let middle = bisect.low_offset + span / 2;
        let want = (bisect.high_offset - middle).min(PROBE_BYTES as u64) as usize;
        let mut probe = vec![0u8; want];
        let read = self.bytes.read_at(middle, &mut probe)?;
        probe.truncate(read);
        match Self::find_frame(info, &probe) {
            Some((at, sample)) if sample <= bisect.target && sample >= bisect.low_sample => {
                bisect.low_sample = sample;
                bisect.low_offset = middle + at as u64;
            }
            Some((at, _)) if at > 0 => bisect.high_offset = middle + at as u64,
            // No frame told apart in the probe, or one that starts
            // past the target right at the jump: the target is before.
            _ => bisect.high_offset = middle,
        }
        Ok(false)
    }
}

impl Packets for FlacPackets {
    fn open(&mut self) -> Result<Described, DecodeError> {
        while self.audio.is_none() {
            self.block()?;
            self.bytes.progress();
        }
        let Some(info) = self.info else {
            return Err(DecodeError::damaged(
                "the FLAC does not start with its stream description",
            ));
        };
        if info.sample_rate == 0 {
            return Err(DecodeError::damaged("the FLAC declares no sample rate"));
        }
        let known = info.total_samples > 0;
        // A stream that does not say how long it is: what its size
        // would be uncompressed is the most it can last.
        let estimate = || {
            let audio = self.audio.unwrap_or(0);
            let bytes = self.bytes.length().saturating_sub(audio) as f64;
            let frame_bytes = f64::from(info.channels) * f64::from(info.bits) / 8.0;
            bytes / frame_bytes.max(1.0) / f64::from(info.sample_rate)
        };
        Ok(Described {
            container: "flac",
            coding: Coding::Flac,
            private: info.to_bytes().to_vec(),
            sample_rate: info.sample_rate,
            channels: u16::from(info.channels),
            bits: Some(u16::from(info.bits)),
            lead: 0,
            frames: known.then_some(info.total_samples),
            duration: (!known).then(estimate),
            estimated: !known,
            start_us: Some(0),
        })
    }

    fn seek(&mut self, frame: u64, _decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        let (Some(info), Some(audio)) = (self.info, self.audio) else {
            return Ok(0);
        };
        if self.bisect.is_none() {
            let length = self.bytes.length();
            let mut bisect = Bisect {
                target: frame,
                low_sample: 0,
                low_offset: audio,
                high_offset: length,
                rounds: 0,
            };
            for (sample, offset) in &self.points {
                let Some(offset) = audio.checked_add(*offset).filter(|offset| *offset < length)
                else {
                    continue;
                };
                if *sample <= frame && *sample >= bisect.low_sample && offset >= bisect.low_offset {
                    bisect.low_sample = *sample;
                    bisect.low_offset = offset;
                } else if *sample > frame && offset < bisect.high_offset {
                    bisect.high_offset = offset;
                }
            }
            if bisect.high_offset < bisect.low_offset {
                bisect.high_offset = length;
            }
            self.bisect = Some(bisect);
            self.bytes.sparing(Some(PROBE_BYTES as u64));
        }
        loop {
            let settled = match self.jump(&info) {
                Ok(settled) => settled,
                Err(error) if error.waits() => return Err(error),
                Err(error) => {
                    self.bytes.sparing(None);
                    self.bisect = None;
                    return Err(error);
                }
            };
            self.bytes.progress();
            if settled {
                break;
            }
        }
        self.bytes.sparing(None);
        let Some(bisect) = self.bisect.take() else {
            return Ok(0);
        };
        self.position = bisect.low_offset;
        self.buffer.clear();
        self.buffer_at = self.position;
        Ok(bisect.low_sample)
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        if self.audio.is_none() {
            return Ok(None);
        }
        if self.held().len() < AHEAD {
            self.refill(READ_BYTES)?;
        }
        let held = self.held();
        // What follows the last frame and is no frame (padding, a tag
        // at the end) ends a stream that does not say how long it is.
        let unknown = self.info.is_none_or(|info| info.total_samples == 0);
        let stray = held.len() < MAX_HEADER_BYTES || held[0] != 0xFF;
        if held.is_empty() || (unknown && stray) {
            return Ok(None);
        }
        Ok(Some(Packet {
            data: held,
            open: true,
            trim_end: 0,
            restart: None,
            trim_start: 0,
        }))
    }

    fn grow(&mut self) -> Result<bool, DecodeError> {
        let held = self.held().len();
        if held >= MAX_FRAME_BYTES {
            return Err(DecodeError::damaged(
                "a FLAC frame is larger than any frame can be",
            ));
        }
        self.refill((held * 2).max(READ_BYTES))
    }

    fn advance(&mut self, taken: usize) -> Result<(), DecodeError> {
        self.position += taken as u64;
        Ok(())
    }
}
