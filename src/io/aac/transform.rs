//! The transforms: a complex FFT, the inverse MDCT built on it, and the
//! windows a block is shaped with (ISO/IEC 14496-3, 4.6.11).

use std::f64::consts::PI;

/// Complex values, their real and their imaginary parts apart, so that
/// the passes over them are loops the compiler makes vectors of.
#[derive(Clone)]
pub struct Parts {
    pub re: Vec<f32>,
    pub im: Vec<f32>,
}

impl Parts {
    pub fn new(size: usize) -> Parts {
        Parts {
            re: vec![0.0; size],
            im: vec![0.0; size],
        }
    }
}

/// A complex FFT of a power-of-two size, forward (`exp(-2πi jk/n)`),
/// unscaled, in place.
pub struct Fft {
    size: usize,
    /// Where each input goes before the passes: its index bit-reversed.
    reversed: Vec<u16>,
    /// The twiddles of each pass after the first two, one after the
    /// other: the pass of half-size h (4, 8, ... n/2) takes
    /// `exp(-2πi k/(2h))` for k under h, from h - 4 on, so that it reads
    /// them in order.
    twiddles: Parts,
}

impl Fft {
    pub fn new(size: usize) -> Fft {
        debug_assert!(size.is_power_of_two() && (4..=1 << 16).contains(&size));
        let bits = size.trailing_zeros();
        let reversed = (0..size)
            .map(|index| ((index as u32).reverse_bits() >> (32 - bits)) as u16)
            .collect();
        let mut twiddles = Parts::new(0);
        let mut half = 4;
        while half < size {
            let stride = size / (2 * half);
            for index in 0..half {
                let angle = -2.0 * PI * (index * stride) as f64 / size as f64;
                twiddles.re.push(angle.cos() as f32);
                twiddles.im.push(angle.sin() as f32);
            }
            half *= 2;
        }
        Fft {
            size,
            reversed,
            twiddles,
        }
    }

    /// Transforms `input` into `output`, both of the transform's size.
    pub fn process(&self, input: &Parts, output: &mut Parts) {
        let size = self.size;
        let (Some(input_re), Some(input_im), Some(re), Some(im)) = (
            input.re.get(..size),
            input.im.get(..size),
            output.re.get_mut(..size),
            output.im.get_mut(..size),
        ) else {
            return;
        };
        // The first two passes at once, on inputs taken in bit-reversed
        // order: four points with no multiplication.
        let quads = re.chunks_exact_mut(4).zip(im.chunks_exact_mut(4));
        for ((quad_re, quad_im), places) in quads.zip(self.reversed.chunks_exact(4)) {
            let point = |at: usize| {
                let place = usize::from(places[at]);
                [input_re[place], input_im[place]]
            };
            let (first, second, third, fourth) = (point(0), point(1), point(2), point(3));
            let sum_low = [first[0] + second[0], first[1] + second[1]];
            let difference_low = [first[0] - second[0], first[1] - second[1]];
            let sum_high = [third[0] + fourth[0], third[1] + fourth[1]];
            let difference_high = [third[0] - fourth[0], third[1] - fourth[1]];
            // Times -i: (re, im) becomes (im, -re).
            quad_re.copy_from_slice(&[
                sum_low[0] + sum_high[0],
                difference_low[0] + difference_high[1],
                sum_low[0] - sum_high[0],
                difference_low[0] - difference_high[1],
            ]);
            quad_im.copy_from_slice(&[
                sum_low[1] + sum_high[1],
                difference_low[1] - difference_high[0],
                sum_low[1] - sum_high[1],
                difference_low[1] + difference_high[0],
            ]);
        }
        // The rest two at a time, each pair's values read and written
        // once, and the last alone where their number is odd.
        let mut half = 4;
        while 4 * half <= size {
            let (Some(near), Some(far)) = (self.pass(half), self.pass(2 * half)) else {
                return;
            };
            let blocks = re.chunks_exact_mut(4 * half);
            for (block_re, block_im) in blocks.zip(im.chunks_exact_mut(4 * half)) {
                let (first_re, second_re) = block_re.split_at_mut(2 * half);
                let (first_im, second_im) = block_im.split_at_mut(2 * half);
                two_passes([first_re, second_re], [first_im, second_im], near, far);
            }
            half *= 4;
        }
        if half < size {
            let Some(twiddles) = self.pass(half) else {
                return;
            };
            let (low_re, high_re) = re.split_at_mut(half);
            let (low_im, high_im) = im.split_at_mut(half);
            last_pass((low_re, low_im), (high_re, high_im), twiddles);
        }
    }

    /// The twiddles of the pass of half-size `half`.
    fn pass(&self, half: usize) -> Option<(&[f32], &[f32])> {
        let range = half - 4..2 * half - 4;
        let re = self.twiddles.re.get(range.clone())?;
        Some((re, self.twiddles.im.get(range)?))
    }
}

/// A value and another times a twiddle: their sum and their difference.
#[inline(always)]
fn butterfly(low: [f32; 2], high: [f32; 2], twiddle: [f32; 2]) -> [[f32; 2]; 2] {
    let real = high[0] * twiddle[0] - high[1] * twiddle[1];
    let imaginary = high[0] * twiddle[1] + high[1] * twiddle[0];
    [
        [low[0] + real, low[1] + imaginary],
        [low[0] - real, low[1] - imaginary],
    ]
}

/// One block of the pass whose twiddles are `near` and of the one after
/// it, with `far`: the block's halves of real and of imaginary parts.
#[inline]
fn two_passes(
    re: [&mut [f32]; 2],
    im: [&mut [f32]; 2],
    near: (&[f32], &[f32]),
    far: (&[f32], &[f32]),
) {
    let half = near.0.len();
    let [first_re, second_re] = re;
    let [first_im, second_im] = im;
    let (a_re, b_re) = first_re.split_at_mut(half);
    let (a_im, b_im) = first_im.split_at_mut(half);
    let (c_re, d_re) = second_re.split_at_mut(half);
    let (c_im, d_im) = second_im.split_at_mut(half);
    quarters(a_re, a_im, b_re, b_im, c_re, c_im, d_re, d_im, near, far);
}

/// The two passes over a block's quarters, all of one length.
// Each quarter an argument of its own: so the compiler knows that they
// lie apart, and need not find it out before every block.
#[allow(clippy::too_many_arguments)]
fn quarters(
    a_re: &mut [f32],
    a_im: &mut [f32],
    b_re: &mut [f32],
    b_im: &mut [f32],
    c_re: &mut [f32],
    c_im: &mut [f32],
    d_re: &mut [f32],
    d_im: &mut [f32],
    near: (&[f32], &[f32]),
    far: (&[f32], &[f32]),
) {
    let half = a_re.len();
    let (a_im, b_re, b_im) = (&mut a_im[..half], &mut b_re[..half], &mut b_im[..half]);
    let (c_re, c_im) = (&mut c_re[..half], &mut c_im[..half]);
    let (d_re, d_im) = (&mut d_re[..half], &mut d_im[..half]);
    let near = (&near.0[..half], &near.1[..half]);
    let further = (&far.0[half..2 * half], &far.1[half..2 * half]);
    let far = (&far.0[..half], &far.1[..half]);
    for at in 0..half {
        let twiddle = [near.0[at], near.1[at]];
        let [first, second] = butterfly([a_re[at], a_im[at]], [b_re[at], b_im[at]], twiddle);
        let [third, fourth] = butterfly([c_re[at], c_im[at]], [d_re[at], d_im[at]], twiddle);
        let [low, high] = butterfly(first, third, [far.0[at], far.1[at]]);
        [a_re[at], a_im[at]] = low;
        [c_re[at], c_im[at]] = high;
        let [low, high] = butterfly(second, fourth, [further.0[at], further.1[at]]);
        [b_re[at], b_im[at]] = low;
        [d_re[at], d_im[at]] = high;
    }
}

/// A pass whose block is the whole transform.
fn last_pass(
    low: (&mut [f32], &mut [f32]),
    high: (&mut [f32], &mut [f32]),
    twiddles: (&[f32], &[f32]),
) {
    let low = low.0.iter_mut().zip(low.1);
    let high = high.0.iter_mut().zip(high.1);
    let twiddles = twiddles.0.iter().zip(twiddles.1);
    for ((low, high), twiddle) in low.zip(high).zip(twiddles) {
        let [sum, difference] = butterfly(
            [*low.0, *low.1],
            [*high.0, *high.1],
            [*twiddle.0, *twiddle.1],
        );
        [*low.0, *low.1] = sum;
        [*high.0, *high.1] = difference;
    }
}

/// The inverse MDCT of `lines` coefficients into twice as many samples:
/// `y[n] = scale * sum X[k] cos(π/M (n + 1/2 + M/2)(k + 1/2))` with M
/// the number of lines.
pub struct Imdct {
    lines: usize,
    fft: Fft,
    /// `scale * exp(-iπ(4j + 1)/(4M))`, applied before the FFT.
    before: Parts,
    /// `exp(-iπ j/M)`, applied after it.
    after: Parts,
    folded: Parts,
    turned: Parts,
}

impl Imdct {
    pub fn new(lines: usize, scale: f64) -> Imdct {
        let half = lines / 2;
        let mut before = Parts::new(half);
        let mut after = Parts::new(half);
        for index in 0..half {
            let angle = -PI * (4 * index + 1) as f64 / (4 * lines) as f64;
            before.re[index] = (scale * angle.cos()) as f32;
            before.im[index] = (scale * angle.sin()) as f32;
            let angle = -PI * index as f64 / lines as f64;
            after.re[index] = angle.cos() as f32;
            after.im[index] = angle.sin() as f32;
        }
        Imdct {
            lines,
            fft: Fft::new(half),
            before,
            after,
            folded: Parts::new(half),
            turned: Parts::new(half),
        }
    }

    /// The middle half of the transform's output: `middle[m]` is
    /// `y[m + M/2]` for m under M. The outer quarters mirror it:
    /// `y[n] = -y[M - 1 - n]` in the first half and
    /// `y[n] = y[3M - 1 - n]` in the second.
    pub fn middle(&mut self, spectrum: &[f32], middle: &mut [f32]) {
        let lines = self.lines;
        let (Some(spectrum), Some(middle)) = (spectrum.get(..lines), middle.get_mut(..lines))
        else {
            return;
        };
        // Pairs from the front give the imaginary parts, pairs from the
        // back the real ones.
        let pairs = spectrum.chunks_exact(2).zip(spectrum.rchunks_exact(2));
        let folded = self.folded.re.iter_mut().zip(&mut self.folded.im);
        let twiddles = self.before.re.iter().zip(&self.before.im);
        for ((folded, twiddle), (front, back)) in folded.zip(twiddles).zip(pairs) {
            let real = back[1];
            let imaginary = -front[0];
            *folded.0 = real * twiddle.0 - imaginary * twiddle.1;
            *folded.1 = real * twiddle.1 + imaginary * twiddle.0;
        }
        self.fft.process(&self.folded, &mut self.turned);
        // The real parts go to the even places from the front, the
        // imaginary ones to the odd places from the back: the pair at
        // `index` takes the real part of `index` and the imaginary one
        // of its mirror.
        let real = self.turned.re.iter().zip(&self.turned.im);
        let real = real.zip(self.after.re.iter().zip(&self.after.im));
        for ((turned, twiddle), pair) in real.clone().zip(middle.chunks_exact_mut(2)) {
            pair[0] = turned.0 * twiddle.0 - turned.1 * twiddle.1;
        }
        for ((turned, twiddle), pair) in real.zip(middle.rchunks_exact_mut(2)) {
            pair[1] = turned.0 * twiddle.1 + turned.1 * twiddle.0;
        }
    }
}

/// The rising half of a sine window of `length` samples (its first
/// `length / 2`).
pub fn sine_window(length: usize) -> Vec<f32> {
    (0..length / 2)
        .map(|index| (PI / length as f64 * (index as f64 + 0.5)).sin() as f32)
        .collect()
}

/// The modified Bessel function of the first kind, order zero.
fn bessel(value: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let quarter = value * value / 4.0;
    for index in 1..60 {
        term *= quarter / (index * index) as f64;
        sum += term;
        if term < sum * 1e-18 {
            break;
        }
    }
    sum
}

/// The rising half of a Kaiser-Bessel derived window of `length`
/// samples with the given alpha (4 for long blocks, 6 for short).
pub fn kaiser_window(length: usize, alpha: f64) -> Vec<f32> {
    let half = length / 2;
    let kernel: Vec<f64> = (0..=half)
        .map(|index| {
            let position = 2.0 * index as f64 / half as f64 - 1.0;
            bessel(PI * alpha * (1.0 - position * position).max(0.0).sqrt())
        })
        .collect();
    let total: f64 = kernel.iter().sum();
    let mut running = 0.0;
    kernel
        .iter()
        .take(half)
        .map(|value| {
            running += value;
            (running / total).sqrt() as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(count: usize) -> Vec<f32> {
        let mut state = 0x1234_5678u32;
        (0..count)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 8) as f32 / (1 << 23) as f32 - 1.0
            })
            .collect()
    }

    #[test]
    fn the_fft_is_the_sum_it_stands_for() {
        for size in [4usize, 8, 16, 32, 64, 512] {
            let values = noise(2 * size);
            let mut input = Parts::new(size);
            for (index, pair) in values.chunks(2).enumerate() {
                input.re[index] = pair[0];
                input.im[index] = pair[1];
            }
            let mut output = Parts::new(size);
            Fft::new(size).process(&input, &mut output);
            for bin in [0, 1, size / 2 - 1, size - 1] {
                let mut real = 0.0f64;
                let mut imaginary = 0.0f64;
                for (index, value) in values.chunks(2).enumerate() {
                    let angle = -2.0 * PI * (index * bin) as f64 / size as f64;
                    real += f64::from(value[0]) * angle.cos() - f64::from(value[1]) * angle.sin();
                    imaginary +=
                        f64::from(value[0]) * angle.sin() + f64::from(value[1]) * angle.cos();
                }
                assert!(
                    (f64::from(output.re[bin]) - real).abs() < 1e-3,
                    "{size} {bin}"
                );
                assert!((f64::from(output.im[bin]) - imaginary).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn the_inverse_mdct_is_the_sum_it_stands_for() {
        for lines in [128usize, 1024] {
            let spectrum = noise(lines);
            let mut middle = vec![0.0f32; lines];
            Imdct::new(lines, 1.0).middle(&spectrum, &mut middle);
            for place in [0usize, 1, 17, lines / 2, lines - 1] {
                let sample = place + lines / 2;
                let mut sum = 0.0f64;
                for (line, value) in spectrum.iter().enumerate() {
                    let angle = PI / lines as f64
                        * (sample as f64 + 0.5 + lines as f64 / 2.0)
                        * (line as f64 + 0.5);
                    sum += f64::from(*value) * angle.cos();
                }
                assert!(
                    (f64::from(middle[place]) - sum).abs() < 2e-3,
                    "{lines} {place}: {} {sum}",
                    middle[place]
                );
            }
        }
    }

    #[test]
    fn the_windows_reconstruct() {
        // Princen-Bradley: a window's halves square to one together.
        for window in [
            sine_window(2048),
            kaiser_window(2048, 4.0),
            kaiser_window(256, 6.0),
        ] {
            let length = window.len();
            for index in 0..length {
                let pair = window[index] * window[index]
                    + window[length - 1 - index] * window[length - 1 - index];
                assert!((pair - 1.0).abs() < 1e-5);
            }
        }
    }
}
