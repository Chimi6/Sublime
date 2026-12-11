//! Layer III's hybrid filterbank, both ways: the polyphase filter that
//! splits the signal into 32 subbands and puts it together again, and the
//! lapped cosine transform that splits each subband into 18 lines (or
//! three times 6, in a short block).

// The loops here run one position over several tables at once.
#![allow(clippy::needless_range_loop)]

use std::f64::consts::PI;
use std::sync::OnceLock;

use super::codes::WINDOW;

/// The four window shapes a granule's block type names: normal, start
/// (long to short), short (unused here: a short block has its own
/// transform) and stop (short to long).
pub const BLOCK_NORMAL: usize = 0;
pub const BLOCK_START: usize = 1;
pub const BLOCK_SHORT: usize = 2;
pub const BLOCK_STOP: usize = 3;

pub struct Tables {
    /// `cos(pi (2m + 1)(2k + 1) / 72)`: what the long inverse transform
    /// is built from.
    inverse_long: [[f32; 18]; 18],
    /// The short inverse transform with its window applied: twelve
    /// outputs of six lines.
    inverse_short: [[f32; 6]; 12],
    /// The window of each block type over its 36 outputs.
    pub windows: [[f32; 36]; 4],
    /// The long forward transform of each block type, window applied.
    forward_long: Vec<[[f32; 36]; 18]>,
    /// The short forward transform, window applied.
    forward_short: [[f32; 12]; 6],
    /// `1 / (2 cos)` for each stage of the 32-point cosine transform.
    dct_factors: [f32; 31],
    /// The synthesis window, scaled so that full scale is 32768.
    synthesis: [f32; 512],
    /// The analysis window.
    analysis: [f32; 512],
    /// The analysis matrix over the folded window sums.
    matrix: [[f32; 32]; 32],
    /// The alias reduction butterflies.
    pub alias_cs: [f32; 8],
    pub alias_ca: [f32; 8],
}

fn window(block_type: usize, index: usize) -> f64 {
    let long = |at: usize| (PI * (at as f64 + 0.5) / 36.0).sin();
    let short = |at: usize| (PI * (at as f64 + 0.5) / 12.0).sin();
    match (block_type, index) {
        (BLOCK_START, 0..=17) => long(index),
        (BLOCK_START, 18..=23) => 1.0,
        (BLOCK_START, 24..=29) => short(index - 18),
        (BLOCK_START, _) => 0.0,
        (BLOCK_STOP, 0..=5) => 0.0,
        (BLOCK_STOP, 6..=11) => short(index - 6),
        (BLOCK_STOP, 12..=17) => 1.0,
        (BLOCK_STOP, _) => long(index),
        _ => long(index),
    }
}

pub fn tables() -> &'static Tables {
    static TABLES: OnceLock<Box<Tables>> = OnceLock::new();
    TABLES.get_or_init(|| Box::new(build()))
}

fn build() -> Tables {
    let mut inverse_long = [[0f32; 18]; 18];
    for (output, row) in inverse_long.iter_mut().enumerate() {
        for (line, value) in row.iter_mut().enumerate() {
            let angle = PI * ((2 * output + 1) * (2 * line + 1)) as f64 / 72.0;
            *value = angle.cos() as f32;
        }
    }
    let short_window = |at: usize| (PI * (at as f64 + 0.5) / 12.0).sin();
    let short_cos = |at: usize, line: usize| {
        let angle = PI * ((2 * at + 7) * (2 * line + 1)) as f64 / 24.0;
        angle.cos()
    };
    let mut inverse_short = [[0f32; 6]; 12];
    let mut forward_short = [[0f32; 12]; 6];
    for at in 0..12 {
        for line in 0..6 {
            let value = short_window(at) * short_cos(at, line);
            inverse_short[at][line] = value as f32;
            forward_short[line][at] = (value / 3.0) as f32;
        }
    }
    let mut windows = [[0f32; 36]; 4];
    let mut forward_long = vec![[[0f32; 36]; 18]; 4];
    for block_type in 0..4 {
        for at in 0..36 {
            let shape = window(block_type, at);
            windows[block_type][at] = shape as f32;
            for line in 0..18 {
                let angle = PI * ((2 * at + 19) * (2 * line + 1)) as f64 / 72.0;
                forward_long[block_type][line][at] = (shape * angle.cos() / 9.0) as f32;
            }
        }
    }
    let mut dct_factors = [0f32; 31];
    let mut filled = 0;
    let mut size = 32usize;
    while size > 1 {
        for at in 0..size / 2 {
            let angle = PI * (2 * at + 1) as f64 / (2 * size) as f64;
            dct_factors[filled] = (0.5 / angle.cos()) as f32;
            filled += 1;
        }
        size /= 2;
    }
    let mut synthesis = [0f32; 512];
    let mut analysis = [0f32; 512];
    for (at, coefficient) in WINDOW.iter().enumerate() {
        synthesis[at] = *coefficient as f32 * 0.5;
        // The analysis window is the synthesis window over 32.
        analysis[at] = (f64::from(*coefficient) / 65536.0 / 32.0) as f32;
    }
    let mut matrix = [[0f32; 32]; 32];
    for (band, row) in matrix.iter_mut().enumerate() {
        for (at, value) in row.iter_mut().enumerate() {
            let angle = PI * ((2 * band + 1) * at) as f64 / 64.0;
            *value = angle.cos() as f32;
        }
    }
    let mut alias_cs = [0f32; 8];
    let mut alias_ca = [0f32; 8];
    let coefficients = [
        -0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037f64,
    ];
    for (at, coefficient) in coefficients.iter().enumerate() {
        let norm = (1.0 + coefficient * coefficient).sqrt();
        alias_cs[at] = (1.0 / norm) as f32;
        alias_ca[at] = (coefficient / norm) as f32;
    }
    Tables {
        inverse_long,
        inverse_short,
        windows,
        forward_long,
        forward_short,
        dct_factors,
        synthesis,
        analysis,
        matrix,
        alias_cs,
        alias_ca,
    }
}

#[inline]
fn dot(left: &[f32], right: &[f32]) -> f32 {
    left.iter().zip(right).map(|(one, other)| one * other).sum()
}

impl Tables {
    /// The inverse transform of a long block's 18 lines: 36 outputs, the
    /// first half added to what the block before left in `overlap` and
    /// given in `out`, the second half left there for the next.
    #[inline]
    pub fn inverse_long(
        &self,
        lines: &[f32],
        block_type: usize,
        overlap: &mut [f32; 18],
        out: &mut [f32; 18],
    ) {
        // The 36 outputs are 18 values and their mirror images.
        let mut folded = [0f32; 18];
        for (value, row) in folded.iter_mut().zip(&self.inverse_long) {
            *value = dot(row, lines);
        }
        let window = &self.windows[block_type];
        for at in 0..9 {
            out[at] = folded[at + 9] * window[at] + overlap[at];
            out[at + 9] = overlap[at + 9] - folded[17 - at] * window[at + 9];
        }
        for at in 0..9 {
            overlap[at] = -folded[8 - at] * window[at + 18];
            overlap[at + 9] = -folded[at] * window[at + 27];
        }
    }

    /// The inverse transform of a short block: three windows of six
    /// lines each (line `3 * index + window`), overlapped among
    /// themselves in the middle of the 36 outputs.
    pub fn inverse_short(&self, lines: &[f32], overlap: &mut [f32; 18], out: &mut [f32; 18]) {
        let mut whole = [0f32; 36];
        for window in 0..3 {
            let mut six = [0f32; 6];
            for (at, value) in six.iter_mut().enumerate() {
                *value = lines[3 * at + window];
            }
            let start = 6 + 6 * window;
            for (target, row) in whole[start..start + 12].iter_mut().zip(&self.inverse_short) {
                *target += dot(row, &six);
            }
        }
        for at in 0..18 {
            out[at] = whole[at] + overlap[at];
            overlap[at] = whole[at + 18];
        }
    }

    /// A block's 18 outputs when its lines are all zero: what the block
    /// before left.
    #[inline]
    pub fn inverse_silent(&self, overlap: &mut [f32; 18], out: &mut [f32; 18]) {
        *out = *overlap;
        *overlap = [0.0; 18];
    }

    /// The forward transform of a long block: 36 subband samples (the
    /// granule before's 18 and this one's) to 18 lines.
    pub fn forward_long(&self, samples: &[f32; 36], block_type: usize, lines: &mut [f32]) {
        for (line, row) in lines.iter_mut().zip(&self.forward_long[block_type]) {
            *line = dot(row, samples);
        }
    }

    /// The forward transform of a short block: three windows of twelve
    /// samples, six lines each, line `3 * index + window`.
    pub fn forward_short(&self, samples: &[f32; 36], lines: &mut [f32]) {
        for window in 0..3 {
            let start = 6 + 6 * window;
            let twelve = &samples[start..start + 12];
            for (at, row) in self.forward_short.iter().enumerate() {
                lines[3 * at + window] = dot(row, twelve);
            }
        }
    }
}

/// The cosine transform `out[n] = sum of in[k] cos((2k + 1) n pi / 2N)`
/// in place, by halving: the sums of mirrored pairs give the even
/// outputs and their scaled differences the odd ones.
fn cosine_transform(values: &mut [f32], scratch: &mut [f32], factors: &[f32]) {
    let size = values.len();
    if size == 1 {
        return;
    }
    let half = size / 2;
    let (stage, deeper) = factors.split_at(half);
    for at in 0..half {
        let first = values[at];
        let second = values[size - 1 - at];
        scratch[at] = first + second;
        scratch[half + at] = (first - second) * stage[at];
    }
    {
        let (sums, differences) = scratch.split_at_mut(half);
        let (low, high) = values.split_at_mut(half);
        cosine_transform(sums, low, deeper);
        cosine_transform(differences, high, deeper);
    }
    for at in 0..half - 1 {
        values[2 * at] = scratch[at];
        values[2 * at + 1] = scratch[half + at] + scratch[half + at + 1];
    }
    values[size - 2] = scratch[half - 1];
    values[size - 1] = scratch[size - 1];
}

/// One channel's synthesis filter: 32 subband samples in, 32 samples of
/// sound out, with the history of the sixteen steps before.
pub struct Synthesis {
    /// Sixteen blocks of 64, the newest at `newest`.
    history: Box<[f32; 1024]>,
    newest: usize,
}

impl Default for Synthesis {
    fn default() -> Synthesis {
        Synthesis {
            history: Box::new([0.0; 1024]),
            newest: 0,
        }
    }
}

impl Synthesis {
    pub fn reset(&mut self) {
        self.history.fill(0.0);
    }

    /// One step. `bands` is overwritten; `out` is in 16-bit units (full
    /// scale is 32768) and not clipped.
    pub fn step(&mut self, tables: &Tables, bands: &mut [f32; 32], out: &mut [f32; 32]) {
        let mut scratch = [0f32; 32];
        cosine_transform(bands, &mut scratch, &tables.dct_factors);
        self.newest = (self.newest + 15) & 15;
        let start = self.newest * 64;
        let block = &mut self.history[start..start + 64];
        // The 64 values of the standard's matrix are the transform's 32,
        // mirrored and negated.
        block[..16].copy_from_slice(&bands[16..]);
        block[16] = 0.0;
        for at in 17..48 {
            block[at] = -bands[48 - at];
        }
        for at in 48..64 {
            block[at] = -bands[at - 48];
        }
        *out = [0.0; 32];
        for pair in 0..8 {
            let even = ((self.newest + 2 * pair) & 15) * 64;
            let odd = ((self.newest + 2 * pair + 1) & 15) * 64 + 32;
            let even_history = &self.history[even..even + 32];
            let odd_history = &self.history[odd..odd + 32];
            let even_window = &tables.synthesis[pair * 64..pair * 64 + 32];
            let odd_window = &tables.synthesis[pair * 64 + 32..pair * 64 + 64];
            for at in 0..32 {
                out[at] += even_history[at] * even_window[at] + odd_history[at] * odd_window[at];
            }
        }
    }
}

/// One channel's analysis filter: 32 samples of sound in, 32 subband
/// samples out.
pub struct Analysis {
    /// The last 512 samples, newest first from `newest`, kept twice over
    /// so that they are always one run.
    history: Box<[f32; 1024]>,
    newest: usize,
}

impl Default for Analysis {
    fn default() -> Analysis {
        Analysis {
            history: Box::new([0.0; 1024]),
            newest: 0,
        }
    }
}

impl Analysis {
    /// One step: `samples` in time order.
    pub fn step(&mut self, tables: &Tables, samples: &[f32; 32], bands: &mut [f32; 32]) {
        self.newest = (self.newest + 512 - 32) & 511;
        for (at, sample) in samples.iter().rev().enumerate() {
            self.history[self.newest + at] = *sample;
            self.history[self.newest + at + 512] = *sample;
        }
        let recent = &self.history[self.newest..self.newest + 512];
        let mut sums = [0f32; 64];
        for (run, window) in recent
            .chunks_exact(64)
            .zip(tables.analysis.chunks_exact(64))
        {
            for at in 0..64 {
                sums[at] += run[at] * window[at];
            }
        }
        // The matrix's 64 cosines are 32 and their mirror images.
        let mut folded = [0f32; 32];
        folded[0] = sums[16];
        for at in 1..=16 {
            folded[at] = sums[16 + at] + sums[16 - at];
        }
        for at in 17..32 {
            folded[at] = sums[16 + at] - sums[80 - at];
        }
        for (band, row) in bands.iter_mut().zip(&tables.matrix) {
            *band = dot(row, &folded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(count: usize) -> Vec<f32> {
        let mut state = 0x2545_F491u32;
        (0..count)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state as f32 / u32::MAX as f32) - 0.5
            })
            .collect()
    }

    #[test]
    fn the_fast_cosine_transform_is_the_plain_one() {
        let tables = tables();
        let input = noise(32);
        let mut fast = [0f32; 32];
        fast.copy_from_slice(&input);
        let mut scratch = [0f32; 32];
        cosine_transform(&mut fast, &mut scratch, &tables.dct_factors);
        for (output, value) in fast.iter().enumerate() {
            let plain: f64 = input
                .iter()
                .enumerate()
                .map(|(at, sample)| {
                    f64::from(*sample) * (PI * ((2 * at + 1) * output) as f64 / 64.0).cos()
                })
                .sum();
            assert!((f64::from(*value) - plain).abs() < 1e-4, "output {output}");
        }
    }

    /// Analysis then synthesis gives the sound back, 481 samples late.
    #[test]
    fn the_polyphase_filters_undo_each_other() {
        let tables = tables();
        let input = noise(32 * 64);
        let mut analysis = Analysis::default();
        let mut synthesis = Synthesis::default();
        let mut output = Vec::new();
        for chunk in input.chunks_exact(32) {
            let mut samples = [0f32; 32];
            samples.copy_from_slice(chunk);
            let mut bands = [0f32; 32];
            analysis.step(tables, &samples, &mut bands);
            let mut out = [0f32; 32];
            synthesis.step(tables, &mut bands, &mut out);
            output.extend(out.iter().map(|sample| sample / 32768.0));
        }
        let delay = 481;
        let mut worst = 0f32;
        for at in delay..output.len() {
            worst = worst.max((output[at] - input[at - delay]).abs());
        }
        assert!(worst < 1e-3, "worst error {worst}");
    }

    /// The forward transform then the inverse, overlapped, gives the
    /// samples back one block late, through every sequence of block
    /// types.
    #[test]
    fn the_lapped_transforms_undo_each_other() {
        let tables = tables();
        let types = [0, 0, 1, 2, 2, 3, 0, 1, 2, 3, 0];
        let input = noise(18 * (types.len() + 1));
        let mut overlap = [0f32; 18];
        for (block, block_type) in types.iter().enumerate() {
            let mut samples = [0f32; 36];
            samples.copy_from_slice(&input[block * 18..block * 18 + 36]);
            let mut lines = [0f32; 18];
            let mut out = [0f32; 18];
            if *block_type == BLOCK_SHORT {
                tables.forward_short(&samples, &mut lines);
                tables.inverse_short(&lines, &mut overlap, &mut out);
            } else {
                tables.forward_long(&samples, *block_type, &mut lines);
                tables.inverse_long(&lines, *block_type, &mut overlap, &mut out);
            }
            if block == 0 {
                continue;
            }
            for at in 0..18 {
                let expected = input[block * 18 + at];
                assert!((out[at] - expected).abs() < 1e-4, "block {block} at {at}");
            }
        }
    }
}
