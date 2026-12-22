//! The shape of each CELT band (RFC 6716, sections 4.3.4 and 4.3.5):
//! a unit vector coded as pulses on a pyramid, split in two with an
//! angle between the halves when it has more bits than one codebook
//! takes, folded from lower bands or filled with noise when it has
//! none. The two channels of a stereo band are a mid and a side with an
//! angle between them.

use super::rate::{BIT_RESOLUTION, bits_to_pulses, cache_row, pulses_of, pulses_to_bits};
use super::{BAND_EDGES, BANDS};
use crate::io::opus::range::{RangeDecoder, bit_length};
use crate::io::opus::tables::CELT_LOG_N;

/// The most samples one band holds: its 22 at the longest frame.
pub const MAX_BAND: usize = 176;
/// The samples of a channel's bands at the longest frame.
pub const MAX_SPECTRUM: usize = 800;

const SPREAD_NONE: i32 = 0;
pub const SPREAD_NORMAL: i32 = 2;
const SPREAD_AGGRESSIVE: i32 = 3;

/// The generator behind noise filling and anti-collapse: both ends run
/// it from the same seed.
pub fn next_random(seed: u32) -> u32 {
    seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

fn frac_mul16(left: i32, right: i32) -> i32 {
    (16384 + left * right) >> 15
}

/// A cosine both ends compute to the same bits: the allocation between
/// two halves depends on it.
fn bitexact_cos(angle: i32) -> i32 {
    let squared = (4096 + angle * angle) >> 13;
    let inner = 8277 + frac_mul16(-626, squared);
    let middle = -7651 + frac_mul16(squared, inner);
    1 + (32767 - squared) + frac_mul16(squared, middle)
}

fn bitexact_log2tan(sine: i32, cosine: i32) -> i32 {
    let cosine_bits = bit_length(cosine as u32);
    let sine_bits = bit_length(sine as u32);
    let cosine = cosine << (15 - cosine_bits);
    let sine = sine << (15 - sine_bits);
    let sine_part = frac_mul16(sine, frac_mul16(sine, -2597) + 7932);
    let cosine_part = frac_mul16(cosine, frac_mul16(cosine, -2597) + 7932);
    (sine_bits - cosine_bits) * (1 << 11) + sine_part - cosine_part
}

fn integer_sqrt(value: u32) -> u32 {
    let mut root = f64::from(value).sqrt() as u32;
    while u64::from(root) * u64::from(root) > u64::from(value) {
        root -= 1;
    }
    while u64::from(root + 1) * u64::from(root + 1) <= u64::from(value) {
        root += 1;
    }
    root
}

/// One level of the Haar transform across `stride` interleaved blocks.
fn haar1(samples: &mut [f32], length: usize, stride: usize) {
    let half = length >> 1;
    for block in 0..stride {
        for pair in 0..half {
            let first_at = stride * 2 * pair + block;
            let second_at = stride * (2 * pair + 1) + block;
            if second_at >= samples.len() {
                return;
            }
            let first = std::f32::consts::FRAC_1_SQRT_2 * samples[first_at];
            let second = std::f32::consts::FRAC_1_SQRT_2 * samples[second_at];
            samples[first_at] = first + second;
            samples[second_at] = first - second;
        }
    }
}

/// The order the Hadamard transform leaves its blocks in, for 2, 4, 8
/// and 16 blocks.
const HADAMARD_ORDER: [usize; 30] = [
    1, 0, 3, 0, 2, 1, 7, 0, 4, 3, 6, 1, 5, 2, 15, 0, 8, 7, 12, 3, 11, 4, 14, 1, 9, 6, 13, 2, 10, 5,
];

fn hadamard_order(stride: usize) -> &'static [usize] {
    HADAMARD_ORDER
        .get(stride.saturating_sub(2)..)
        .unwrap_or(&HADAMARD_ORDER)
}

/// Samples interleaved by block become blocks one after another.
fn deinterleave_hadamard(samples: &mut [f32], per_block: usize, stride: usize, hadamard: bool) {
    let total = per_block * stride;
    if total > MAX_BAND || total > samples.len() {
        return;
    }
    let mut ordered = [0f32; MAX_BAND];
    let order = hadamard_order(stride);
    for block in 0..stride {
        let target = if hadamard { order[block] } else { block };
        for index in 0..per_block {
            ordered[target * per_block + index] = samples[index * stride + block];
        }
    }
    samples[..total].copy_from_slice(&ordered[..total]);
}

fn interleave_hadamard(samples: &mut [f32], per_block: usize, stride: usize, hadamard: bool) {
    let total = per_block * stride;
    if total > MAX_BAND || total > samples.len() {
        return;
    }
    let mut woven = [0f32; MAX_BAND];
    let order = hadamard_order(stride);
    for block in 0..stride {
        let source = if hadamard { order[block] } else { block };
        for index in 0..per_block {
            woven[index * stride + block] = samples[source * per_block + index];
        }
    }
    samples[..total].copy_from_slice(&woven[..total]);
}

/// The steps the angle between two halves is coded in.
fn angle_steps(samples: i32, bits: i32, offset: i32, pulse_cap: i32, stereo: bool) -> i32 {
    const EXP2_TABLE: [i32; 8] = [16384, 17866, 19483, 21247, 23170, 25267, 27554, 30048];
    let mut freedom = 2 * samples - 1;
    if stereo && samples == 2 {
        freedom -= 1;
    }
    let by_bits = (bits + freedom * offset) / freedom;
    let by_cap = bits - pulse_cap - (4 << BIT_RESOLUTION);
    let resolution = by_cap.min(by_bits).min(8 << BIT_RESOLUTION);
    if resolution < (1 << BIT_RESOLUTION >> 1) {
        return 1;
    }
    let steps = EXP2_TABLE[(resolution & 7) as usize] >> (14 - (resolution >> BIT_RESOLUTION));
    ((steps + 1) >> 1) << 1
}

/// Scales `samples` to the length `gain`.
pub fn renormalise(samples: &mut [f32], gain: f32) {
    let mut energy = 1e-15f32;
    for sample in samples.iter() {
        energy += sample * sample;
    }
    let scale = gain / energy.sqrt();
    for sample in samples.iter_mut() {
        *sample *= scale;
    }
}

fn rotate_once(samples: &mut [f32], stride: usize, cosine: f32, sine: f32) {
    let length = samples.len();
    if length <= stride {
        return;
    }
    for index in 0..length - stride {
        let first = samples[index];
        let second = samples[index + stride];
        samples[index + stride] = cosine * second + sine * first;
        samples[index] = cosine * first - sine * second;
    }
    if length < 2 * stride + 1 {
        return;
    }
    for index in (0..length - 2 * stride).rev() {
        let first = samples[index];
        let second = samples[index + stride];
        samples[index + stride] = cosine * second + sine * first;
        samples[index] = cosine * first - sine * second;
    }
}

/// Undoes the rotation an encoder spread its pulses with.
fn unspread(samples: &mut [f32], blocks: usize, pulses: i32, spread: i32) {
    const SPREAD_FACTOR: [i32; 3] = [15, 10, 5];
    let length = samples.len();
    if 2 * pulses >= length as i32 || spread == SPREAD_NONE {
        return;
    }
    let factor = SPREAD_FACTOR[(spread - 1).clamp(0, 2) as usize];
    let gain = length as f32 / (length as i32 + factor * pulses) as f32;
    let theta = 0.5 * gain * gain;
    let cosine = (0.5 * std::f32::consts::PI * theta).cos();
    let sine = (0.5 * std::f32::consts::PI * (1.0 - theta)).cos();
    let blocks = blocks.max(1);
    let mut second_stride = 0;
    if length >= 8 * blocks {
        second_stride = 1;
        while (second_stride * second_stride + second_stride) * blocks + (blocks >> 2) < length {
            second_stride += 1;
        }
    }
    let per_block = length / blocks;
    for block in samples.chunks_exact_mut(per_block.max(1)) {
        if second_stride != 0 {
            rotate_once(block, second_stride, sine, cosine);
        }
        rotate_once(block, 1, cosine, sine);
    }
}

/// Pulse counts the table of pyramid sizes goes to: a band's most, and
/// the one past it a vector's count is read against.
const PYRAMID_PULSES: usize = MAX_BAND + 2;

/// U(n, k) for every n up to `MAX_BAND` and k below `PYRAMID_PULSES`, a
/// row a pulse count, so that a vector, read a dimension at a time with
/// few pulses, reads along a row: the vectors of n integers whose
/// magnitudes sum to k and whose first is not zero, counted. A count past
/// 32 bits is held as `u32::MAX`, more than any index read against it (a
/// band is split before its codebook passes 32 bits).
fn pyramid() -> &'static [u32] {
    const ROW: usize = MAX_BAND + 1;
    static TABLE: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = vec![0u32; ROW * PYRAMID_PULSES];
        // U(0, 0) = 1, U(0, k) = 0 and U(n, 0) = 0 otherwise.
        table[0] = 1;
        for pulses in 1..PYRAMID_PULSES {
            for dimension in 1..ROW {
                let at = pulses * ROW + dimension;
                table[at] = table[at - 1]
                    .saturating_add(table[at - ROW])
                    .saturating_add(table[at - ROW - 1]);
            }
        }
        table
    })
}

/// Reads the vector of `pulses` unit pulses over `count` samples that
/// one codebook index stands for (RFC 6716, section 4.3.4.2), as
/// libopus's `cwrsi` does: a dimension at a time, looking the pyramid's
/// sizes up rather than building them.
fn decode_pulses(pulses_out: &mut [i32], pulses: usize, range: &mut RangeDecoder<'_>) {
    let table = pyramid();
    let size = |dimension: usize, pulses: usize| -> u32 {
        table
            .get(pulses * (MAX_BAND + 1) + dimension)
            .copied()
            .unwrap_or(u32::MAX)
    };
    let count = pulses_out.len();
    if count == 0 {
        return;
    }
    let mut left = pulses.min(MAX_BAND);
    let total = size(count, left).wrapping_add(size(count, left + 1));
    let mut index = range.uint(total);
    if count == 1 {
        let magnitude = left as i32;
        pulses_out[0] = if index != 0 { -magnitude } else { magnitude };
        return;
    }
    let (body, tail) = pulses_out.split_at_mut(count - 2);
    for (place, slot) in body.iter_mut().enumerate() {
        let dimension = count - place;
        let before = left;
        // Are this dimension's pulses negative?
        let positive_end = size(dimension, left + 1);
        let negative = index >= positive_end;
        if negative {
            index -= positive_end;
        }
        // How many pulses this dimension took: as many as the
        // dimensions after it have fewer than the index says.
        let mut below = size(dimension, left);
        while below > index && left > 0 {
            left -= 1;
            below = size(dimension, left);
        }
        index = index.wrapping_sub(below);
        let magnitude = (before - left) as i32;
        *slot = if negative { -magnitude } else { magnitude };
    }
    // Two dimensions: U(2, k) = 2k - 1.
    let before = left;
    let positive_end = 2 * left as u32 + 1;
    let negative = index >= positive_end;
    if negative {
        index -= positive_end;
    }
    left = ((index + 1) >> 1) as usize;
    if left > 0 {
        index -= 2 * left as u32 - 1;
    }
    let magnitude = (before - left) as i32;
    tail[0] = if negative { -magnitude } else { magnitude };
    // One: the rest, its sign the index.
    let magnitude = left as i32;
    tail[1] = if index != 0 { -magnitude } else { magnitude };
}

/// Which of the band's blocks got a pulse, one bit each.
fn collapse_mask(pulses: &[i32], blocks: usize) -> u32 {
    if blocks <= 1 {
        return 1;
    }
    let per_block = (pulses.len() / blocks).max(1);
    let mut mask = 0;
    for (block, part) in pulses.chunks(per_block).enumerate().take(blocks) {
        if part.iter().any(|pulse| *pulse != 0) {
            mask |= 1 << block;
        }
    }
    mask
}

fn unquantize(
    samples: &mut [f32],
    pulses: i32,
    spread: i32,
    blocks: usize,
    range: &mut RangeDecoder<'_>,
    gain: f32,
) -> u32 {
    let count = samples.len();
    let mut vector = [0i32; MAX_BAND];
    let Some(vector) = vector.get_mut(..count) else {
        return 0;
    };
    let pulses = pulses.clamp(1, MAX_BAND as i32);
    decode_pulses(vector, pulses as usize, range);
    let mut energy = 0f32;
    for pulse in vector.iter() {
        energy += (*pulse * *pulse) as f32;
    }
    let scale = gain / energy.max(1.0).sqrt();
    for (sample, pulse) in samples.iter_mut().zip(vector.iter()) {
        *sample = scale * *pulse as f32;
    }
    unspread(samples, blocks, pulses, spread);
    collapse_mask(vector, blocks)
}

/// A left and right from a mid of length `mid` and a unit side.
fn stereo_merge(left: &mut [f32], right: &mut [f32], mid: f32) {
    let mut cross = 0f32;
    let mut side_energy = 0f32;
    for (first, second) in left.iter().zip(right.iter()) {
        cross += first * second;
        side_energy += second * second;
    }
    cross *= mid;
    let left_energy = mid * mid + side_energy - 2.0 * cross;
    let right_energy = mid * mid + side_energy + 2.0 * cross;
    if right_energy < 6e-4 || left_energy < 6e-4 {
        right.copy_from_slice(left);
        return;
    }
    let left_gain = 1.0 / left_energy.sqrt();
    let right_gain = 1.0 / right_energy.sqrt();
    for (first, second) in left.iter_mut().zip(right.iter_mut()) {
        let scaled_mid = mid * *first;
        let side = *second;
        *first = left_gain * (scaled_mid - side);
        *second = right_gain * (scaled_mid + side);
    }
}

/// What every band of a frame shares while its shapes are read.
struct Shapes<'r, 'd> {
    range: &'r mut RangeDecoder<'d>,
    remaining_bits: i32,
    seed: u32,
    spread: i32,
    intensity: i32,
    band: usize,
    /// A mono decoder of a stereo stream keeps the side's sign: the
    /// downmix would cancel otherwise (RFC 8251, section 10).
    disable_inversion: bool,
}

/// One band, or a part of one, to read.
struct Part<'a> {
    bits: i32,
    blocks: i32,
    /// The lower band folded in when no pulse is coded: a copy, changed
    /// in place.
    lowband: Option<&'a mut [f32]>,
    size_shift: i32,
    /// Where the band is kept for higher bands to fold from.
    lowband_out: Option<&'a mut [f32]>,
    level: u32,
    gain: f32,
    fill: u32,
    time_change: i32,
}

struct Split {
    collapse: u32,
    mid: f32,
    inverted: bool,
}

impl Shapes<'_, '_> {
    /// Reads `x` (and `y`, the other channel of a stereo band): the
    /// bits of its blocks that hold energy.
    fn band(&mut self, x: &mut [f32], y: Option<&mut [f32]>, part: Part<'_>) -> u32 {
        let Part {
            bits,
            mut blocks,
            mut lowband,
            mut size_shift,
            lowband_out,
            level,
            gain,
            mut fill,
            mut time_change,
        } = part;
        let whole = x.len();
        let mut samples = whole;
        let stereo = y.is_some();
        // One sample: its sign is all there is.
        if samples == 1 {
            let sign_of = |shapes: &mut Shapes<'_, '_>| {
                let mut negative = false;
                if shapes.remaining_bits >= 1 << BIT_RESOLUTION {
                    negative = shapes.range.bits(1) != 0;
                    shapes.remaining_bits -= 1 << BIT_RESOLUTION;
                }
                if negative { -1.0 } else { 1.0 }
            };
            x[0] = sign_of(self);
            if let Some(y) = y {
                y[0] = sign_of(self);
            }
            if let Some(out) = lowband_out {
                out[0] = x[0];
            }
            return 1;
        }
        let long_blocks = blocks == 1;
        let mut per_block = samples as i32 / blocks.max(1);
        let mut recombine = 0;
        let mut time_divide = 0;
        if !stereo && level == 0 {
            if time_change > 0 {
                recombine = time_change;
            }
            // Blocks joined for more frequency resolution.
            for step in 0..recombine {
                if let Some(lowband) = lowband.as_deref_mut() {
                    haar1(lowband, samples >> step, 1 << step);
                }
                const BIT_INTERLEAVE: [u32; 16] = [0, 1, 1, 1, 2, 3, 3, 3, 2, 3, 3, 3, 2, 3, 3, 3];
                let low = BIT_INTERLEAVE[(fill & 0xF) as usize];
                let high = BIT_INTERLEAVE[((fill >> 4) & 0xF) as usize];
                fill = low | (high << 2);
            }
            blocks >>= recombine;
            per_block <<= recombine;
            // Blocks divided for more time resolution.
            while per_block & 1 == 0 && time_change < 0 {
                if let Some(lowband) = lowband.as_deref_mut() {
                    haar1(lowband, per_block as usize, blocks as usize);
                }
                fill |= fill << blocks;
                blocks <<= 1;
                per_block >>= 1;
                time_divide += 1;
                time_change += 1;
            }
            // In time order, not frequency order.
            if blocks > 1
                && let Some(lowband) = lowband.as_deref_mut()
            {
                let each = (per_block >> recombine) as usize;
                let stride = (blocks << recombine) as usize;
                deinterleave_hadamard(lowband, each, stride, long_blocks);
            }
        }
        let first_blocks = blocks;
        let first_per_block = per_block;
        // More bits than one codebook takes: the band is cut in two.
        let cache = cache_row(self.band, size_shift);
        let most = usize::from(cache[0]);
        let most_bits = i32::from(cache.get(most).copied().unwrap_or(0));
        let mut halved = false;
        if !stereo && size_shift != -1 && bits > most_bits + 12 && samples > 2 {
            samples >>= 1;
            halved = true;
            size_shift -= 1;
            if blocks == 1 {
                fill = (fill & 1) | (fill << 1);
            }
            blocks = (blocks + 1) >> 1;
        }
        let mut collapse;
        match y {
            Some(y) => {
                let halves = Halves {
                    samples,
                    bits,
                    blocks,
                    first_blocks,
                    size_shift,
                    level,
                    gain,
                    fill,
                    time_change,
                    stereo: true,
                };
                let split = self.split(x, y, halves, lowband, lowband_out);
                if samples != 2 {
                    stereo_merge(x, y, split.mid);
                }
                if split.inverted {
                    for sample in y.iter_mut() {
                        *sample = -*sample;
                    }
                }
                return split.collapse;
            }
            None if halved => {
                let (first, second) = x.split_at_mut(samples);
                let halves = Halves {
                    samples,
                    bits,
                    blocks,
                    first_blocks,
                    size_shift,
                    level,
                    gain,
                    fill,
                    time_change,
                    stereo: false,
                };
                let split = self.split(first, second, halves, lowband, None);
                collapse = split.collapse;
            }
            None => {
                // One codebook for the whole of it.
                let mut pseudo = bits_to_pulses(self.band, size_shift, bits);
                let mut cost = pulses_to_bits(self.band, size_shift, pseudo);
                self.remaining_bits -= cost;
                while self.remaining_bits < 0 && pseudo > 0 {
                    self.remaining_bits += cost;
                    pseudo -= 1;
                    cost = pulses_to_bits(self.band, size_shift, pseudo);
                    self.remaining_bits -= cost;
                }
                if pseudo != 0 {
                    let pulses = pulses_of(pseudo);
                    collapse =
                        unquantize(x, pulses, self.spread, blocks as usize, self.range, gain);
                } else {
                    // No pulse: folded from below, or noise.
                    let mask = (1u32 << blocks.clamp(0, 31)) - 1;
                    fill &= mask;
                    collapse = 0;
                    if fill == 0 {
                        x.fill(0.0);
                    } else {
                        match lowband.as_deref() {
                            None => {
                                for sample in x.iter_mut() {
                                    self.seed = next_random(self.seed);
                                    *sample = ((self.seed as i32) >> 20) as f32;
                                }
                                collapse = mask;
                            }
                            Some(lowband) => {
                                for (index, sample) in x.iter_mut().enumerate() {
                                    self.seed = next_random(self.seed);
                                    // About 48 dB below the folded band.
                                    let dither = if self.seed & 0x8000 != 0 {
                                        1.0 / 256.0
                                    } else {
                                        -1.0 / 256.0
                                    };
                                    let folded = lowband.get(index).copied().unwrap_or(0.0);
                                    *sample = folded + dither;
                                }
                                collapse = fill;
                            }
                        }
                        renormalise(x, gain);
                    }
                }
            }
        }
        if level == 0 {
            // Back to frequency order.
            if first_blocks > 1 {
                let each = (first_per_block >> recombine) as usize;
                let stride = (first_blocks << recombine) as usize;
                interleave_hadamard(x, each, stride, long_blocks);
            }
            let mut per_block = first_per_block;
            let mut blocks = first_blocks;
            for _ in 0..time_divide {
                blocks >>= 1;
                per_block <<= 1;
                collapse |= collapse >> blocks;
                haar1(x, per_block as usize, blocks as usize);
            }
            for step in 0..recombine {
                const BIT_DEINTERLEAVE: [u32; 16] = [
                    0x00, 0x03, 0x0C, 0x0F, 0x30, 0x33, 0x3C, 0x3F, 0xC0, 0xC3, 0xCC, 0xCF, 0xF0,
                    0xF3, 0xFC, 0xFF,
                ];
                collapse = BIT_DEINTERLEAVE[(collapse & 0xF) as usize];
                haar1(x, whole >> step, 1 << step);
            }
            blocks <<= recombine;
            // Kept, scaled, for higher bands to fold from.
            if let Some(out) = lowband_out {
                let scale = (whole as f32).sqrt();
                for (kept, sample) in out.iter_mut().zip(x.iter()) {
                    *kept = scale * sample;
                }
            }
            collapse &= (1u32 << blocks.clamp(0, 31)) - 1;
        }
        collapse
    }

    /// Reads the angle between two halves (of a band cut in two, or the
    /// mid and side of a stereo band), then each half with its share.
    fn split(
        &mut self,
        x: &mut [f32],
        y: &mut [f32],
        halves: Halves,
        lowband: Option<&mut [f32]>,
        lowband_out: Option<&mut [f32]>,
    ) -> Split {
        let Halves {
            samples,
            mut bits,
            blocks,
            first_blocks,
            size_shift,
            level,
            gain,
            mut fill,
            time_change,
            stereo,
        } = halves;
        let count = samples as i32;
        let pulse_cap = i32::from(CELT_LOG_N[self.band]) + size_shift * (1 << BIT_RESOLUTION);
        let offset = (pulse_cap >> 1) - if stereo && samples == 2 { 16 } else { 4 };
        let mut steps = angle_steps(count, bits, offset, pulse_cap, stereo);
        if stereo && self.band as i32 >= self.intensity {
            steps = 1;
        }
        let told = self.range.tell_frac();
        let mut angle = 0i32;
        let mut inverted = false;
        if steps != 1 {
            let half = steps >> 1;
            if stereo && samples > 2 {
                // A step for stereo: likelier up to the middle.
                let weight = 3;
                let total = (weight * (half + 1) + half) as u32;
                let found = self.range.decode(total) as i32;
                let value = if found < (half + 1) * weight {
                    found / weight
                } else {
                    half + 1 + (found - (half + 1) * weight)
                };
                let (low, high) = if value <= half {
                    (weight * value, weight * (value + 1))
                } else {
                    let base = (half + 1) * weight;
                    (value - 1 - half + base, value - half + base)
                };
                self.range.update(low as u32, high as u32, total);
                angle = value;
            } else if first_blocks > 1 || stereo {
                angle = self.range.uint(steps as u32 + 1) as i32;
            } else {
                // A triangle for a band cut in two.
                let total = ((half + 1) * (half + 1)) as u32;
                let found = self.range.decode(total);
                let (low, size) = if found < ((half * (half + 1)) >> 1) as u32 {
                    angle = ((integer_sqrt(8 * found + 1) - 1) >> 1) as i32;
                    ((angle * (angle + 1)) >> 1, angle + 1)
                } else {
                    let above = integer_sqrt(8 * (total - found - 1) + 1) as i32;
                    angle = (2 * (steps + 1) - above) >> 1;
                    let low = total as i32 - (((steps + 1 - angle) * (steps + 2 - angle)) >> 1);
                    (low, steps + 1 - angle)
                };
                self.range.update(low as u32, (low + size) as u32, total);
            }
            angle = angle * 16384 / steps;
        } else if stereo {
            if bits > 2 << BIT_RESOLUTION && self.remaining_bits > 2 << BIT_RESOLUTION {
                inverted = self.range.bit_logp(2) && !self.disable_inversion;
            }
            angle = 0;
        }
        let spent = self.range.tell_frac() - told;
        bits -= spent;
        let whole_fill = fill;
        let block_mask = (1u32 << blocks.clamp(0, 31)) - 1;
        let mid_scale;
        let side_scale;
        let mut delta;
        if angle == 0 {
            mid_scale = 32767;
            side_scale = 0;
            fill &= block_mask;
            delta = -16384;
        } else if angle == 16384 {
            mid_scale = 0;
            side_scale = 32767;
            fill &= block_mask << blocks.clamp(0, 16);
            delta = 16384;
        } else {
            mid_scale = bitexact_cos(angle);
            side_scale = bitexact_cos(16384 - angle);
            // The share between the halves that costs least error.
            delta = frac_mul16((count - 1) << 7, bitexact_log2tan(side_scale, mid_scale));
        }
        let mid = mid_scale as f32 / 32768.0;
        let side = side_scale as f32 / 32768.0;
        let collapse;
        if samples == 2 && stereo {
            // Two samples: the side is the mid turned, and a sign.
            let mut side_bits = 0;
            if angle != 0 && angle != 16384 {
                side_bits = 1 << BIT_RESOLUTION;
            }
            let mid_bits = bits - side_bits;
            let swapped = angle > 8192;
            self.remaining_bits -= spent + side_bits;
            let mut negative = false;
            if side_bits != 0 {
                negative = self.range.bits(1) != 0;
            }
            let sign = if negative { -1.0 } else { 1.0 };
            let (coded, turned) = if swapped {
                (&mut *y, &mut *x)
            } else {
                (&mut *x, &mut *y)
            };
            let part = Part {
                bits: mid_bits,
                blocks,
                lowband,
                size_shift,
                lowband_out,
                level,
                gain,
                fill: whole_fill,
                time_change,
            };
            collapse = self.band(coded, None, part);
            turned[0] = -sign * coded[1];
            turned[1] = sign * coded[0];
            for index in 0..2 {
                let scaled_mid = mid * x[index];
                let scaled_side = side * y[index];
                x[index] = scaled_mid - scaled_side;
                y[index] = scaled_mid + scaled_side;
            }
        } else {
            // More bits to the quieter blocks than they would get.
            if first_blocks > 1 && !stereo && angle & 0x3fff != 0 {
                if angle > 8192 {
                    delta -= delta >> (4 - size_shift).clamp(0, 31);
                } else {
                    let slope = (count << BIT_RESOLUTION) >> (5 - size_shift).clamp(0, 31);
                    delta = (delta + slope).min(0);
                }
            }
            let mut mid_bits = bits.min((bits - delta) / 2).max(0);
            let mut side_bits = bits - mid_bits;
            self.remaining_bits -= spent;
            let (mid_lowband, side_lowband) = match lowband {
                Some(lowband) if !stereo && lowband.len() >= samples => {
                    let (first, second) = lowband.split_at_mut(samples);
                    (Some(first), Some(second))
                }
                Some(lowband) if stereo => (Some(lowband), None),
                _ => (None, None),
            };
            let next_level = if stereo { 0 } else { level + 1 };
            let mid_gain = if stereo { 1.0 } else { gain * mid };
            let side_shift = if stereo { 0 } else { first_blocks >> 1 };
            let mid_part = |bits: i32, lowband, lowband_out| Part {
                bits,
                blocks,
                lowband,
                size_shift,
                lowband_out,
                level: next_level,
                gain: mid_gain,
                fill,
                time_change,
            };
            let side_part = |bits: i32, lowband| Part {
                bits,
                blocks,
                lowband,
                size_shift,
                lowband_out: None,
                level: next_level,
                gain: gain * side,
                fill: fill >> blocks.clamp(0, 31),
                time_change,
            };
            let before = self.remaining_bits;
            if mid_bits >= side_bits {
                let mut mask = self.band(x, None, mid_part(mid_bits, mid_lowband, lowband_out));
                let unused = mid_bits - (before - self.remaining_bits);
                if unused > 3 << BIT_RESOLUTION && angle != 0 {
                    side_bits += unused - (3 << BIT_RESOLUTION);
                }
                let side_mask = self.band(y, None, side_part(side_bits, side_lowband));
                mask |= side_mask << side_shift;
                collapse = mask;
            } else {
                let side_mask = self.band(y, None, side_part(side_bits, side_lowband));
                let mut mask = side_mask << side_shift;
                let unused = side_bits - (before - self.remaining_bits);
                if unused > 3 << BIT_RESOLUTION && angle != 16384 {
                    mid_bits += unused - (3 << BIT_RESOLUTION);
                }
                mask |= self.band(x, None, mid_part(mid_bits, mid_lowband, lowband_out));
                collapse = mask;
            }
        }
        Split {
            collapse,
            mid,
            inverted,
        }
    }
}

struct Halves {
    samples: usize,
    bits: i32,
    blocks: i32,
    first_blocks: i32,
    size_shift: i32,
    level: u32,
    gain: f32,
    fill: u32,
    time_change: i32,
    stereo: bool,
}

/// What a frame settled before its shapes.
pub struct Frame<'a> {
    pub start: usize,
    pub end: usize,
    /// Bits for each band's shape, in eighths.
    pub pulses: &'a [i32; BANDS],
    /// Whether the frame is made of short blocks.
    pub short_blocks: bool,
    pub spread: i32,
    pub dual_stereo: bool,
    pub intensity: i32,
    /// Each band's change of time resolution.
    pub time_changes: &'a [i32; BANDS],
    pub total_bits: i32,
    pub balance: i32,
    pub size_shift: i32,
    pub coded_bands: usize,
    pub disable_inversion: bool,
}

/// Buffers the bands of a frame are folded from, kept between frames
/// only to spare their allocation.
pub struct Folding {
    first: [f32; MAX_SPECTRUM],
    second: [f32; MAX_SPECTRUM],
    lowband: [f32; MAX_BAND],
}

impl Default for Folding {
    fn default() -> Folding {
        Folding {
            first: [0.0; MAX_SPECTRUM],
            second: [0.0; MAX_SPECTRUM],
            lowband: [0.0; MAX_BAND],
        }
    }
}

/// Reads the shape of every band of a frame into `x` (and `y`, the
/// second channel), and for each band and channel which of its blocks
/// hold energy.
pub fn read_shapes(
    frame: &Frame<'_>,
    x: &mut [f32],
    mut y: Option<&mut [f32]>,
    collapse_masks: &mut [u8; 2 * BANDS],
    folding: &mut Folding,
    range: &mut RangeDecoder<'_>,
    seed: &mut u32,
) {
    let size_shift = frame.size_shift;
    let scale = 1usize << size_shift;
    let blocks: i32 = if frame.short_blocks { scale as i32 } else { 1 };
    let channels = if y.is_some() { 2 } else { 1 };
    let edge = |band: usize| scale * usize::from(BAND_EDGES[band] as u16);
    let mut shapes = Shapes {
        range,
        remaining_bits: 0,
        seed: *seed,
        spread: frame.spread,
        intensity: frame.intensity,
        band: 0,
        disable_inversion: frame.disable_inversion,
    };
    let mut balance = frame.balance;
    let mut dual_stereo = frame.dual_stereo;
    let mut lowband_offset = 0usize;
    let mut update_lowband = true;
    let start = frame.start;
    for band in start..frame.end {
        shapes.band = band;
        let from = edge(band);
        let to = edge(band + 1);
        let samples = to - from;
        let told = shapes.range.tell_frac();
        if band != start {
            balance -= told;
        }
        shapes.remaining_bits = frame.total_bits - told - 1;
        let mut bits = 0;
        if band < frame.coded_bands {
            let ahead = (frame.coded_bands - band).min(3) as i32;
            let share = balance / ahead;
            let wanted = frame.pulses[band] + share;
            bits = wanted.min(shapes.remaining_bits + 1).clamp(0, 16383);
        }
        let reaches = from >= samples + edge(start);
        if (reaches || band == start + 1) && (update_lowband || lowband_offset == 0) {
            lowband_offset = band;
        }
        if band == start + 1 {
            // Enough of the first band again, after itself, for the
            // second to fold from (a hybrid frame's second band is
            // wider than its first).
            let first_width = edge(start + 1) - edge(start);
            let second_width = edge(start + 2) - edge(start + 1);
            if second_width > first_width {
                let offset = edge(start);
                let source = offset + 2 * first_width - second_width;
                let target = offset + first_width;
                let count = second_width - first_width;
                folding.first.copy_within(source..source + count, target);
                folding.second.copy_within(source..source + count, target);
            }
        }
        let time_change = frame.time_changes[band];
        let mut effective_lowband = None;
        let mut x_mask;
        let mut y_mask;
        let folds = frame.spread != SPREAD_AGGRESSIVE || blocks > 1 || time_change < 0;
        if lowband_offset != 0 && folds {
            // Never the same content twice within one band.
            let lowest = edge(start);
            let folded_from = edge(lowband_offset).saturating_sub(samples).max(lowest);
            effective_lowband = Some(folded_from);
            let mut fold_start = lowband_offset;
            loop {
                fold_start -= 1;
                if fold_start == 0 || edge(fold_start) <= folded_from {
                    break;
                }
            }
            let mut fold_end = lowband_offset;
            while fold_end < band && edge(fold_end) < folded_from + samples {
                fold_end += 1;
            }
            x_mask = 0u32;
            y_mask = 0u32;
            let mut fold = fold_start;
            loop {
                x_mask |= u32::from(collapse_masks[fold * channels]);
                y_mask |= u32::from(collapse_masks[fold * channels + channels - 1]);
                fold += 1;
                if fold >= fold_end {
                    break;
                }
            }
        } else {
            // Folded from noise: every block ends up with energy.
            x_mask = (1u32 << blocks) - 1;
            y_mask = x_mask;
        }
        if dual_stereo && band as i32 == frame.intensity {
            // No more two channels apart: one, from here on.
            dual_stereo = false;
            for index in edge(start)..from {
                folding.first[index] = 0.5 * (folding.first[index] + folding.second[index]);
            }
        }
        let Some(x_band) = x.get_mut(from..to) else {
            return;
        };
        let y_band = match y.as_deref_mut() {
            Some(y) => match y.get_mut(from..to) {
                Some(y_band) => Some(y_band),
                None => return,
            },
            None => None,
        };
        let Folding {
            first,
            second,
            lowband,
        } = &mut *folding;
        match (dual_stereo, y_band) {
            (true, Some(y_band)) => {
                let x_lowband = effective_lowband.map(|at| {
                    lowband[..samples].copy_from_slice(&first[at..at + samples]);
                    &mut lowband[..samples]
                });
                x_mask = shapes.band(
                    x_band,
                    None,
                    Part {
                        bits: bits / 2,
                        blocks,
                        lowband: x_lowband,
                        size_shift,
                        lowband_out: Some(&mut first[from..to]),
                        level: 0,
                        gain: 1.0,
                        fill: x_mask,
                        time_change,
                    },
                );
                let y_lowband = effective_lowband.map(|at| {
                    lowband[..samples].copy_from_slice(&second[at..at + samples]);
                    &mut lowband[..samples]
                });
                y_mask = shapes.band(
                    y_band,
                    None,
                    Part {
                        bits: bits / 2,
                        blocks,
                        lowband: y_lowband,
                        size_shift,
                        lowband_out: Some(&mut second[from..to]),
                        level: 0,
                        gain: 1.0,
                        fill: y_mask,
                        time_change,
                    },
                );
            }
            (_, y_band) => {
                let x_lowband = effective_lowband.map(|at| {
                    lowband[..samples].copy_from_slice(&first[at..at + samples]);
                    &mut lowband[..samples]
                });
                x_mask = shapes.band(
                    x_band,
                    y_band,
                    Part {
                        bits,
                        blocks,
                        lowband: x_lowband,
                        size_shift,
                        lowband_out: Some(&mut first[from..to]),
                        level: 0,
                        gain: 1.0,
                        fill: x_mask | y_mask,
                        time_change,
                    },
                );
                y_mask = x_mask;
            }
        }
        collapse_masks[band * channels] = x_mask as u8;
        collapse_masks[band * channels + channels - 1] = y_mask as u8;
        balance += frame.pulses[band] + told;
        // The folding position moves only while a band has a bit a
        // sample.
        update_lowband = bits > (samples as i32) << BIT_RESOLUTION;
    }
    *seed = shapes.seed;
}
