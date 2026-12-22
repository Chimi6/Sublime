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

/// The subbands of the polyphase filter.
pub const SUBBANDS: usize = 32;

/// One value for each subband.
pub type Row = [f32; SUBBANDS];

pub struct Tables {
    /// `cos(pi (2m + 1)(2k + 1) / 72)`: the long inverse transform as a
    /// matrix, which the fast one is tested against.
    #[cfg(test)]
    inverse_long: [[f32; 18]; 18],
    /// The cosine and sine of `pi (4n + 1) / 72`: the long inverse
    /// transform's turn before its Fourier transform.
    long_before: [(f32, f32); 9],
    /// The cosine and sine of `pi k / 18`: its turn after.
    long_after: [(f32, f32); 9],
    /// The cosine and sine of `2 pi m / 9` for `m` of 1, 2 and 4.
    ninth_roots: [(f32, f32); 3],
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
    /// The synthesis window, scaled so that full scale is 32768, for each
    /// of the eight pairs of steps: for the outputs below 16 the window
    /// of the even step and of the odd step (negated), and for the
    /// outputs 32 - j the same, both negated (see `Synthesis::window`).
    synthesis_pairs: [[[f32; 16]; 4]; 8],
    /// Output 16's window over the odd step of each pair, negated.
    synthesis_middle: [f32; 8],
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
    #[cfg(test)]
    let mut inverse_long = [[0f32; 18]; 18];
    #[cfg(test)]
    for (output, row) in inverse_long.iter_mut().enumerate() {
        for (line, value) in row.iter_mut().enumerate() {
            let angle = PI * ((2 * output + 1) * (2 * line + 1)) as f64 / 72.0;
            *value = angle.cos() as f32;
        }
    }
    let turn = |angle: f64| (angle.cos() as f32, angle.sin() as f32);
    let long_before = std::array::from_fn(|at| turn(PI * (4 * at + 1) as f64 / 72.0));
    let long_after = std::array::from_fn(|at| turn(PI * at as f64 / 18.0));
    let ninth_roots = [1, 2, 4].map(|power| turn(2.0 * PI * f64::from(power) / 9.0));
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
    let mut synthesis_pairs = [[[0f32; 16]; 4]; 8];
    let mut synthesis_middle = [0f32; 8];
    for (pair, windows) in synthesis_pairs.iter_mut().enumerate() {
        let base = 64 * pair;
        for at in 0..16 {
            windows[0][at] = synthesis[base + at];
            windows[1][at] = -synthesis[base + 32 + at];
            if at > 0 {
                windows[2][at] = -synthesis[base + 32 - at];
                windows[3][at] = -synthesis[base + 64 - at];
            }
        }
        synthesis_middle[pair] = -synthesis[base + 48];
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
        #[cfg(test)]
        inverse_long,
        long_before,
        long_after,
        ninth_roots,
        inverse_short,
        windows,
        forward_long,
        forward_short,
        dct_factors,
        synthesis_pairs,
        synthesis_middle,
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
    /// given in `out`, the second half left there for the next. By the
    /// matrix: what the fast transform is tested against.
    #[cfg(test)]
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
        self.window_folded(&folded, block_type, overlap, out);
    }

    /// The long inverse transform's 36 outputs from its 18 folded
    /// values, windowed and overlapped (see `inverse_long`).
    #[cfg(test)]
    fn window_folded(
        &self,
        folded: &[f32; 18],
        block_type: usize,
        overlap: &mut [f32; 18],
        out: &mut [f32; 18],
    ) {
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

    /// The 18 folded values of the long inverse transform (a cosine
    /// transform of type IV) of the subbands below `subbands`: `lines`
    /// and `folded` are rows across the subbands, line by line, so the
    /// compiler can run the transform over several subbands at once.
    pub fn dct4_rows(&self, lines: &[Row; 18], folded: &mut [Row; 18], subbands: usize) {
        // Whole vectors: the subbands above are zero, and their results
        // are not used.
        let subbands = subbands.next_multiple_of(4).min(SUBBANDS);
        for subband in 0..subbands {
            let mut column = [0f32; 18];
            for (value, row) in column.iter_mut().zip(lines) {
                *value = row[subband];
            }
            let values = self.dct4(&column);
            for (row, value) in folded.iter_mut().zip(&values) {
                row[subband] = *value;
            }
        }
    }

    /// The 18-point cosine transform of type IV,
    /// `y[m] = sum of x[k] cos(pi (2m + 1)(2k + 1) / 72)`, by a complex
    /// Fourier transform of 9 points: the lines in pairs
    /// `x[2n] + i x[17 - 2n]` turned by `-pi (4n + 1) / 72`, transformed
    /// (three of three points, then three more across them), turned by
    /// `-pi k / 18`; the real parts are the even outputs and the
    /// imaginary parts, negated, the odd ones from the top.
    #[inline(always)]
    fn dct4(&self, lines: &[f32; 18]) -> [f32; 18] {
        let mut real = [0f32; 9];
        let mut imaginary = [0f32; 9];
        for at in 0..9 {
            let (first, second) = (lines[2 * at], lines[17 - 2 * at]);
            let (cos, sin) = self.long_before[at];
            real[at] = first * cos + second * sin;
            imaginary[at] = second * cos - first * sin;
        }
        // n = 3 n1 + n2: a 3-point transform over n1 for each n2, turned
        // by the ninth roots, then one over n2 for each k1.
        let mut columns = [(0f32, 0f32); 9];
        for column in 0..3 {
            let outputs = dft3(
                (real[column], imaginary[column]),
                (real[column + 3], imaginary[column + 3]),
                (real[column + 6], imaginary[column + 6]),
            );
            for (row, value) in outputs.iter().enumerate() {
                columns[3 * column + row] = *value;
            }
        }
        for (place, power) in [(4, 0), (5, 1), (7, 1), (8, 2)] {
            let (cos, sin) = self.ninth_roots[power];
            let (re, im) = columns[place];
            columns[place] = (re * cos + im * sin, im * cos - re * sin);
        }
        let mut values = [0f32; 18];
        for row in 0..3 {
            let outputs = dft3(columns[row], columns[row + 3], columns[row + 6]);
            for (high, (re, im)) in outputs.iter().enumerate() {
                let index = row + 3 * high;
                let (cos, sin) = self.long_after[index];
                values[2 * index] = re * cos + im * sin;
                values[17 - 2 * index] = re * sin - im * cos;
            }
        }
        values
    }

    /// The long inverse transform's outputs from its folded values, for
    /// the subbands in `subbands`, all with the window of `block_type`:
    /// the first half added to what the block before left in `overlap`
    /// and given in `out`, the second half left there for the next.
    pub fn window_rows(
        &self,
        folded: &[Row; 18],
        block_type: usize,
        overlap: &mut [Row; 18],
        out: &mut [Row; 18],
        subbands: std::ops::Range<usize>,
    ) {
        let window = &self.windows[block_type];
        for at in 0..9 {
            let (first, second) = (window[at], window[at + 9]);
            let range = subbands.clone();
            for subband in range {
                out[at][subband] = folded[at + 9][subband] * first + overlap[at][subband];
                out[at + 9][subband] = overlap[at + 9][subband] - folded[17 - at][subband] * second;
            }
        }
        for at in 0..9 {
            let (third, fourth) = (window[at + 18], window[at + 27]);
            let range = subbands.clone();
            for subband in range {
                overlap[at][subband] = -folded[8 - at][subband] * third;
                overlap[at + 9][subband] = -folded[at][subband] * fourth;
            }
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

/// The steps of a granule: each subband's 18 samples in time.
pub const STEPS: usize = 18;

/// The steps the synthesis filter's matrixing takes at once: a granule
/// of each of two channels, or two granules of one.
pub const LANES: usize = 2 * STEPS;

/// One subband's samples over 36 steps.
pub type Column = [f32; LANES];

/// The Fourier transform of three complex points, `(real, imaginary)`:
/// `X[k] = sum of x[n] e^(-2 pi i n k / 3)`.
#[inline(always)]
fn dft3(first: (f32, f32), second: (f32, f32), third: (f32, f32)) -> [(f32, f32); 3] {
    /// `sin(pi / 3)`.
    const HALF_ROOT_THREE: f32 = 0.866_025_4;
    let sum = (second.0 + third.0, second.1 + third.1);
    let difference = (second.0 - third.0, second.1 - third.1);
    let middle = (first.0 - 0.5 * sum.0, first.1 - 0.5 * sum.1);
    let turned = (
        HALF_ROOT_THREE * difference.1,
        -HALF_ROOT_THREE * difference.0,
    );
    [
        (first.0 + sum.0, first.1 + sum.1),
        (middle.0 + turned.0, middle.1 + turned.1),
        (middle.0 - turned.0, middle.1 - turned.1),
    ]
}

/// The cosine transform `out[n] = sum of in[k] cos((2k + 1) n pi / 2N)`
/// in place, by halving: the sums of mirrored pairs give the even
/// outputs and their scaled differences the odd ones. Each value is a
/// column of a granule's steps (of one channel or two), transformed side
/// by side: the same operations in the same order for every step, as a
/// step alone would have them.
fn cosine_transform(values: &mut [Column], scratch: &mut [Column], factors: &[f32]) {
    let size = values.len();
    if let (Ok(eight), Some(factors)) = (
        <&mut [Column; 8]>::try_from(&mut *values),
        factors.first_chunk::<7>(),
    ) {
        cosine_eight(eight, factors);
        return;
    }
    if size <= 1 {
        return;
    }
    let half = size / 2;
    let (stage, deeper) = factors.split_at(half);
    {
        let (low, high) = values.split_at(half);
        let (sums, differences) = scratch.split_at_mut(half);
        for at in 0..half {
            let first = &low[at];
            let second = &high[half - 1 - at];
            let factor = stage[at];
            let sum = &mut sums[at];
            for lane in 0..LANES {
                sum[lane] = first[lane] + second[lane];
            }
            let difference = &mut differences[at];
            for lane in 0..LANES {
                difference[lane] = (first[lane] - second[lane]) * factor;
            }
        }
    }
    {
        let (sums, differences) = scratch.split_at_mut(half);
        let (low, high) = values.split_at_mut(half);
        cosine_transform(sums, low, deeper);
        cosine_transform(differences, high, deeper);
    }
    let (sums, differences) = scratch.split_at(half);
    for at in 0..half - 1 {
        values[2 * at] = sums[at];
        let odd = &mut values[2 * at + 1];
        let (one, other) = (&differences[at], &differences[at + 1]);
        for lane in 0..LANES {
            odd[lane] = one[lane] + other[lane];
        }
    }
    values[size - 2] = sums[half - 1];
    values[size - 1] = differences[half - 1];
}

/// The cosine transform of 8 points, as `cosine_transform` would halve
/// it down to single points, the same operations in the same order, but
/// with every value of a lane held at once rather than in memory between
/// the halvings. `factors` are the halvings' for 8, 4 and 2 points.
#[inline]
fn cosine_eight(values: &mut [Column; 8], factors: &[f32; 7]) {
    let [f8a, f8b, f8c, f8d, f4a, f4b, f2] = *factors;
    for lane in 0..LANES {
        let at = |index: usize| values[index][lane];
        let (v0, v1, v2, v3) = (at(0), at(1), at(2), at(3));
        let (v4, v5, v6, v7) = (at(4), at(5), at(6), at(7));
        // Halving 8: sums and scaled differences of mirrored pairs.
        let sums = [v0 + v7, v1 + v6, v2 + v5, v3 + v4];
        let differences = [
            (v0 - v7) * f8a,
            (v1 - v6) * f8b,
            (v2 - v5) * f8c,
            (v3 - v4) * f8d,
        ];
        // Each half of 4 halves again into two of 2, and each of those
        // into two single points: `(a + b, (a - b) * f2)`.
        let four = |x: [f32; 4]| {
            let (s0, s1) = (x[0] + x[3], x[1] + x[2]);
            let (d0, d1) = ((x[0] - x[3]) * f4a, (x[1] - x[2]) * f4b);
            let (low0, low1) = (s0 + s1, (s0 - s1) * f2);
            let (high0, high1) = (d0 + d1, (d0 - d1) * f2);
            [low0, high0 + high1, low1, high1]
        };
        let even = four(sums);
        let odd = four(differences);
        let out = [
            even[0],
            odd[0] + odd[1],
            even[1],
            odd[1] + odd[2],
            even[2],
            odd[2] + odd[3],
            even[3],
            odd[3],
        ];
        for (row, value) in values.iter_mut().zip(out) {
            row[lane] = value;
        }
    }
}

/// The synthesis filter's matrixing of 36 steps' subband samples: the
/// 32-point cosine transform of every step. `Synthesis::window` takes
/// the result.
pub fn matrix(tables: &Tables, bands: &mut [Column; 32]) {
    let mut scratch = [[0f32; LANES]; 32];
    cosine_transform(bands, &mut scratch, &tables.dct_factors);
}

/// What the synthesis filter keeps of one step: its transform's outputs.
/// The standard's 64 values of the step are these, some negated, some
/// twice.
#[derive(Clone, Copy, Default)]
struct Kept {
    /// Outputs 16 to 31.
    forward: [f32; 16],
    /// Outputs 16 down to 1.
    backward: [f32; 16],
    /// Output 0.
    first: f32,
}

/// One channel's synthesis filter: 32 subband samples in, 32 samples of
/// sound out, with the history of the sixteen steps before.
pub struct Synthesis {
    /// Sixteen steps, the newest at `newest`.
    history: Box<[Kept; 16]>,
    newest: usize,
}

impl Default for Synthesis {
    fn default() -> Synthesis {
        Synthesis {
            history: Box::new([Kept::default(); 16]),
            newest: 0,
        }
    }
}

impl Synthesis {
    pub fn reset(&mut self) {
        self.history.fill(Kept::default());
    }

    /// `steps` steps from their transformed subband samples (`matrix`),
    /// the lanes from `first` on of `bands`. The sound
    /// goes to `out`, sample `n` of the granule at `n * stride`, in
    /// 16-bit units (full scale is 32768) and not clipped.
    ///
    /// The standard's window runs over the 64 values of every other step
    /// and the other half of the steps between: for output `j` below 16,
    /// the transform's output `16 + j` of the even steps and `16 - j` of
    /// the odd ones; for output `32 - j`, the same two, so the two are
    /// summed together; output 16 takes output 0 of the odd steps alone.
    /// The window's signs and order are in `Tables`.
    pub fn window(
        &mut self,
        tables: &Tables,
        bands: &[Column; 32],
        first: usize,
        steps: usize,
        out: &mut [f32],
        stride: usize,
    ) {
        for step in first..(first + steps).min(LANES) {
            self.newest = (self.newest + 15) & 15;
            let kept = &mut self.history[self.newest];
            for at in 0..16 {
                kept.forward[at] = bands[16 + at][step];
                kept.backward[at] = bands[16 - at][step];
            }
            kept.first = bands[0][step];
            let mut low = [0f32; 16];
            let mut high = [0f32; 16];
            let mut middle = 0f32;
            for (pair, windows) in tables.synthesis_pairs.iter().enumerate() {
                let even = &self.history[(self.newest + 2 * pair) & 15].forward;
                let odd = &self.history[(self.newest + 2 * pair + 1) & 15];
                let backward = &odd.backward;
                for at in 0..16 {
                    let (one, other) = (even[at], backward[at]);
                    low[at] += one * windows[0][at] + other * windows[1][at];
                    high[at] += one * windows[2][at] + other * windows[3][at];
                }
                middle += odd.first * tables.synthesis_middle[pair];
            }
            let from = (step - first) * 32 * stride;
            let targets = &mut out[from..];
            for (at, sample) in low.iter().enumerate() {
                targets[at * stride] = *sample;
            }
            targets[16 * stride] = middle;
            for at in 1..16 {
                targets[(32 - at) * stride] = high[at];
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
        let mut fast = [[0f32; LANES]; 32];
        for (column, sample) in fast.iter_mut().zip(&input) {
            column[STEPS - 1] = *sample;
        }
        let mut scratch = [[0f32; LANES]; 32];
        cosine_transform(&mut fast, &mut scratch, &tables.dct_factors);
        for (output, column) in fast.iter().enumerate() {
            let value = &column[STEPS - 1];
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

    /// The fast long inverse transform is the matrix's, to rounding.
    #[test]
    fn the_fast_long_transform_is_the_plain_one() {
        let tables = tables();
        let input = noise(18 * SUBBANDS);
        let mut rows = [[0f32; SUBBANDS]; 18];
        for (subband, column) in input.chunks_exact(18).enumerate() {
            for (row, line) in rows.iter_mut().zip(column) {
                row[subband] = *line * 1000.0;
            }
        }
        let mut folded = [[0f32; SUBBANDS]; 18];
        tables.dct4_rows(&rows, &mut folded, SUBBANDS);
        for subband in 0..SUBBANDS {
            for (output, row) in folded.iter().enumerate() {
                let plain: f64 = (0..18)
                    .map(|line| {
                        let angle = PI * ((2 * output + 1) * (2 * line + 1)) as f64 / 72.0;
                        f64::from(rows[line][subband]) * angle.cos()
                    })
                    .sum();
                let error = (f64::from(row[subband]) - plain).abs();
                assert!(error < 2e-3, "subband {subband} output {output}: {error}");
            }
        }
    }

    /// Analysis then synthesis gives the sound back, 481 samples late.
    #[test]
    fn the_polyphase_filters_undo_each_other() {
        let tables = tables();
        let input = noise(32 * STEPS * 4);
        let mut analysis = Analysis::default();
        let mut synthesis = Synthesis::default();
        let mut output = Vec::new();
        for granule in input.chunks_exact(32 * STEPS) {
            let mut grid = [[0f32; LANES]; 32];
            for (step, chunk) in granule.chunks_exact(32).enumerate() {
                let mut samples = [0f32; 32];
                samples.copy_from_slice(chunk);
                let mut bands = [0f32; 32];
                analysis.step(tables, &samples, &mut bands);
                for (column, band) in grid.iter_mut().zip(&bands) {
                    column[step] = *band;
                }
            }
            let mut out = [0f32; 32 * STEPS];
            matrix(tables, &mut grid);
            synthesis.window(tables, &grid, 0, STEPS, &mut out, 1);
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
