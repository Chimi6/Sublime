//! The QMF banks of band replication (ISO/IEC 14496-3, 4.6.18.4): the
//! 32-band analysis of the core's samples and the 64-band synthesis of
//! the output at twice their rate. A frame's 32 slots (of 32 or 64
//! samples each) are worked out side by side: every value is a row of
//! one number for each slot, so that each step of the transforms and of
//! the windows is a loop over the slots that the compiler turns into
//! vector operations, on any target that has them, and the bands come
//! out (and go in) as the rows over time that the steps between the
//! banks work on. The standard's matrices are computed by small complex
//! FFTs:
//!
//! - analysis: X(k) = 2 sum_n u(n) e^(i pi (k + 1/2)(2n - 1/2) / 64),
//!   n < 64, k < 32. With w = e^(i pi / 64), X(k) is e^(-i pi (2k + 1) /
//!   256) times F(k) = sum_n u(n) w^((2k + 1) n), whose even and odd
//!   halves E and O are two odd-frequency transforms of 32 real values:
//!   one 32-point FFT of u(2m) + i u(2m + 1), turned by w^(2m), gives
//!   Z(k) = E(k) + i O(k), and Z(31 - k) their conjugates, so E(k) =
//!   (Z(k) + Z*(31 - k)) / 2 and O(k) = (Z(k) - Z*(31 - k)) / 2i, and
//!   F(k) = E(k) + w^(2k + 1) O(k).
//! - synthesis: v(n) = 1/64 Re sum_k X(k) e^(i pi (k + 1/2)(2n - 255) /
//!   128), k < 64, n < 128: with C the DCT-IV of the real parts and S
//!   the DST-IV of the imaginary ones (64 each), v(n) = (S(n) - C(n)) /
//!   64 for n < 64 and (C(127 - n) + S(127 - n)) / 64 above. A DCT-IV of
//!   64 is a 32-point FFT of x(2m) + i x(63 - 2m) between two twiddles,
//!   and a DST-IV the DCT-IV of the reversed input, every other output
//!   turned over.
//!
//! The standard works on samples at 16-bit scale; the core's are at one,
//! so the analysis scales up by 32768 and the synthesis back down.
//!
//! The FFT of 32 is four-point ones over the inputs eight apart, a turn,
//! and eight-point ones, the twiddle before it done in the first pass.
//! The analysis's runs the other way round the circle, which is the same
//! transform with real and imaginary parts changed over, going in and
//! coming out.

use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::sync::OnceLock;

use super::tables::QMF_WINDOW;
use super::{FRAME, Lane, SLOTS, Split, lane};

/// A complex number: real, imaginary.
pub type Complex = [f32; 2];

/// What the core's samples are scaled by on the way in.
const SCALE_IN: f64 = 32768.0;

/// The bands of the analysis, and of the synthesis.
const LOW_BANDS: usize = 32;
const BANDS: usize = 64;

/// The slots before a frame's that the windows reach back over: nine,
/// and three more so that a row's new values start on a vector's bound.
const REACH: usize = 12;

/// A row with the slots before the frame's in front.
type Long = [f32; REACH + SLOTS];

/// The rows of a complex value.
type Pair = [Lane; 2];

const NO_LANE: Lane = [0.0; SLOTS];

/// What the transform's first pass gives: four outputs of each of eight
/// four-point transforms.
type Work = [[Pair; 4]; 8];

/// Room the banks work in, kept so that it is not cleared every frame.
pub struct Room {
    /// The analysis's windowed samples.
    sums: [Lane; 64],
    work: Work,
    /// The transforms' values: the analysis's, or the synthesis's cosine
    /// and sine ones.
    first: [Pair; 32],
    second: [Pair; 32],
    /// Four places of every slot's samples, by place and by slot.
    places: [Lane; 4],
    fours: [[f32; 4]; SLOTS],
}

impl Room {
    pub fn new() -> Box<Room> {
        Box::new(Room {
            sums: [NO_LANE; 64],
            work: [[[NO_LANE; 2]; 4]; 8],
            first: [[NO_LANE; 2]; 32],
            second: [[NO_LANE; 2]; 32],
            places: [NO_LANE; 4],
            fours: [[0.0; 4]; SLOTS],
        })
    }
}

#[inline(always)]
fn multiply(value: Complex, twiddle: Complex) -> Complex {
    [
        value[0] * twiddle[0] - value[1] * twiddle[1],
        value[0] * twiddle[1] + value[1] * twiddle[0],
    ]
}

#[inline(always)]
fn add(first: Complex, second: Complex) -> Complex {
    [first[0] + second[0], first[1] + second[1]]
}

#[inline(always)]
fn subtract(first: Complex, second: Complex) -> Complex {
    [first[0] - second[0], first[1] - second[1]]
}

/// The Fourier transform of four points, sum_n x(n) e^(-2 pi i k n / 4).
#[inline(always)]
fn fourier_4(points: [Complex; 4]) -> [Complex; 4] {
    let even = add(points[0], points[2]);
    let even_apart = subtract(points[0], points[2]);
    let odd = add(points[1], points[3]);
    let odd_apart = subtract(points[1], points[3]);
    // Times -i.
    let turned = [odd_apart[1], -odd_apart[0]];
    [
        add(even, odd),
        add(even_apart, turned),
        subtract(even, odd),
        subtract(even_apart, turned),
    ]
}

/// The Fourier transform of eight points.
#[inline(always)]
fn fourier_8(points: [Complex; 8]) -> [Complex; 8] {
    const HALF_ROOT: f32 = FRAC_1_SQRT_2 as f32;
    let even = fourier_4([points[0], points[2], points[4], points[6]]);
    let odd = fourier_4([points[1], points[3], points[5], points[7]]);
    // Times e^(-i pi / 4), -i and e^(-3 i pi / 4).
    let first = [
        (odd[1][0] + odd[1][1]) * HALF_ROOT,
        (odd[1][1] - odd[1][0]) * HALF_ROOT,
    ];
    let second = [odd[2][1], -odd[2][0]];
    let third = [
        (odd[3][1] - odd[3][0]) * HALF_ROOT,
        (odd[3][0] + odd[3][1]) * -HALF_ROOT,
    ];
    [
        add(even[0], odd[0]),
        add(even[1], first),
        add(even[2], second),
        add(even[3], third),
        subtract(even[0], odd[0]),
        subtract(even[1], first),
        subtract(even[2], second),
        subtract(even[3], third),
    ]
}

/// A complex FFT of 32 points over a frame's slots at once, computing
/// sum_n x(n) w(n) e^(-2 pi i k n / 32), w the twiddle of `before`.
struct Fourier {
    before: [Complex; 32],
    /// e^(-2 pi i n k / 32), n < 8, k of 1, 2 and 3.
    between: [[Complex; 3]; 8],
}

impl Fourier {
    fn new(before: impl Fn(usize) -> Complex) -> Fourier {
        Fourier {
            before: std::array::from_fn(before),
            between: std::array::from_fn(|n| {
                std::array::from_fn(|k| turn(-PI * (n * (k + 1)) as f64 / 16.0, 1.0))
            }),
        }
    }

    /// Transforms `input`, each point its real and its imaginary row,
    /// into `out`.
    fn run(&self, input: &[(&Lane, &Lane); 32], work: &mut Work, out: &mut [Pair; 32]) {
        for (n, outputs) in work.iter_mut().enumerate() {
            let points = [input[n], input[n + 8], input[n + 16], input[n + 24]];
            let before = [
                self.before[n],
                self.before[n + 8],
                self.before[n + 16],
                self.before[n + 24],
            ];
            quarter(points, before, self.between[n], outputs);
        }
        for k in 0..4 {
            eighth(work, k, out);
        }
    }
}

/// One four-point transform of the first pass, twiddled before and
/// after.
#[inline]
fn quarter(
    points: [(&Lane, &Lane); 4],
    before: [Complex; 4],
    between: [Complex; 3],
    out: &mut [Pair; 4],
) {
    for slot in 0..SLOTS {
        let point = |at: usize| multiply([points[at].0[slot], points[at].1[slot]], before[at]);
        let values = fourier_4([point(0), point(1), point(2), point(3)]);
        let turned = [
            values[0],
            multiply(values[1], between[0]),
            multiply(values[2], between[1]),
            multiply(values[3], between[2]),
        ];
        for (pair, value) in out.iter_mut().zip(turned) {
            pair[0][slot] = value[0];
            pair[1][slot] = value[1];
        }
    }
}

/// The eight-point transform of the second pass that gives the outputs
/// `first`, `first + 4` and so on.
#[inline]
fn eighth(work: &Work, first: usize, out: &mut [Pair; 32]) {
    let Some(out) = out.get_mut(first..first + 29) else {
        return;
    };
    for slot in 0..SLOTS {
        let point = |at: usize| [work[at][first][0][slot], work[at][first][1][slot]];
        let values = fourier_8([
            point(0),
            point(1),
            point(2),
            point(3),
            point(4),
            point(5),
            point(6),
            point(7),
        ]);
        for (at, value) in values.iter().enumerate() {
            out[4 * at][0][slot] = value[0];
            out[4 * at][1][slot] = value[1];
        }
    }
}

/// The analysis's state: the samples of a frame and of the slots before
/// it, a row for each place in a slot.
pub struct Analysis {
    samples: [Long; LOW_BANDS],
}

impl Analysis {
    pub fn new() -> Box<Analysis> {
        Box::new(Analysis {
            samples: [[0.0; REACH + SLOTS]; LOW_BANDS],
        })
    }

    /// Takes a frame's samples, silence where there are too few.
    fn take(&mut self, input: &[f32]) {
        for row in &mut self.samples {
            row.copy_within(SLOTS.., 0);
        }
        let mut fours = [[0.0f32; 4]; SLOTS];
        let mut turned = [NO_LANE; 4];
        for (group, rows) in self.samples.chunks_exact_mut(4).enumerate() {
            for (slot, four) in fours.iter_mut().enumerate() {
                let run = input.get(slot * LOW_BANDS + 4 * group..);
                *four = run
                    .and_then(|run| run.first_chunk())
                    .copied()
                    .unwrap_or([0.0; 4]);
            }
            rows_of(&fours, &mut turned);
            for (row, values) in rows.iter_mut().zip(&turned) {
                row[REACH..].copy_from_slice(values);
            }
        }
    }
}

/// The synthesis's state: the values v(n) of a frame's slots and of
/// those before it, n < 64 in `low` and v(64 + n) in `high`, the row of
/// n beside that of 63 - n as the transform gives them (`place`).
pub struct Synthesis {
    low: [[Long; 2]; BANDS / 2],
    high: [[Long; 2]; BANDS / 2],
}

impl Synthesis {
    pub fn new() -> Box<Synthesis> {
        Box::new(Synthesis {
            low: [[[0.0; REACH + SLOTS]; 2]; BANDS / 2],
            high: [[[0.0; REACH + SLOTS]; 2]; BANDS / 2],
        })
    }
}

/// Where the row of `n` is among the synthesis's: the even ones first
/// of their pair, the odd ones second beside the even one they mirror.
#[inline]
fn place(n: usize) -> (usize, usize) {
    if n % 2 == 0 {
        (n / 2, 0)
    } else {
        ((BANDS - 1 - n) / 2, 1)
    }
}

/// Four rows as four values for each slot.
pub fn columns_of(rows: [&Lane; 4], out: &mut [[f32; 4]; SLOTS]) {
    let [first, second, third, fourth] = rows;
    for slot in 0..SLOTS {
        out[slot] = [first[slot], second[slot], third[slot], fourth[slot]];
    }
}

/// Four values for each slot as four rows.
pub fn rows_of<const LENGTH: usize>(values: &[[f32; 4]; LENGTH], out: &mut [[f32; LENGTH]; 4]) {
    let [first, second, third, fourth] = out;
    for slot in 0..LENGTH {
        let four = &values[slot];
        first[slot] = four[0];
        second[slot] = four[1];
        third[slot] = four[2];
        fourth[slot] = four[3];
    }
}

/// The banks' shared tables.
pub struct Banks {
    /// The analysis window, c(2n), by n < 64 and block of 64.
    analysis_window: [[f32; 5]; 64],
    /// The analysis's transform and its two post-twiddles, 32768 e^(-i
    /// pi (2k + 1) / 256) and that times w^(2k + 1) / i.
    analysis_fourier: Fourier,
    /// For each band k < 16 and for 31 - k, that one's turned as
    /// `analysis_bands` takes them.
    analysis_after: [[[Complex; 2]; 2]; 16],
    /// A DCT-IV of 64's transform and its twiddle after, e^(-i pi (m +
    /// 1/4) / 64).
    synthesis_fourier: Fourier,
    synthesis_after: [Complex; 32],
    /// The synthesis window by n < 64 and block of 64, with the
    /// transform's scale (a power of two) in it.
    synthesis_window: [[f32; 10]; 64],
}

fn turn(angle: f64, scale: f64) -> Complex {
    [(angle.cos() * scale) as f32, (angle.sin() * scale) as f32]
}

/// The banks' tables, built once.
pub fn banks() -> &'static Banks {
    static BANKS: OnceLock<Box<Banks>> = OnceLock::new();
    BANKS.get_or_init(|| {
        let scale = (1.0 / (64.0 * SCALE_IN)) as f32;
        let even = |k: usize| turn(-PI * (2 * k + 1) as f64 / 256.0, SCALE_IN);
        let odd = |k: usize| {
            // e^(-i pi (2k + 1) / 256) e^(i pi (2k + 1) / 64) / i.
            let angle = PI * (2 * k + 1) as f64 * (1.0 / 64.0 - 1.0 / 256.0) - PI / 2.0;
            turn(angle, SCALE_IN)
        };
        Box::new(Banks {
            analysis_window: std::array::from_fn(|n| {
                std::array::from_fn(|block| QMF_WINDOW[2 * (n + 64 * block)])
            }),
            // Turned the other way, as the transform's input is.
            analysis_fourier: Fourier::new(|m| turn(-PI * m as f64 / 32.0, 1.0)),
            analysis_after: std::array::from_fn(|k| {
                let mirrored = 31 - k;
                let [even_re, even_im] = even(mirrored);
                let [odd_re, odd_im] = odd(mirrored);
                [[even(k), odd(k)], [[even_re, -even_im], [-odd_re, odd_im]]]
            }),
            synthesis_fourier: Fourier::new(|m| turn(-PI * m as f64 / 64.0, 1.0)),
            synthesis_after: std::array::from_fn(|m| turn(-PI * (m as f64 + 0.25) / 64.0, 1.0)),
            synthesis_window: std::array::from_fn(|n| {
                std::array::from_fn(|block| QMF_WINDOW[n + 64 * block] * scale)
            }),
        })
    })
}

/// The two bands `low` = k and `high` = 31 - k from the transform's
/// values at both, `value` and `mirror` (real and imaginary parts
/// changed over, as the transform gives them).
#[inline]
fn analysis_bands(
    value: &Pair,
    mirror: &Pair,
    twiddles: [[Complex; 2]; 2],
    low: (&mut Lane, &mut Lane),
    high: (&mut Lane, &mut Lane),
) {
    let [[low_even, low_odd], [high_even, high_odd]] = twiddles;
    for slot in 0..SLOTS {
        let here = [value[1][slot], value[0][slot]];
        let there = [mirror[1][slot], mirror[0][slot]];
        let sum = [here[0] + there[0], here[1] - there[1]];
        let difference = [here[0] - there[0], here[1] + there[1]];
        let first = add(multiply(sum, low_even), multiply(difference, low_odd));
        // The mirrored band's sum is this one conjugated, and its
        // difference this one conjugated and negated: with its twiddles
        // turned to match, the band comes out conjugated.
        let second = add(multiply(sum, high_even), multiply(difference, high_odd));
        low.0[slot] = first[0];
        low.1[slot] = first[1];
        high.0[slot] = second[0];
        high.1[slot] = -second[1];
    }
}

/// The synthesis's values from the two transforms of one output pair:
/// the cosine transform's, and the sine transform's.
#[inline]
fn synthesis_values(
    cosine: &Pair,
    sine: &Pair,
    after: Complex,
    low: &mut [Long; 2],
    high: &mut [Long; 2],
) {
    for slot in 0..SLOTS {
        let cosine = multiply([cosine[0][slot], cosine[1][slot]], after);
        let sine = multiply([sine[0][slot], sine[1][slot]], after);
        // C(2p) and S(2p) are the real parts; C(63 - 2p) the imaginary
        // one negated, S(63 - 2p) that negated once more.
        low[0][REACH + slot] = sine[0] - cosine[0];
        high[1][REACH + slot] = cosine[0] + sine[0];
        low[1][REACH + slot] = sine[1] + cosine[1];
        high[0][REACH + slot] = sine[1] - cosine[1];
    }
}

/// Five products of the analysis window: the sum over a place's row of
/// samples at the window's five blocks, `newest` the first of them.
#[inline]
fn analysis_window(samples: &Long, newest: usize, weights: &[f32; 5], out: &mut Lane) {
    let from = |back: usize| lane(&samples[newest - back..]);
    let (first, second, third, fourth, fifth) = (from(0), from(2), from(4), from(6), from(8));
    for slot in 0..SLOTS {
        out[slot] = weights[0] * first[slot]
            + weights[1] * second[slot]
            + weights[2] * third[slot]
            + weights[3] * fourth[slot]
            + weights[4] * fifth[slot];
    }
}

/// Ten products of the synthesis window: one place of every slot's
/// samples.
#[inline]
fn synthesis_window(low: &Long, high: &Long, weights: &[f32; 10], out: &mut Lane) {
    let even = |back: usize| lane(&low[REACH - back..]);
    let odd = |back: usize| lane(&high[REACH - back..]);
    let (first, third, fifth, seventh, ninth) = (even(0), even(2), even(4), even(6), even(8));
    let (second, fourth, sixth, eighth, tenth) = (odd(1), odd(3), odd(5), odd(7), odd(9));
    for slot in 0..SLOTS {
        out[slot] = first[slot] * weights[0]
            + second[slot] * weights[1]
            + third[slot] * weights[2]
            + fourth[slot] * weights[3]
            + fifth[slot] * weights[4]
            + sixth[slot] * weights[5]
            + seventh[slot] * weights[6]
            + eighth[slot] * weights[7]
            + ninth[slot] * weights[8]
            + tenth[slot] * weights[9];
    }
}

impl Banks {
    /// Analyses a frame of the core's samples: each of 32 slots gives 32
    /// bands, into the rows of `out` from slot `at` on.
    pub fn analyse(
        &self,
        state: &mut Analysis,
        room: &mut Room,
        input: &[f32],
        out: &mut Split<LOW_BANDS>,
        at: usize,
    ) {
        state.take(input);
        // z(n) = x(n) c(2n), the newest sample first; u(n) the sum of
        // z's five blocks of 64.
        for (n, sum) in room.sums.iter_mut().enumerate() {
            let samples = &state.samples[LOW_BANDS - 1 - n % LOW_BANDS];
            let newest = REACH - n / LOW_BANDS;
            analysis_window(samples, newest, &self.analysis_window[n], sum);
        }
        let input = std::array::from_fn(|m| (&room.sums[2 * m + 1], &room.sums[2 * m]));
        let values = &mut room.first;
        self.analysis_fourier.run(&input, &mut room.work, values);
        let (low_re, high_re) = out.re.split_at_mut(LOW_BANDS / 2);
        let (low_im, high_im) = out.im.split_at_mut(LOW_BANDS / 2);
        let low = low_re.iter_mut().zip(low_im);
        let high = high_re.iter_mut().zip(high_im).rev();
        for (k, (low, high)) in low.zip(high).enumerate() {
            let rows = (
                low.0[at..].first_chunk_mut(),
                low.1[at..].first_chunk_mut(),
                high.0[at..].first_chunk_mut(),
                high.1[at..].first_chunk_mut(),
            );
            if let (Some(low_re), Some(low_im), Some(high_re), Some(high_im)) = rows {
                analysis_bands(
                    &values[k],
                    &values[31 - k],
                    self.analysis_after[k],
                    (low_re, low_im),
                    (high_re, high_im),
                );
            }
        }
    }

    /// Synthesises a frame: the first 32 slots of 64 bands into 2048
    /// samples.
    pub fn synthesise(
        &self,
        bands: &Split<BANDS>,
        state: &mut Synthesis,
        room: &mut Room,
        out: &mut [f32],
    ) {
        let Some(out) = out.first_chunk_mut::<FRAME>() else {
            return;
        };
        for pair in state.low.iter_mut().chain(state.high.iter_mut()) {
            for row in pair {
                row.copy_within(SLOTS.., 0);
            }
        }
        let real = std::array::from_fn(|m| (lane(&bands.re[2 * m]), lane(&bands.re[63 - 2 * m])));
        let (cosines, sines) = (&mut room.first, &mut room.second);
        self.synthesis_fourier.run(&real, &mut room.work, cosines);
        let imaginary =
            std::array::from_fn(|m| (lane(&bands.im[63 - 2 * m]), lane(&bands.im[2 * m])));
        self.synthesis_fourier
            .run(&imaginary, &mut room.work, sines);
        for (p, after) in self.synthesis_after.iter().enumerate() {
            let (low, high) = (&mut state.low[p], &mut state.high[p]);
            synthesis_values(&cosines[p], &sines[p], *after, low, high);
        }
        // Four places at a time, turned into runs of each slot's.
        for (group, windows) in self.synthesis_window.chunks_exact(4).enumerate() {
            let first = 4 * group;
            for (at, (weights, samples)) in windows.iter().zip(&mut room.places).enumerate() {
                let (pair, side) = place(first + at);
                let (low, high) = (&state.low[pair][side], &state.high[pair][side]);
                synthesis_window(low, high, weights, samples);
            }
            let [one, two, three, four] = &room.places;
            columns_of([one, two, three, four], &mut room.fours);
            for (line, four) in out.chunks_exact_mut(BANDS).zip(&room.fours) {
                line[first..first + 4].copy_from_slice(four);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::CORE_FRAME;
    use super::*;

    #[test]
    fn the_fft_matches_the_sum() {
        let fourier = Fourier::new(|m| turn(-PI * m as f64 / 64.0, 1.0));
        let mut input = vec![[NO_LANE; 2]; 32];
        for (n, point) in input.iter_mut().enumerate() {
            for slot in 0..SLOTS {
                point[0][slot] = (n as f32 * 0.37 + slot as f32).sin();
                point[1][slot] = (n as f32 * 0.11 - slot as f32).cos();
            }
        }
        let rows = std::array::from_fn(|n| (&input[n][0], &input[n][1]));
        let mut out = [[NO_LANE; 2]; 32];
        fourier.run(&rows, &mut Room::new().work, &mut out);
        for (k, value) in out.iter().enumerate() {
            for slot in [0, 1, 17, 31] {
                let mut sum = [0.0f64; 2];
                for (n, x) in input.iter().enumerate() {
                    let angle = -2.0 * PI * (k * n) as f64 / 32.0 - PI * n as f64 / 64.0;
                    let (re, im) = (f64::from(x[0][slot]), f64::from(x[1][slot]));
                    sum[0] += re * angle.cos() - im * angle.sin();
                    sum[1] += re * angle.sin() + im * angle.cos();
                }
                assert!((f64::from(value[0][slot]) - sum[0]).abs() < 1e-5);
                assert!((f64::from(value[1][slot]) - sum[1]).abs() < 1e-5);
            }
        }
    }

    /// Two frames, so that the slots before a frame's are the last
    /// one's.
    #[test]
    fn the_analysis_matches_the_standard_matrix() {
        let samples: Vec<f32> = (0..2 * CORE_FRAME)
            .map(|index| ((index as f32) * 0.013).sin() * 0.5)
            .collect();
        let mut state = Analysis::new();
        let mut room = Room::new();
        let mut out = Split::new();
        for frame in samples.chunks(CORE_FRAME) {
            banks().analyse(&mut state, &mut room, frame, &mut out, 8);
        }
        for slot in [0usize, 1, 5, 31] {
            let newest = CORE_FRAME + slot * 32 + 31;
            let mut u = [0.0f64; 64];
            for (n, value) in u.iter_mut().enumerate() {
                for block in 0..5 {
                    let at = n + 64 * block;
                    *value += f64::from(QMF_WINDOW[2 * at]) * f64::from(samples[newest - at]);
                }
            }
            for k in 0..32 {
                let mut sum = [0.0f64; 2];
                for (n, value) in u.iter().enumerate() {
                    let angle = PI * (k as f64 + 0.5) * (2.0 * n as f64 - 0.5) / 64.0;
                    sum[0] += 2.0 * value * angle.cos();
                    sum[1] += 2.0 * value * angle.sin();
                }
                let got = [out.re[k][8 + slot], out.im[k][8 + slot]];
                assert!((f64::from(got[0]) / SCALE_IN - sum[0]).abs() < 1e-5, "{k}");
                assert!((f64::from(got[1]) / SCALE_IN - sum[1]).abs() < 1e-5, "{k}");
            }
        }
    }

    /// Two frames against v(n) and the window's sum as the standard
    /// writes them.
    #[test]
    fn the_synthesis_matches_the_standard_matrix() {
        let slots = 2 * SLOTS;
        let real = |band: usize, slot: usize| ((band * 7 + slot * 3) as f32 * 0.7).sin() * 1000.0;
        let imaginary = |band: usize, slot: usize| ((band * 5 + slot) as f32 * 0.3).cos() * 1000.0;
        let mut state = Synthesis::new();
        let mut room = Room::new();
        let mut out = vec![0.0f32; 2 * FRAME];
        for (frame, samples) in out.chunks_mut(FRAME).enumerate() {
            let mut bands = Split::new();
            for band in 0..BANDS {
                for slot in 0..SLOTS {
                    bands.re[band][slot] = real(band, frame * SLOTS + slot);
                    bands.im[band][slot] = imaginary(band, frame * SLOTS + slot);
                }
            }
            banks().synthesise(&bands, &mut state, &mut room, samples);
        }
        let v = |slot: usize, n: usize| -> f64 {
            (0..64)
                .map(|k| {
                    let angle = PI * (k as f64 + 0.5) * (2.0 * n as f64 - 255.0) / 128.0;
                    (f64::from(real(k, slot)) * angle.cos()
                        - f64::from(imaginary(k, slot)) * angle.sin())
                        / 64.0
                })
                .sum()
        };
        for slot in [0, 3, 12, 33, slots - 1] {
            for n in [0usize, 1, 2, 31, 32, 62, 63] {
                let mut sum = 0.0f64;
                for block in 0..10 {
                    if let Some(from) = slot.checked_sub(block) {
                        let value = v(from, n + 64 * (block % 2));
                        sum += value * f64::from(QMF_WINDOW[n + 64 * block]);
                    }
                }
                let got = f64::from(out[slot * 64 + n]) * SCALE_IN;
                assert!((got - sum).abs() < 2e-3, "{slot} {n}: {got} {sum}");
            }
        }
    }
}
