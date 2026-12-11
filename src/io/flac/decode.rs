//! Decoding FLAC frames: the whole format. Constant, verbatim, fixed and
//! LPC subframes, Rice partitions with 4- and 5-bit parameters and
//! escapes, wasted bits, the three stereo decorrelations, every bit
//! depth from 4 to 32 (a 32-bit stream's side channel is 33 bits and has
//! its own path), any block size, both checksums.
//!
//! A frame is decoded from bytes in memory. When the bytes end before
//! the frame does the decoder says `Incomplete` and has changed nothing,
//! so the reader can fetch more and ask again.

use super::bits::BitReader;
use super::crc::{crc8, crc16};
use super::meta::StreamInfo;

/// The most bytes a frame header takes.
pub const MAX_HEADER_BYTES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// The bytes end inside the frame: more are needed.
    Incomplete,
    /// The bytes are not a frame of this stream.
    Malformed(&'static str),
}

#[cold]
#[inline(never)]
fn malformed<T>(message: &'static str) -> Result<T, FrameError> {
    Err(FrameError::Malformed(message))
}

/// A frame's header, as far as the frame itself says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// The number is the frame's first sample rather than its index.
    pub variable: bool,
    pub block_size: usize,
    /// `None` where the header defers to the stream description.
    pub sample_rate: Option<u32>,
    pub bits: Option<u8>,
    /// 0 to 7: that many channels less one, independent; 8 left and
    /// side, 9 side and right, 10 mid and side.
    pub assignment: u8,
    pub number: u64,
    /// The header's bytes, checksum included.
    pub length: usize,
}

impl Header {
    pub fn channels(&self) -> usize {
        if self.assignment < 8 {
            usize::from(self.assignment) + 1
        } else {
            2
        }
    }
}

/// Parses the frame header at the start of `bytes`.
pub fn parse_header(bytes: &[u8]) -> Result<Header, FrameError> {
    if bytes.len() < 5 {
        return Err(FrameError::Incomplete);
    }
    if bytes[0] != 0xFF || bytes[1] & 0xFE != 0xF8 {
        return malformed("a FLAC frame does not start where the last one ended");
    }
    let variable = bytes[1] & 1 == 1;
    let size_code = bytes[2] >> 4;
    let rate_code = bytes[2] & 0x0F;
    let assignment = bytes[3] >> 4;
    let bits_code = (bytes[3] >> 1) & 0x07;
    if bytes[3] & 1 != 0 || assignment > 10 || size_code == 0 || rate_code == 15 || bits_code == 3 {
        return malformed("a FLAC frame header uses a reserved value");
    }
    // The frame or sample number, coded as UTF-8 codes characters.
    let lead = bytes[4];
    let extra = lead.leading_ones() as usize;
    let (mut number, continuation) = match extra {
        0 => (u64::from(lead), 0),
        2..=7 => (u64::from(lead) & (0x7F >> extra), extra - 1),
        _ => return malformed("a FLAC frame number is not coded as it must be"),
    };
    let mut at = 5;
    for _ in 0..continuation {
        let Some(byte) = bytes.get(at) else {
            return Err(FrameError::Incomplete);
        };
        if byte & 0xC0 != 0x80 {
            return malformed("a FLAC frame number is not coded as it must be");
        }
        number = (number << 6) | u64::from(byte & 0x3F);
        at += 1;
    }
    let tail = match size_code {
        6 => 1,
        7 => 2,
        _ => 0,
    } + match rate_code {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    if bytes.len() < at + tail + 1 {
        return Err(FrameError::Incomplete);
    }
    let block_size = match size_code {
        1 => 192,
        2..=5 => 576 << (size_code - 2),
        6 => {
            at += 1;
            usize::from(bytes[at - 1]) + 1
        }
        7 => {
            at += 2;
            usize::from(u16::from_be_bytes([bytes[at - 2], bytes[at - 1]])) + 1
        }
        _ => 256 << (size_code - 8),
    };
    let sample_rate = match rate_code {
        0 => None,
        1 => Some(88_200),
        2 => Some(176_400),
        3 => Some(192_000),
        4 => Some(8_000),
        5 => Some(16_000),
        6 => Some(22_050),
        7 => Some(24_000),
        8 => Some(32_000),
        9 => Some(44_100),
        10 => Some(48_000),
        11 => Some(96_000),
        12 => {
            at += 1;
            Some(u32::from(bytes[at - 1]) * 1000)
        }
        _ => {
            at += 2;
            let value = u32::from(u16::from_be_bytes([bytes[at - 2], bytes[at - 1]]));
            Some(if rate_code == 13 { value } else { value * 10 })
        }
    };
    let bits = match bits_code {
        0 => None,
        1 => Some(8),
        2 => Some(12),
        4 => Some(16),
        5 => Some(20),
        6 => Some(24),
        _ => Some(32),
    };
    if crc8(&bytes[..at]) != bytes[at] {
        return malformed("a FLAC frame header's checksum does not match");
    }
    Ok(Header {
        variable,
        block_size,
        sample_rate,
        bits,
        assignment,
        number,
        length: at + 1,
    })
}

/// What a decoded frame was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub header: Header,
    /// The frame's bytes, from its sync code through its checksum.
    pub bytes: usize,
}

/// Undoes a fixed predictor of `order` over `samples`, whose first
/// `order` values are warm-up samples and the rest residuals. Wrapping
/// arithmetic is exact here: the sums are plain integer combinations, so
/// they are right modulo 2^32 and a valid stream's samples fit.
fn restore_fixed(samples: &mut [i32], order: usize) {
    match order {
        1 => {
            for index in 1..samples.len() {
                samples[index] = samples[index].wrapping_add(samples[index - 1]);
            }
        }
        2 => {
            for index in 2..samples.len() {
                let prediction = samples[index - 1]
                    .wrapping_mul(2)
                    .wrapping_sub(samples[index - 2]);
                samples[index] = samples[index].wrapping_add(prediction);
            }
        }
        3 => {
            for index in 3..samples.len() {
                let prediction = samples[index - 1]
                    .wrapping_sub(samples[index - 2])
                    .wrapping_mul(3)
                    .wrapping_add(samples[index - 3]);
                samples[index] = samples[index].wrapping_add(prediction);
            }
        }
        4 => {
            for index in 4..samples.len() {
                let outer = samples[index - 1].wrapping_add(samples[index - 3]);
                let prediction = outer
                    .wrapping_mul(4)
                    .wrapping_sub(samples[index - 2].wrapping_mul(6))
                    .wrapping_sub(samples[index - 4]);
                samples[index] = samples[index].wrapping_add(prediction);
            }
        }
        _ => {}
    }
}

/// The fixed predictors' coefficients, most recent sample first.
const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];

/// Undoes a linear predictor whose `ORDER` coefficients are given oldest
/// sample first. The sum is exact in 64 bits: 32 products of a 32-bit
/// sample and a 15-bit coefficient.
fn restore_lpc<const ORDER: usize>(samples: &mut [i32], oldest_first: &[i64], shift: u32) {
    let Ok(coefficients): Result<[i64; ORDER], _> = oldest_first.try_into() else {
        return;
    };
    for index in ORDER..samples.len() {
        let mut sum = 0i64;
        let history = &samples[index - ORDER..index];
        for tap in 0..ORDER {
            sum += coefficients[tap] * i64::from(history[tap]);
        }
        samples[index] = samples[index].wrapping_add((sum >> shift) as i32);
    }
}

/// `restore_lpc` for the shorter predictors. Each sample waits on the
/// one before it, so what bounds the loop is the path from one sample
/// to the next: here that is one product, one sum, the shift and the
/// residual, because the rest of a sample's sum (every term but the
/// newest sample's) is made a turn early, while the sample before is.
/// Past eight coefficients the multiplications themselves take longer
/// than that path and the plain loop is as fast.
fn restore_lpc_early<const ORDER: usize>(samples: &mut [i32], oldest_first: &[i64], shift: u32) {
    let Ok(coefficients): Result<[i64; ORDER], _> = oldest_first.try_into() else {
        return;
    };
    if samples.len() <= ORDER || ORDER == 0 {
        return;
    }
    let last = ORDER - 1;
    let older_of = |history: &[i32]| {
        let mut older = 0i64;
        for tap in 0..last {
            older += coefficients[tap] * i64::from(history[tap]);
        }
        older
    };
    let mut newest = samples[last];
    let mut older = older_of(&samples[..last]);
    for index in ORDER..samples.len() {
        let sum = older + coefficients[last] * i64::from(newest);
        older = older_of(&samples[index + 1 - ORDER..index]);
        newest = samples[index].wrapping_add((sum >> shift) as i32);
        samples[index] = newest;
    }
}

/// `restore_lpc` in 32-bit arithmetic, for a stream whose sums fit it
/// (`fits_narrow`): the sums are then the same numbers, and wrapping
/// arithmetic leaves them so.
fn restore_narrow<const ORDER: usize>(samples: &mut [i32], oldest_first: &[i64], shift: u32) {
    let mut coefficients = [0i32; ORDER];
    for (slot, coefficient) in coefficients.iter_mut().zip(oldest_first) {
        *slot = *coefficient as i32;
    }
    for index in ORDER..samples.len() {
        let mut sum = 0i32;
        let history = &samples[index - ORDER..index];
        for tap in 0..ORDER {
            sum = sum.wrapping_add(coefficients[tap].wrapping_mul(history[tap]));
        }
        samples[index] = samples[index].wrapping_add(sum >> shift);
    }
}

/// `restore_lpc_early` in 32-bit arithmetic.
fn restore_narrow_early<const ORDER: usize>(samples: &mut [i32], oldest_first: &[i64], shift: u32) {
    let mut coefficients = [0i32; ORDER];
    for (slot, coefficient) in coefficients.iter_mut().zip(oldest_first) {
        *slot = *coefficient as i32;
    }
    if samples.len() <= ORDER || ORDER == 0 {
        return;
    }
    let last = ORDER - 1;
    let older_of = |history: &[i32]| {
        let mut older = 0i32;
        for tap in 0..last {
            older = older.wrapping_add(coefficients[tap].wrapping_mul(history[tap]));
        }
        older
    };
    let mut newest = samples[last];
    let mut older = older_of(&samples[..last]);
    for index in ORDER..samples.len() {
        let sum = older.wrapping_add(coefficients[last].wrapping_mul(newest));
        older = older_of(&samples[index + 1 - ORDER..index]);
        newest = samples[index].wrapping_add(sum >> shift);
        samples[index] = newest;
    }
}

/// `restore_lpc` for any order: the orders past sixteen (a subset
/// stream stops at twelve up to 48 kHz, and few encoders go further
/// above it).
fn restore_lpc_long(samples: &mut [i32], oldest_first: &[i64], shift: u32) {
    let order = oldest_first.len();
    for index in order..samples.len() {
        let history = &samples[index - order..index];
        let sum: i64 = history
            .iter()
            .zip(oldest_first)
            .map(|(sample, coefficient)| coefficient * i64::from(*sample))
            .sum();
        samples[index] = samples[index].wrapping_add((sum >> shift) as i32);
    }
}

/// Whether every sum of a predictor of `order` coefficients of
/// `precision` bits over samples of `bits` bits fits 32 bits: the rule
/// the reference decoder picks its 32-bit loop by.
fn fits_narrow(bits: u32, precision: u32, order: usize) -> bool {
    order > 0 && bits + precision + order.ilog2() <= 32
}

fn restore_lpc_any(samples: &mut [i32], oldest_first: &[i64], shift: u32, narrow: bool) {
    if narrow {
        match oldest_first.len() {
            1 => restore_narrow_early::<1>(samples, oldest_first, shift),
            2 => restore_narrow_early::<2>(samples, oldest_first, shift),
            3 => restore_narrow_early::<3>(samples, oldest_first, shift),
            4 => restore_narrow_early::<4>(samples, oldest_first, shift),
            5 => restore_narrow_early::<5>(samples, oldest_first, shift),
            6 => restore_narrow_early::<6>(samples, oldest_first, shift),
            7 => restore_narrow_early::<7>(samples, oldest_first, shift),
            8 => restore_narrow_early::<8>(samples, oldest_first, shift),
            9 => restore_narrow_early::<9>(samples, oldest_first, shift),
            10 => restore_narrow_early::<10>(samples, oldest_first, shift),
            11 => restore_narrow_early::<11>(samples, oldest_first, shift),
            12 => restore_narrow::<12>(samples, oldest_first, shift),
            _ => restore_lpc_long(samples, oldest_first, shift),
        }
        return;
    }
    match oldest_first.len() {
        1 => restore_lpc_early::<1>(samples, oldest_first, shift),
        2 => restore_lpc_early::<2>(samples, oldest_first, shift),
        3 => restore_lpc_early::<3>(samples, oldest_first, shift),
        4 => restore_lpc_early::<4>(samples, oldest_first, shift),
        5 => restore_lpc_early::<5>(samples, oldest_first, shift),
        6 => restore_lpc_early::<6>(samples, oldest_first, shift),
        7 => restore_lpc_early::<7>(samples, oldest_first, shift),
        8 => restore_lpc_early::<8>(samples, oldest_first, shift),
        9 => restore_lpc::<9>(samples, oldest_first, shift),
        10 => restore_lpc::<10>(samples, oldest_first, shift),
        11 => restore_lpc::<11>(samples, oldest_first, shift),
        12 => restore_lpc::<12>(samples, oldest_first, shift),
        13 => restore_lpc::<13>(samples, oldest_first, shift),
        14 => restore_lpc::<14>(samples, oldest_first, shift),
        15 => restore_lpc::<15>(samples, oldest_first, shift),
        16 => restore_lpc::<16>(samples, oldest_first, shift),
        _ => restore_lpc_long(samples, oldest_first, shift),
    }
}

/// Undoes a predictor over 33-bit samples: `wide` holds the warm-up
/// samples, `residuals` the rest.
fn restore_wide(wide: &mut [i64], residuals: &[i32], oldest_first: &[i64], shift: u32) {
    let order = oldest_first.len();
    for index in order..wide.len() {
        let history = &wide[index - order..index];
        let sum = history
            .iter()
            .zip(oldest_first)
            .fold(0i64, |sum, (sample, coefficient)| {
                sum.wrapping_add(coefficient.wrapping_mul(*sample))
            });
        wide[index] = i64::from(residuals[index]).wrapping_add(sum >> shift);
    }
}

/// Reads a subframe's residuals into `samples[order..]`.
fn read_residuals(
    reader: &mut BitReader<'_>,
    order: usize,
    samples: &mut [i32],
) -> Result<(), FrameError> {
    let method = reader.read(2);
    if method > 1 {
        return malformed("a FLAC residual uses a reserved coding");
    }
    let parameter_bits = if method == 0 { 4 } else { 5 };
    let escape = (1u64 << parameter_bits) - 1;
    let partition_order = reader.read(4) as u32;
    let block_size = samples.len();
    let partition_samples = block_size >> partition_order;
    let uneven = (partition_samples << partition_order) != block_size;
    if partition_samples < order || (partition_order > 0 && uneven) {
        return malformed("a FLAC residual's partitions do not fit its block");
    }
    let mut start = order;
    for partition in 0..1usize << partition_order {
        let end = if partition == 0 {
            partition_samples
        } else {
            start + partition_samples
        };
        let Some(values) = samples.get_mut(start..end) else {
            return malformed("a FLAC residual's partitions do not fit its block");
        };
        let parameter = reader.read(parameter_bits);
        if parameter == escape {
            let raw_bits = reader.read(5) as u32;
            for value in values.iter_mut() {
                *value = reader.read_signed(raw_bits) as i32;
            }
        } else {
            let parameter = parameter as u32;
            let excess = reader.read_rice_partition(parameter, values);
            if excess >> 32 != 0 {
                if reader.overrun() {
                    return Err(FrameError::Incomplete);
                }
                return malformed("a FLAC residual is too large for its sample");
            }
        }
        if reader.overrun() {
            return Err(FrameError::Incomplete);
        }
        start = end;
    }
    Ok(())
}

/// Adds a frame of two channels to `interleaved`, each pair of samples
/// made into a left and a right by `pair`: one growth of the buffer and
/// a loop over fixed pairs, which the compiler turns into vector code.
#[inline(always)]
fn weave(
    first: &[i32],
    second: &[i32],
    interleaved: &mut Vec<i32>,
    pair: impl Fn(i32, i32) -> [i32; 2],
) {
    let start = interleaved.len();
    interleaved.resize(start + first.len() * 2, 0);
    let slots = interleaved[start..].chunks_exact_mut(2);
    for ((slot, first), second) in slots.zip(first).zip(second) {
        slot.copy_from_slice(&pair(*first, *second));
    }
}

/// What kind of samples a subframe left behind.
enum Decoded {
    /// In the channel's own buffer.
    Narrow,
    /// 33-bit samples, in the wide buffer.
    Wide,
}

/// Decodes frames of one stream, keeping its buffers between frames.
pub struct Decoder {
    info: StreamInfo,
    channels: Vec<Vec<i32>>,
    wide: Vec<i64>,
    coefficients: Vec<i64>,
}

impl Decoder {
    pub fn new(info: &StreamInfo) -> Decoder {
        Decoder {
            info: *info,
            channels: (0..info.channels).map(|_| Vec::new()).collect(),
            wide: Vec::new(),
            coefficients: Vec::with_capacity(32),
        }
    }

    /// Decodes one subframe of samples `bits` wide into channel
    /// `channel`'s buffer, or the wide buffer when they are 33 bits.
    fn subframe(
        &mut self,
        reader: &mut BitReader<'_>,
        channel: usize,
        bits: u32,
        block_size: usize,
    ) -> Result<Decoded, FrameError> {
        let head = reader.read(8) as u32;
        if head & 0x80 != 0 {
            return malformed("a FLAC subframe does not start with its padding bit");
        }
        let kind = (head >> 1) & 0x3F;
        let mut wasted = 0u32;
        if head & 1 == 1 {
            let more = reader.read_unary();
            if more >= u64::from(bits) {
                if reader.overrun() {
                    return Err(FrameError::Incomplete);
                }
                return malformed("a FLAC subframe wastes more bits than it has");
            }
            wasted = more as u32 + 1;
        }
        if wasted >= bits {
            return malformed("a FLAC subframe wastes more bits than it has");
        }
        let bits = bits - wasted;
        let samples = &mut self.channels[channel];
        samples.clear();
        samples.resize(block_size, 0);
        let is_wide = bits > 32;
        if is_wide {
            self.wide.clear();
            self.wide.resize(block_size, 0);
        }
        let order = match kind {
            0 | 1 => 0,
            8..=12 => (kind - 8) as usize,
            32..=63 => (kind - 31) as usize,
            _ => return malformed("a FLAC subframe is of a reserved kind"),
        };
        if order > block_size {
            return malformed("a FLAC predictor is longer than its block");
        }
        match kind {
            0 => {
                let value = reader.read_signed(bits);
                if is_wide {
                    self.wide.fill(value);
                } else {
                    samples.fill(value as i32);
                }
            }
            1 => {
                if is_wide {
                    for value in self.wide.iter_mut() {
                        *value = reader.read_signed(bits);
                    }
                } else {
                    for value in samples.iter_mut() {
                        *value = reader.read_signed(bits) as i32;
                    }
                }
            }
            _ => {
                for index in 0..order {
                    let value = reader.read_signed(bits);
                    if is_wide {
                        self.wide[index] = value;
                    } else {
                        samples[index] = value as i32;
                    }
                }
                self.coefficients.clear();
                let mut shift = 0u32;
                let mut narrow = false;
                if kind >= 32 {
                    let precision = reader.read(4) as u32 + 1;
                    if precision == 16 {
                        if reader.overrun() {
                            return Err(FrameError::Incomplete);
                        }
                        return malformed("a FLAC predictor uses a reserved precision");
                    }
                    let signed_shift = reader.read_signed(5);
                    if signed_shift < 0 {
                        return malformed("a FLAC predictor shifts the wrong way");
                    }
                    shift = signed_shift as u32;
                    narrow = fits_narrow(bits, precision, order);
                    for _ in 0..order {
                        self.coefficients.push(reader.read_signed(precision));
                    }
                    // Stored most recent sample first; used oldest first.
                    self.coefficients.reverse();
                } else {
                    self.coefficients.extend(FIXED[order].iter().rev().copied());
                }
                read_residuals(reader, order, samples)?;
                if is_wide {
                    restore_wide(&mut self.wide, samples, &self.coefficients, shift);
                } else if kind >= 32 {
                    restore_lpc_any(samples, &self.coefficients, shift, narrow);
                } else {
                    restore_fixed(samples, order);
                }
            }
        }
        if reader.overrun() {
            return Err(FrameError::Incomplete);
        }
        if is_wide {
            if wasted > 0 {
                for value in self.wide.iter_mut() {
                    *value <<= wasted;
                }
            }
            return Ok(Decoded::Wide);
        }
        if wasted > 0 {
            for value in samples.iter_mut() {
                *value <<= wasted;
            }
        }
        Ok(Decoded::Narrow)
    }

    /// Decodes the frame at the start of `bytes`, adding its samples,
    /// interleaved, to `interleaved`. On any error nothing is added.
    pub fn decode(
        &mut self,
        bytes: &[u8],
        interleaved: &mut Vec<i32>,
    ) -> Result<Frame, FrameError> {
        let header = parse_header(bytes)?;
        let channels = header.channels();
        let bits = u32::from(header.bits.unwrap_or(self.info.bits));
        let rate = header.sample_rate.unwrap_or(self.info.sample_rate);
        if channels != usize::from(self.info.channels)
            || bits != u32::from(self.info.bits)
            || rate != self.info.sample_rate
        {
            return malformed(
                "a FLAC frame has other channels, bits or rate than the stream declares",
            );
        }
        let block_size = header.block_size;
        let mut reader = BitReader::new(&bytes[header.length..]);
        // The side channel of a decorrelated pair has one more bit.
        let side_channel = match header.assignment {
            8 | 10 => Some(1),
            9 => Some(0),
            _ => None,
        };
        let mut side_is_wide = false;
        for channel in 0..channels {
            let is_side = side_channel == Some(channel);
            let channel_bits = bits + u32::from(is_side);
            let decoded = self.subframe(&mut reader, channel, channel_bits, block_size)?;
            if matches!(decoded, Decoded::Wide) {
                side_is_wide = true;
            }
        }
        reader.align();
        let stored = reader.read(16) as u16;
        if reader.overrun() {
            return Err(FrameError::Incomplete);
        }
        let length = header.length + reader.bytes_taken();
        if crc16(&bytes[..length - 2]) != stored {
            return malformed("a FLAC frame's checksum does not match: the file is damaged");
        }
        self.interleave(header.assignment, bits, side_is_wide, interleaved);
        Ok(Frame {
            header,
            bytes: length,
        })
    }

    /// Adds the decoded channels to `interleaved`, undoing the stereo
    /// decorrelation.
    fn interleave(
        &self,
        assignment: u8,
        bits: u32,
        side_is_wide: bool,
        interleaved: &mut Vec<i32>,
    ) {
        if assignment < 8 {
            let count = self.channels.len();
            if let [left, right] = self.channels.as_slice() {
                weave(left, right, interleaved, |left, right| [left, right]);
                return;
            }
            if let [only] = self.channels.as_slice() {
                interleaved.extend_from_slice(only);
                return;
            }
            let frames = self.channels[0].len();
            let start = interleaved.len();
            interleaved.resize(start + frames * count, 0);
            for (channel, samples) in self.channels.iter().enumerate() {
                let slots = interleaved[start + channel..].iter_mut().step_by(count);
                for (slot, sample) in slots.zip(samples) {
                    *slot = *sample;
                }
            }
            return;
        }
        let first = &self.channels[0];
        let second = &self.channels[1];
        // Sums of a mid and a side sample need two bits more than a
        // sample: 32-bit arithmetic is exact up to 30 bits.
        let exact = bits <= 30;
        let side_at = |index: usize, narrow: &[i32]| {
            if side_is_wide {
                self.wide[index]
            } else {
                i64::from(narrow[index])
            }
        };
        match assignment {
            8 if exact => {
                weave(first, second, interleaved, |left, side| {
                    [left, left.wrapping_sub(side)]
                });
            }
            8 => {
                for (index, left) in first.iter().enumerate() {
                    let right = i64::from(*left) - side_at(index, second);
                    interleaved.extend_from_slice(&[*left, right as i32]);
                }
            }
            9 if exact => {
                weave(first, second, interleaved, |side, right| {
                    [side.wrapping_add(right), right]
                });
            }
            9 => {
                for (index, right) in second.iter().enumerate() {
                    let left = side_at(index, first) + i64::from(*right);
                    interleaved.extend_from_slice(&[left as i32, *right]);
                }
            }
            _ if exact => {
                weave(first, second, interleaved, |mid, side| {
                    let doubled = (mid << 1) | (side & 1);
                    [
                        doubled.wrapping_add(side) >> 1,
                        doubled.wrapping_sub(side) >> 1,
                    ]
                });
            }
            _ => {
                for (index, mid) in first.iter().enumerate() {
                    let side = side_at(index, second);
                    let doubled = (i64::from(*mid) << 1) | (side & 1);
                    let left = (doubled + side) >> 1;
                    let right = (doubled - side) >> 1;
                    interleaved.extend_from_slice(&[left as i32, right as i32]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::flac::bits::BitWriter;

    /// A frame: `header`, its checksum, the body `body` writes, and the
    /// frame's checksum.
    fn frame(header: &[u8], body: impl Fn(&mut BitWriter)) -> Vec<u8> {
        let mut writer = BitWriter::default();
        for byte in header {
            writer.write(u32::from(*byte), 8);
        }
        writer.write(u32::from(crc8(header)), 8);
        body(&mut writer);
        writer.align();
        let checksum = crc16(&writer.bytes);
        writer.bytes.extend_from_slice(&checksum.to_be_bytes());
        writer.bytes
    }

    fn mono(bits: u8) -> StreamInfo {
        StreamInfo {
            sample_rate: 44100,
            channels: 1,
            bits,
            ..StreamInfo::default()
        }
    }

    /// What no encoder at hand writes: a fixed predictor with a wasted
    /// bit, an escaped partition of raw residuals beside a Rice one.
    #[test]
    fn escaped_partitions_and_wasted_bits_decode() {
        // 16 samples of 8 bits at 44.1 kHz, one channel, frame 0.
        let header = [0xFF, 0xF8, 0x69, 0x02, 0x00, 15];
        let raw = [1i64, -2, 3, -4, 0, 2, -1];
        let coded = [0u32, 1, 2, 5, 0, 3, 4, 1];
        let bytes = frame(&header, |writer| {
            // A fixed predictor of order 1, one wasted bit.
            writer.write((9 << 1) | 1, 8);
            writer.write_unary(0);
            writer.write_signed(5, 7);
            // 4-bit parameters, two partitions.
            writer.write(0, 2);
            writer.write(1, 4);
            writer.write(15, 4);
            writer.write(3, 5);
            for value in raw {
                writer.write_signed(value, 3);
            }
            writer.write(1, 4);
            for value in coded {
                writer.write_rice(value, 1);
            }
        });
        let mut decoder = Decoder::new(&mono(8));
        let mut samples = Vec::new();
        let decoded = decoder.decode(&bytes, &mut samples).expect("decodes");
        assert_eq!(decoded.bytes, bytes.len());
        let mut expected = vec![5i32];
        let unfolded = coded.map(|value| ((value >> 1) as i32) ^ -((value & 1) as i32));
        for residual in raw.iter().map(|value| *value as i32).chain(unfolded) {
            let last = expected[expected.len() - 1];
            expected.push(last + residual);
        }
        let expected: Vec<i32> = expected.iter().map(|sample| sample << 1).collect();
        assert_eq!(samples, expected);
        // Cut anywhere, the frame is incomplete, never wrong.
        for length in 0..bytes.len() {
            let mut partial = Vec::new();
            let result = decoder.decode(&bytes[..length], &mut partial);
            assert_eq!(result, Err(FrameError::Incomplete), "{length}");
            assert!(partial.is_empty());
        }
        let mut damaged = bytes.clone();
        damaged[8] ^= 1;
        assert!(matches!(
            decoder.decode(&damaged, &mut samples),
            Err(FrameError::Malformed(_))
        ));
    }

    #[test]
    fn constant_and_verbatim_subframes_decode() {
        let header = [0xFF, 0xF8, 0x69, 0x08, 0x00, 3];
        let bytes = frame(&header, |writer| {
            writer.write(1 << 1, 8);
            for value in [-32768i64, 32767, 0, -1] {
                writer.write_signed(value, 16);
            }
        });
        let mut decoder = Decoder::new(&mono(16));
        let mut samples = Vec::new();
        decoder.decode(&bytes, &mut samples).expect("decodes");
        assert_eq!(samples, [-32768, 32767, 0, -1]);
        let bytes = frame(&header, |writer| {
            writer.write(0, 8);
            writer.write_signed(-1234, 16);
        });
        samples.clear();
        decoder.decode(&bytes, &mut samples).expect("decodes");
        assert_eq!(samples, [-1234; 4]);
    }

    /// A variable-block-size frame is numbered by its first sample, and
    /// states its rate and size at the end of its header.
    #[test]
    fn headers_of_variable_block_streams_parse() {
        // Sample number 5000 as UTF-8 codes it; 1000 samples; 12345 Hz.
        let mut header = vec![0xFF, 0xF9, 0x7D, 0x08, 0xE1, 0x8E, 0x88];
        header.extend_from_slice(&999u16.to_be_bytes());
        header.extend_from_slice(&12345u16.to_be_bytes());
        header.push(crc8(&header));
        let parsed = parse_header(&header).expect("parses");
        assert!(parsed.variable);
        assert_eq!(parsed.number, 5000);
        assert_eq!(parsed.block_size, 1000);
        assert_eq!(parsed.sample_rate, Some(12345));
        assert_eq!(parsed.bits, Some(16));
        assert_eq!(parsed.length, header.len());
        for length in 0..header.len() {
            assert_eq!(parse_header(&header[..length]), Err(FrameError::Incomplete));
        }
        for reserved in [[0xFF, 0xF8, 0x09, 0x08, 0], [0xFF, 0xF8, 0x6F, 0x08, 0]] {
            assert!(matches!(
                parse_header(&reserved),
                Err(FrameError::Malformed(_))
            ));
        }
        assert!(matches!(
            parse_header(&[0xFF, 0xF8, 0x69, 0x06, 0]),
            Err(FrameError::Malformed(_))
        ));
        assert!(matches!(
            parse_header(&[0x00, 0xF8, 0x69, 0x08, 0]),
            Err(FrameError::Malformed(_))
        ));
    }
}
