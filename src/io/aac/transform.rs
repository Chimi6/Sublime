//! The transforms: a complex FFT, the inverse MDCT built on it, and the
//! windows a block is shaped with (ISO/IEC 14496-3, 4.6.11).

use std::f64::consts::PI;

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
    twiddles: Vec<[f32; 2]>,
}

impl Fft {
    pub fn new(size: usize) -> Fft {
        debug_assert!(size.is_power_of_two() && (4..=1 << 16).contains(&size));
        let bits = size.trailing_zeros();
        let reversed = (0..size)
            .map(|index| ((index as u32).reverse_bits() >> (32 - bits)) as u16)
            .collect();
        let whole: Vec<[f32; 2]> = (0..size / 2)
            .map(|index| {
                let angle = -2.0 * PI * index as f64 / size as f64;
                [angle.cos() as f32, angle.sin() as f32]
            })
            .collect();
        let mut twiddles = Vec::with_capacity(size);
        let mut half = 4;
        while half < size {
            let stride = size / (2 * half);
            twiddles.extend((0..half).map(|index| whole[index * stride]));
            half *= 2;
        }
        Fft {
            size,
            reversed,
            twiddles,
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// Transforms `input` into `output`, both of the transform's size.
    pub fn process(&self, input: &[[f32; 2]], output: &mut [[f32; 2]]) {
        let size = self.size;
        if input.len() < size || output.len() < size {
            return;
        }
        let output = &mut output[..size];
        // The first two passes at once, on inputs taken in bit-reversed
        // order: four points with no multiplication.
        for (quad, places) in output
            .chunks_exact_mut(4)
            .zip(self.reversed.chunks_exact(4))
        {
            let first = input[usize::from(places[0])];
            let second = input[usize::from(places[1])];
            let third = input[usize::from(places[2])];
            let fourth = input[usize::from(places[3])];
            let sum_low = [first[0] + second[0], first[1] + second[1]];
            let difference_low = [first[0] - second[0], first[1] - second[1]];
            let sum_high = [third[0] + fourth[0], third[1] + fourth[1]];
            let difference_high = [third[0] - fourth[0], third[1] - fourth[1]];
            quad[0] = [sum_low[0] + sum_high[0], sum_low[1] + sum_high[1]];
            quad[2] = [sum_low[0] - sum_high[0], sum_low[1] - sum_high[1]];
            // Times -i: (re, im) becomes (im, -re).
            quad[1] = [
                difference_low[0] + difference_high[1],
                difference_low[1] - difference_high[0],
            ];
            quad[3] = [
                difference_low[0] - difference_high[1],
                difference_low[1] + difference_high[0],
            ];
        }
        let mut half = 4;
        while half < size {
            let Some(twiddles) = self.twiddles.get(half - 4..2 * half - 4) else {
                return;
            };
            for block in output.chunks_exact_mut(2 * half) {
                let (low, high) = block.split_at_mut(half);
                for ((low, high), twiddle) in low.iter_mut().zip(high.iter_mut()).zip(twiddles) {
                    let real = high[0] * twiddle[0] - high[1] * twiddle[1];
                    let imaginary = high[0] * twiddle[1] + high[1] * twiddle[0];
                    *high = [low[0] - real, low[1] - imaginary];
                    *low = [low[0] + real, low[1] + imaginary];
                }
            }
            half *= 2;
        }
    }
}

/// The inverse MDCT of `lines` coefficients into twice as many samples:
/// `y[n] = scale * sum X[k] cos(π/M (n + 1/2 + M/2)(k + 1/2))` with M
/// the number of lines.
pub struct Imdct {
    lines: usize,
    fft: Fft,
    /// `scale * exp(-iπ(4j + 1)/(4M))`, applied before the FFT.
    before: Vec<[f32; 2]>,
    /// `exp(-iπ j/M)`, applied after it.
    after: Vec<[f32; 2]>,
    folded: Vec<[f32; 2]>,
    turned: Vec<[f32; 2]>,
}

impl Imdct {
    pub fn new(lines: usize, scale: f64) -> Imdct {
        let half = lines / 2;
        let before = (0..half)
            .map(|index| {
                let angle = -PI * (4 * index + 1) as f64 / (4 * lines) as f64;
                [(scale * angle.cos()) as f32, (scale * angle.sin()) as f32]
            })
            .collect();
        let after = (0..half)
            .map(|index| {
                let angle = -PI * index as f64 / lines as f64;
                [angle.cos() as f32, angle.sin() as f32]
            })
            .collect();
        Imdct {
            lines,
            fft: Fft::new(half),
            before,
            after,
            folded: vec![[0.0; 2]; half],
            turned: vec![[0.0; 2]; half],
        }
    }

    /// The middle half of the transform's output: `middle[m]` is
    /// `y[m + M/2]` for m under M. The outer quarters mirror it:
    /// `y[n] = -y[M - 1 - n]` in the first half and
    /// `y[n] = y[3M - 1 - n]` in the second.
    pub fn middle(&mut self, spectrum: &[f32], middle: &mut [f32]) {
        let lines = self.lines;
        if spectrum.len() < lines || middle.len() < lines {
            return;
        }
        let half = lines / 2;
        for (index, (folded, twiddle)) in self.folded.iter_mut().zip(&self.before).enumerate() {
            let real = spectrum[lines - 1 - 2 * index];
            let imaginary = -spectrum[2 * index];
            *folded = [
                real * twiddle[0] - imaginary * twiddle[1],
                real * twiddle[1] + imaginary * twiddle[0],
            ];
        }
        self.fft.process(&self.folded, &mut self.turned);
        for (index, (turned, twiddle)) in self.turned.iter().zip(&self.after).enumerate() {
            let real = turned[0] * twiddle[0] - turned[1] * twiddle[1];
            let imaginary = turned[0] * twiddle[1] + turned[1] * twiddle[0];
            middle[2 * index] = real;
            middle[lines - 1 - 2 * index] = imaginary;
        }
        debug_assert_eq!(half * 2, lines);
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
        for size in [4usize, 8, 64, 512] {
            let values = noise(2 * size);
            let input: Vec<[f32; 2]> = values.chunks(2).map(|pair| [pair[0], pair[1]]).collect();
            let mut output = vec![[0.0f32; 2]; size];
            Fft::new(size).process(&input, &mut output);
            for bin in [0, 1, size / 2 - 1, size - 1] {
                let mut real = 0.0f64;
                let mut imaginary = 0.0f64;
                for (index, value) in input.iter().enumerate() {
                    let angle = -2.0 * PI * (index * bin) as f64 / size as f64;
                    real += f64::from(value[0]) * angle.cos() - f64::from(value[1]) * angle.sin();
                    imaginary +=
                        f64::from(value[0]) * angle.sin() + f64::from(value[1]) * angle.cos();
                }
                assert!(
                    (f64::from(output[bin][0]) - real).abs() < 1e-3,
                    "{size} {bin}"
                );
                assert!((f64::from(output[bin][1]) - imaginary).abs() < 1e-3);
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
