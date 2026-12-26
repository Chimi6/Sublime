//! Which quantizer each macroblock gets: up to four segments, coarser
//! where there is detail for the loss to hide in.

use super::search::Picture;

/// Two to the power of `value`, by its bits: the same on every machine.
pub(super) fn power_of_two(value: f64) -> f64 {
    let whole = value as i32 - i32::from(value < 0.0);
    let mut fraction = value - f64::from(whole);
    let mut out = 1.0f64;
    // 2^(1/2), 2^(1/4), ...
    let roots = [
        std::f64::consts::SQRT_2,
        1.189_207_115_002_721,
        1.090_507_732_665_257_7,
        1.044_273_782_427_413_8,
        1.021_897_148_654_116_6,
        1.010_889_286_051_700_5,
        1.005_429_901_112_802_7,
        1.002_711_275_050_202_6,
    ];
    for root in roots {
        fraction *= 2.0;
        if fraction >= 1.0 {
            fraction -= 1.0;
            out *= root;
        }
    }
    for _ in 0..whole.unsigned_abs().min(60) {
        out = if whole < 0 { out / 2.0 } else { out * 2.0 };
    }
    out
}

/// The logarithm to base two of `value` (one at least), in 1/256.
fn log(value: u32) -> i32 {
    let value = u64::from(value.max(1));
    let whole = value.ilog2();
    let mut mantissa = value << (31 - whole);
    let mut out = whole << 8;
    for bit in (0..8).rev() {
        mantissa = (mantissa * mantissa) >> 31;
        if mantissa >> 32 != 0 {
            mantissa >>= 1;
            out |= 1 << bit;
        }
    }
    out as i32
}

/// How much detail a macroblock has, as a logarithm in 1/256.
fn detail(picture: &Picture, column: usize, row: usize) -> i32 {
    let stride = picture.wide * 16;
    let start = row * 16 * stride + column * 16;
    // The variance of each 8x8 block.
    let mut values = [0u32; 4];
    for (index, value) in values.iter_mut().enumerate() {
        let at = start + (index / 2) * 8 * stride + (index % 2) * 8;
        let (mut sum, mut squares) = (0u32, 0u32);
        for line in picture.y[at..].chunks(stride).take(8) {
            for sample in &line[..8] {
                sum += u32::from(*sample);
                squares += u32::from(*sample) * u32::from(*sample);
            }
        }
        *value = squares - ((u64::from(sum) * u64::from(sum)) >> 6) as u32;
    }
    // Under a deviation of about two, 64 times its square, all is as flat.
    let total: i32 = values.iter().map(|value| log(value + 256)).sum();
    total / 4
}

/// The segments of a picture: how far each one's step is from the
/// picture's, as a factor, and which each macroblock is in.
pub(super) struct Segments {
    pub(super) factors: Vec<f64>,
    pub(super) map: Vec<u8>,
}

impl Segments {
    /// One for the whole picture.
    pub(super) fn one() -> Segments {
        Segments {
            factors: vec![1.0],
            map: Vec::new(),
        }
    }
}

/// Parts the macroblocks in up to four segments by their detail.
pub(super) fn segments(picture: &Picture, strength: f64) -> Segments {
    let count = picture.wide * picture.high;
    let mut details = Vec::with_capacity(count);
    for row in 0..picture.high {
        for column in 0..picture.wide {
            details.push(detail(picture, column, row));
        }
    }
    if strength <= 0.0 || count < 4 {
        return Segments::one();
    }
    // The macroblocks by detail, in steps of 1/16; then the means of four
    // groups, moved until they rest.
    const BINS: usize = 512;
    let mut bins = vec![0u64; BINS];
    let bin = |detail: i32| ((detail >> 4).max(0) as usize).min(BINS - 1);
    for detail in &details {
        bins[bin(*detail)] += 1;
    }
    let low = bins.iter().position(|count| *count > 0).unwrap_or(0);
    let high = bins.iter().rposition(|count| *count > 0).unwrap_or(0);
    if high - low < 8 {
        return Segments::one();
    }
    let mut centers: [f64; 4] =
        std::array::from_fn(|index| low as f64 + (high - low) as f64 * (index as f64 + 0.5) / 4.0);
    let nearest = |centers: &[f64; 4], at: usize| -> usize {
        let mut best = (f64::MAX, 0);
        for (index, center) in centers.iter().enumerate() {
            let distance = (center - at as f64).abs();
            if distance < best.0 {
                best = (distance, index);
            }
        }
        best.1
    };
    let mut groups = [0u64; 4];
    for _ in 0..8 {
        let mut sums = [0u64; 4];
        groups = [0; 4];
        for (at, count) in bins.iter().enumerate().take(high + 1).skip(low) {
            let group = nearest(&centers, at);
            groups[group] += count;
            sums[group] += count * at as u64;
        }
        for ((center, sum), group) in centers.iter_mut().zip(sums).zip(groups) {
            if group > 0 {
                *center = sum as f64 / group as f64;
            }
        }
    }
    let mean = centers
        .iter()
        .zip(groups)
        .map(|(center, group)| center * group as f64)
        .sum::<f64>()
        / count as f64;
    let factors = centers
        .iter()
        .map(|center| {
            let away = ((center - mean) / 16.0).clamp(-6.0, 6.0);
            power_of_two(strength * away)
        })
        .collect();
    let map = details
        .iter()
        .map(|detail| nearest(&centers, bin(*detail)) as u8)
        .collect();
    Segments { factors, map }
}
