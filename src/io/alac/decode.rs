//! The decoder: the magic cookie, the elements of a packet, the Rice
//! decoder, the adaptive predictor, and the pair's unmixing.
//!
//! The arithmetic is the reference's, 32-bit and wrapping where it
//! wraps: a damaged packet decodes to wrong samples or an error, never to
//! a panic, and a sound one to the encoder's samples exactly.

use crate::audio::{AudioError, Layout};
use crate::io::mp3::bits::BitReader;

/// The most frames a packet may hold. Apple's encoder writes 4096; the
/// cookie may say more, up to this, and the buffers are sized by it.
pub const MAX_FRAME: u32 = 1 << 16;

/// The most channels a stream has.
const MAX_CHANNELS: usize = 8;

/// The element identifiers (the AAC syntax's).
const SINGLE: u32 = 0;
const PAIR: u32 = 1;
const COUPLING: u32 = 2;
const LFE: u32 = 3;
const DATA: u32 = 4;
const PROGRAM: u32 = 5;
const FILL: u32 = 6;
const END: u32 = 7;

/// Where each channel of the stream's elements goes in the output (WAV
/// order), by channel count, and the speakers those are.
const PLACES: [&[usize]; MAX_CHANNELS] = [
    &[0],
    &[0, 1],
    &[2, 0, 1],
    &[2, 0, 1, 3],
    &[2, 0, 1, 3, 4],
    &[2, 0, 1, 4, 5, 3],
    &[2, 0, 1, 4, 5, 6, 3],
    &[2, 6, 7, 0, 1, 4, 5, 3],
];
const LAYOUTS: [u32; MAX_CHANNELS] = [0x4, 0x3, 0x7, 0x107, 0x37, 0x3F, 0x13F, 0xFF];

/// The magic cookie: `ALACSpecificConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cookie {
    /// Frames in a packet, but for the last, which may say fewer.
    pub frame_length: u32,
    /// Bits a sample: 16, 20, 24 or 32.
    pub bit_depth: u8,
    /// The Rice coder's tuning: history multiplier, initial history and
    /// the largest parameter.
    pub history_mult: u8,
    pub initial_history: u8,
    pub rice_limit: u8,
    pub channels: u8,
    pub sample_rate: u32,
}

impl Cookie {
    /// The bytes of `ALACSpecificConfig`.
    pub const BYTES: usize = 24;

    /// Reads a cookie: its 24 bytes, or the same inside the `frma` and
    /// `alac` atoms an old QuickTime cookie wraps it in, or with the
    /// `alac` box's header (size, type, version and flags) before it.
    pub fn parse(setup: &[u8]) -> Result<Cookie, AudioError> {
        let bytes = Cookie::locate(setup)
            .ok_or_else(|| AudioError::malformed("the ALAC setup is shorter than its 24 bytes"))?;
        let word = |at: usize| {
            u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let cookie = Cookie {
            frame_length: word(0),
            bit_depth: bytes[5],
            history_mult: bytes[6],
            initial_history: bytes[7],
            rice_limit: bytes[8],
            channels: bytes[9],
            sample_rate: word(20),
        };
        if cookie.frame_length == 0 || cookie.frame_length > MAX_FRAME {
            return Err(AudioError::unsupported(format!(
                "an ALAC stream of {} frames a packet is not decoded (at most {MAX_FRAME} is)",
                cookie.frame_length
            )));
        }
        if !matches!(cookie.bit_depth, 16 | 20 | 24 | 32) {
            return Err(AudioError::unsupported(format!(
                "ALAC of {} bits a sample is not decoded: 16, 20, 24 and 32 are",
                cookie.bit_depth
            )));
        }
        if cookie.channels == 0 || usize::from(cookie.channels) > MAX_CHANNELS {
            return Err(AudioError::unsupported(format!(
                "an ALAC stream of {} channels is not decoded: one to eight are",
                cookie.channels
            )));
        }
        Ok(cookie)
    }

    fn locate(setup: &[u8]) -> Option<&[u8]> {
        // An atom's header first: its size and its type.
        let mut rest = setup;
        loop {
            let kind = rest.get(4..8)?;
            match kind {
                b"frma" => {
                    let size = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
                    rest = rest.get(size.max(8)..)?;
                }
                // The box's header, version and flags.
                b"alac" if rest.len() >= 12 + Cookie::BYTES => {
                    rest = rest.get(12..)?;
                    break;
                }
                _ => break,
            }
        }
        rest.get(..Cookie::BYTES)
    }
}

/// An ALAC decoder.
///
/// ```text
/// let mut decoder = Decoder::new(cookie)?;
/// let mut planes = vec![Vec::new(); usize::from(decoder.channels())];
/// for packet in packets {
///     let frames = decoder.decode_int(packet, &mut planes)?;
///     // planes[c][..frames] is channel c at decoder.bits() bits
/// }
/// ```
///
/// Channels come out in WAV's order (`layout` names the speakers), not
/// the stream's.
pub struct Decoder {
    cookie: Cookie,
    /// The residuals of an element's channels, then their samples.
    residuals: [Vec<i32>; 2],
    samples: [Vec<i32>; 2],
    /// The low bits a wide sample keeps apart.
    low_bits: [Vec<u32>; 2],
    /// Wider planes for `decode`'s floats.
    wide: Vec<Vec<i32>>,
}

/// One channel's predictor, as an element states it.
#[derive(Clone, Copy)]
struct Predictor {
    kind: u32,
    quantization: u32,
    history_mult: u32,
    order: usize,
    coefficients: [i16; 32],
}

impl Decoder {
    /// A decoder for the stream `setup`, a magic cookie, describes.
    pub fn new(setup: &[u8]) -> Result<Decoder, AudioError> {
        let cookie = Cookie::parse(setup)?;
        let length = cookie.frame_length as usize;
        let room = || vec![0i32; length];
        Ok(Decoder {
            cookie,
            residuals: [room(), room()],
            samples: [room(), room()],
            low_bits: [vec![0; length], vec![0; length]],
            wide: Vec::new(),
        })
    }

    pub fn cookie(&self) -> &Cookie {
        &self.cookie
    }

    pub fn sample_rate(&self) -> u32 {
        self.cookie.sample_rate
    }

    pub fn channels(&self) -> u16 {
        u16::from(self.cookie.channels)
    }

    /// Bits a sample of what `decode_int` gives.
    pub fn bits(&self) -> u32 {
        u32::from(self.cookie.bit_depth)
    }

    /// Which speaker each channel is for.
    pub fn layout(&self) -> Layout {
        let index = usize::from(self.cookie.channels).saturating_sub(1);
        Layout(LAYOUTS.get(index).copied().unwrap_or(0))
    }

    /// The most frames one packet decodes to.
    pub fn max_frames(&self) -> usize {
        self.cookie.frame_length as usize
    }

    /// Nothing carries from one packet to the next: here for the
    /// decoders' common shape.
    pub fn reset(&mut self) {}

    /// Decodes one packet into `planes` as floats, full scale at one:
    /// `decode_int`'s samples over two to the depth less one.
    pub fn decode(&mut self, packet: &[u8], planes: &mut [Vec<f32>]) -> Result<usize, AudioError> {
        let channels = usize::from(self.cookie.channels);
        if planes.len() < channels {
            return Err(too_few_planes());
        }
        let mut wide = std::mem::take(&mut self.wide);
        wide.resize(channels, Vec::new());
        let decoded = self.decode_int(packet, &mut wide);
        let scale = 1.0 / (1u64 << (self.bits() - 1)) as f64;
        if let Ok(frames) = decoded {
            for (plane, samples) in planes.iter_mut().zip(&wide) {
                plane.clear();
                plane.extend(
                    samples[..frames]
                        .iter()
                        .map(|sample| (f64::from(*sample) * scale) as f32),
                );
            }
        }
        self.wide = wide;
        decoded
    }

    /// Decodes one packet into `planes`, one vector for each channel
    /// (it must have at least `channels()`): each is cleared and filled
    /// with the packet's samples, right-justified at `bits()`. The count
    /// of frames.
    pub fn decode_int(
        &mut self,
        packet: &[u8],
        planes: &mut [Vec<i32>],
    ) -> Result<usize, AudioError> {
        let channels = usize::from(self.cookie.channels);
        if planes.len() < channels {
            return Err(too_few_planes());
        }
        let places = PLACES[channels - 1];
        let total = packet.len() * 8;
        let mut reader = BitReader::new(packet);
        let mut filled = 0usize;
        let mut frames: Option<usize> = None;
        loop {
            if reader.position() + 3 > total {
                return Err(AudioError::malformed(
                    "an ALAC packet ends before its end marker",
                ));
            }
            let identifier = reader.read(3);
            match identifier {
                SINGLE | LFE | PAIR => {
                    let width = if identifier == PAIR { 2 } else { 1 };
                    if filled + width > channels {
                        return Err(AudioError::malformed(
                            "an ALAC packet has more channels than its setup",
                        ));
                    }
                    let count = self.read_element(&mut reader, width, total)?;
                    if frames.is_some_and(|frames| frames != count) {
                        return Err(AudioError::malformed(
                            "the channels of an ALAC packet differ in length",
                        ));
                    }
                    frames = Some(count);
                    for (channel, samples) in self.samples.iter().take(width).enumerate() {
                        let place = places[filled + channel];
                        let plane = &mut planes[place];
                        plane.clear();
                        plane.extend_from_slice(&samples[..count]);
                    }
                    filled += width;
                }
                DATA => {
                    // Bytes for something else.
                    reader.skip(4);
                    let aligned = reader.read_bool();
                    let mut count = reader.read(8) as usize;
                    if count == 255 {
                        count += reader.read(8) as usize;
                    }
                    if aligned {
                        align(&mut reader);
                    }
                    reader.skip(8 * count);
                }
                FILL => {
                    let mut count = reader.read(4) as usize;
                    if count == 15 {
                        count += reader.read(8) as usize;
                        count -= 1;
                    }
                    reader.skip(8 * count);
                }
                END => break,
                COUPLING | PROGRAM => {
                    return Err(AudioError::malformed(
                        "an ALAC packet holds an element ALAC does not have",
                    ));
                }
                _ => unreachable_identifier()?,
            }
            if reader.position() > total {
                return Err(AudioError::malformed(
                    "an ALAC packet ends before its elements do",
                ));
            }
        }
        let frames = frames.unwrap_or(0);
        if filled != channels || frames == 0 {
            return Err(AudioError::malformed(
                "an ALAC packet does not hold every channel of its stream",
            ));
        }
        Ok(frames)
    }

    /// Reads one element of `width` channels (its identifier read) into
    /// `self.samples`. The frames it holds.
    fn read_element(
        &mut self,
        reader: &mut BitReader<'_>,
        width: usize,
        total: usize,
    ) -> Result<usize, AudioError> {
        let cookie = self.cookie;
        // The element's tag and twelve unused bits.
        reader.skip(4 + 12);
        let has_size = reader.read_bool();
        let shift = reader.read(2) * 8;
        let uncompressed = reader.read_bool();
        let mut frames = cookie.frame_length as usize;
        if has_size {
            let stated = reader.read(32) as usize;
            if stated == 0 || stated > frames {
                return Err(AudioError::malformed(
                    "an ALAC packet holds more frames than its setup allows",
                ));
            }
            frames = stated;
        }
        let depth = u32::from(cookie.bit_depth);
        if uncompressed {
            let needed = frames * width * depth as usize;
            if reader.position() + needed > total {
                return Err(cut_short());
            }
            for frame in 0..frames {
                for samples in self.samples.iter_mut().take(width) {
                    samples[frame] = read_signed(reader, depth);
                }
            }
            return Ok(frames);
        }
        if cookie.rice_limit == 0 {
            return Err(AudioError::malformed(
                "an ALAC stream is compressed with a Rice limit of zero",
            ));
        }
        // Bits a residual can need: the depth less what is kept apart,
        // and one more for a pair's difference.
        let Some(bits) = (depth + width as u32 - 1).checked_sub(shift) else {
            return Err(AudioError::malformed(
                "an ALAC element keeps more bits apart than its samples have",
            ));
        };
        if bits == 0 || bits > 32 {
            return Err(AudioError::malformed(
                "an ALAC element's samples are of a width that does not exist",
            ));
        }
        let mix_shift = reader.read(8);
        let mix_weight = reader.read(8) as i32;
        if width == 2 && mix_weight != 0 && mix_shift > 31 {
            return Err(AudioError::malformed(
                "an ALAC pair's mixing shift is wider than a sample",
            ));
        }
        let mut predictors = [Predictor {
            kind: 0,
            quantization: 0,
            history_mult: 0,
            order: 0,
            coefficients: [0; 32],
        }; 2];
        for predictor in predictors.iter_mut().take(width) {
            predictor.kind = reader.read(4);
            predictor.quantization = reader.read(4);
            predictor.history_mult = reader.read(3);
            predictor.order = reader.read(5) as usize;
            if predictor.quantization == 0 || predictor.order as u32 >= cookie.frame_length {
                return Err(AudioError::malformed(
                    "an ALAC element's predictor does not fit its frames",
                ));
            }
            for slot in predictor.coefficients[..predictor.order].iter_mut().rev() {
                *slot = reader.read(16) as u16 as i16;
            }
        }
        if shift > 0 {
            let needed = frames * width * shift as usize;
            if reader.position() + needed > total {
                return Err(cut_short());
            }
            for frame in 0..frames {
                for low in self.low_bits.iter_mut().take(width) {
                    low[frame] = reader.read(shift);
                }
            }
        }
        for channel in 0..width {
            let predictor = predictors[channel];
            let history_mult = predictor.history_mult * u32::from(cookie.history_mult) / 4;
            let residuals = &mut self.residuals[channel][..frames];
            decode_rice(reader, residuals, bits, history_mult, &cookie, total)?;
            if predictor.kind == 15 {
                // A first-order pass before the stated one: in the
                // format, though Apple's encoder never writes it.
                let mut previous = residuals[0];
                for residual in residuals.iter_mut().skip(1) {
                    previous = sign_extend(previous.wrapping_add(*residual), bits);
                    *residual = previous;
                }
            }
            let samples = &mut self.samples[channel][..frames];
            predict(residuals, samples, bits, &predictor);
        }
        if width == 2 {
            let (left, right) = self.samples.split_at_mut(1);
            let left = &mut left[0][..frames];
            let right = &mut right[0][..frames];
            if mix_weight != 0 {
                for (first, second) in left.iter_mut().zip(right.iter_mut()) {
                    let mid = *first;
                    let side = *second;
                    let difference = mid.wrapping_sub(side.wrapping_mul(mix_weight) >> mix_shift);
                    *first = side.wrapping_add(difference);
                    *second = difference;
                }
            }
        }
        if shift > 0 {
            for (samples, low) in self.samples.iter_mut().zip(&self.low_bits).take(width) {
                for (sample, bits) in samples[..frames].iter_mut().zip(&low[..frames]) {
                    *sample = ((*sample as u32) << shift | bits) as i32;
                }
            }
        }
        Ok(frames)
    }
}

#[cold]
fn too_few_planes() -> AudioError {
    AudioError::malformed("fewer planes were given than the ALAC stream has channels")
}

#[cold]
fn cut_short() -> AudioError {
    AudioError::malformed("an ALAC packet ends before its samples do")
}

/// The three-bit identifier has no value past `END`.
#[cold]
fn unreachable_identifier() -> Result<(), AudioError> {
    Err(AudioError::malformed("an ALAC element is of no known kind"))
}

fn align(reader: &mut BitReader<'_>) {
    let past = reader.position() % 8;
    if past != 0 {
        reader.skip(8 - past);
    }
}

/// `value`'s low `bits` bits as a signed number.
#[inline]
fn sign_extend(value: i32, bits: u32) -> i32 {
    let unused = 32 - bits;
    (value << unused) >> unused
}

#[inline]
fn read_signed(reader: &mut BitReader<'_>, bits: u32) -> i32 {
    sign_extend(reader.read(bits) as i32, bits)
}

/// The base-two logarithm, rounded down; zero for zero.
#[inline]
fn log2(value: u32) -> u32 {
    31 - (value | 1).leading_zeros()
}

/// One value of the adaptive Rice code: a unary prefix of up to eight
/// ones, then `k` bits in the code's own way; nine ones escape to
/// `escape_bits` plain bits.
#[inline]
fn read_scalar(reader: &mut BitReader<'_>, k: u32, escape_bits: u32) -> u32 {
    let window = reader.window();
    let ones = (!window).leading_zeros().min(9);
    if ones > 8 {
        reader.skip(9);
        return reader.read(escape_bits);
    }
    reader.skip(ones as usize + 1);
    if k == 1 {
        return ones;
    }
    let value = (ones << k).wrapping_sub(ones);
    let extra = (reader.window() >> (64 - k)) as u32;
    if extra > 1 {
        reader.skip(k as usize);
        value.wrapping_add(extra - 1)
    } else {
        reader.skip(k as usize - 1);
        value
    }
}

/// Decodes `residuals.len()` residuals (4.2 of Apple's description:
/// "adaptive Golomb").
fn decode_rice(
    reader: &mut BitReader<'_>,
    residuals: &mut [i32],
    bits: u32,
    history_mult: u32,
    cookie: &Cookie,
    total: usize,
) -> Result<(), AudioError> {
    let limit = u32::from(cookie.rice_limit);
    let mut history = u32::from(cookie.initial_history);
    let mut sign_modifier = 0u32;
    let count = residuals.len();
    let mut index = 0usize;
    while index < count {
        if reader.position() >= total {
            return Err(cut_short());
        }
        let k = log2((history >> 9) + 3).min(limit);
        let value = read_scalar(reader, k, bits).wrapping_add(sign_modifier);
        sign_modifier = 0;
        residuals[index] = ((value >> 1) as i32) ^ (-((value & 1) as i32));
        if value > 0xFFFF {
            history = 0xFFFF;
        } else {
            history = history
                .wrapping_add(value.wrapping_mul(history_mult))
                .wrapping_sub(history.wrapping_mul(history_mult) >> 9);
        }
        // A run of zeros, when the history is low.
        if history < 128 && index + 1 < count {
            let k = (7 - log2(history) + ((history + 16) >> 6)).min(limit);
            let mut run = read_scalar(reader, k, 16) as usize;
            if run > 0 {
                run = run.min(count - index - 1);
                residuals[index + 1..index + 1 + run].fill(0);
                index += run;
            }
            if run <= 0xFFFF {
                sign_modifier = 1;
            }
            history = 0;
        }
        index += 1;
    }
    Ok(())
}

/// Runs the adaptive predictor over `residuals` into `samples`.
fn predict(residuals: &[i32], samples: &mut [i32], bits: u32, predictor: &Predictor) {
    let count = residuals.len();
    if count == 0 {
        return;
    }
    samples[0] = residuals[0];
    let order = predictor.order;
    if order == 0 {
        samples[1..].copy_from_slice(&residuals[1..]);
        return;
    }
    if order == 31 {
        for index in 1..count {
            samples[index] = sign_extend(samples[index - 1].wrapping_add(residuals[index]), bits);
        }
        return;
    }
    let warm = (order + 1).min(count);
    for index in 1..warm {
        samples[index] = sign_extend(samples[index - 1].wrapping_add(residuals[index]), bits);
    }
    let quantization = predictor.quantization;
    let rounding = 1i64 << (quantization - 1);
    let mut coefficients = predictor.coefficients;
    let coefficients = &mut coefficients[..order];
    for index in warm..count {
        let base = samples[index - order - 1];
        let (past, rest) = samples[index - order..].split_at_mut(order);
        let mut sum = 0i32;
        for (sample, coefficient) in past.iter().zip(coefficients.iter()) {
            sum = sum.wrapping_add(
                sample
                    .wrapping_sub(base)
                    .wrapping_mul(i32::from(*coefficient)),
            );
        }
        let prediction = ((i64::from(sum) + rounding) >> quantization) as i32;
        let mut error = residuals[index];
        let value = prediction.wrapping_add(base).wrapping_add(error);
        rest[0] = sign_extend(value, bits);
        // The coefficients follow the sign of the error.
        let error_sign = error.signum();
        if error_sign != 0 {
            for (place, (sample, coefficient)) in
                past.iter().zip(coefficients.iter_mut()).enumerate()
            {
                if error.wrapping_mul(error_sign) <= 0 {
                    break;
                }
                let difference = base.wrapping_sub(*sample);
                let sign = difference.signum() * error_sign;
                *coefficient = coefficient.wrapping_sub(sign as i16);
                let scaled = difference.wrapping_mul(sign);
                error = error.wrapping_sub((scaled >> quantization).wrapping_mul(place as i32 + 1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(channels: u8, depth: u8) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&4096u32.to_be_bytes());
        bytes.extend_from_slice(&[0, depth, 40, 10, 14, channels]);
        bytes.extend_from_slice(&255u16.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&44100u32.to_be_bytes());
        bytes
    }

    #[test]
    fn a_cookie_reads_bare_and_boxed() {
        let bare = cookie(2, 16);
        let parsed = Cookie::parse(&bare).unwrap();
        assert_eq!(parsed.channels, 2);
        assert_eq!(parsed.sample_rate, 44100);
        let mut boxed = 36u32.to_be_bytes().to_vec();
        boxed.extend_from_slice(b"alac");
        boxed.extend_from_slice(&[0; 4]);
        boxed.extend_from_slice(&bare);
        assert_eq!(Cookie::parse(&boxed).unwrap(), parsed);
        assert!(Cookie::parse(&bare[..20]).is_err());
        assert!(Cookie::parse(&cookie(9, 16)).is_err());
        assert!(Cookie::parse(&cookie(2, 8)).is_err());
    }

    #[test]
    fn an_uncompressed_packet_decodes() {
        use crate::io::mp3::bits::BitWriter;
        let mut decoder = Decoder::new(&cookie(1, 16)).unwrap();
        let mut writer = BitWriter::new();
        writer.write(SINGLE, 3);
        writer.write(0, 4 + 12);
        // Has a size, no shift, uncompressed.
        writer.write(1, 1);
        writer.write(0, 2);
        writer.write(1, 1);
        writer.write(3, 32);
        for sample in [1i16, -2, 300] {
            writer.write(u32::from(sample as u16), 16);
        }
        writer.write(END, 3);
        let packet = writer.finish();
        let mut planes = vec![Vec::new()];
        assert_eq!(decoder.decode_int(&packet, &mut planes).unwrap(), 3);
        assert_eq!(planes[0], [1, -2, 300]);
        // Cut short: an error, not a panic.
        for end in 0..packet.len() {
            let _ = decoder.decode_int(&packet[..end], &mut planes);
        }
    }

    #[test]
    fn noise_never_panics() {
        let mut decoder = Decoder::new(&cookie(2, 24)).unwrap();
        let mut planes = vec![Vec::new(); 2];
        let mut state = 0x9E37_79B9u32;
        for length in 0..400 {
            let packet: Vec<u8> = (0..length)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                })
                .collect();
            let _ = decoder.decode_int(&packet, &mut planes);
        }
    }
}
