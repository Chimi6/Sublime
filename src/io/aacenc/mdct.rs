//! The forward transform: the MDCT of a long block (2048 samples to
//! 1024 lines) and of a short one (256 to 128), each through a complex
//! FFT of a quarter of its length, and the sine window a block is
//! shaped with (ISO/IEC 14496-3, 4.6.11; the encoder never chooses the
//! Kaiser-Bessel derived shape, which measured no better).
//!
//! A line here is `2 sum x[n] w[n] cos(2π/N (n + n0)(k + 1/2))` over
//! the block's N samples, n0 = N/4 + 1/2: the scale at which the
//! standard's inverse transform (2/N times the sum, windowed and
//! overlapped) gives the samples back, so a decoder's output has the
//! input's scale.

use std::f64::consts::PI;

/// A complex FFT of a power-of-two size, forward, unscaled, in place on
/// pairs of (real, imaginary).
struct Fft {
    reversed: Vec<u16>,
    /// `exp(-2πi k/n)` for k under n/2.
    twiddles: Vec<[f32; 2]>,
}

impl Fft {
    fn new(size: usize) -> Fft {
        let bits = size.trailing_zeros();
        let reversed = (0..size)
            .map(|index| ((index as u32).reverse_bits() >> (32 - bits)) as u16)
            .collect();
        let twiddles = (0..size / 2)
            .map(|index| {
                let angle = -2.0 * PI * index as f64 / size as f64;
                [angle.cos() as f32, angle.sin() as f32]
            })
            .collect();
        Fft { reversed, twiddles }
    }

    /// Transforms `data` in place; its length is the transform's size.
    fn process(&self, data: &mut [[f32; 2]]) {
        let size = self.reversed.len();
        if data.len() != size {
            return;
        }
        for (index, reversed) in self.reversed.iter().enumerate() {
            let other = usize::from(*reversed);

            if other > index {
                data.swap(index, other);
            }
        }
        // The first pass: pairs, with no multiplication.
        for pair in data.chunks_exact_mut(2) {
            let first = pair[0];
            let second = pair[1];
            pair[0] = [first[0] + second[0], first[1] + second[1]];
            pair[1] = [first[0] - second[0], first[1] - second[1]];
        }
        let mut half = 2;
        while half < size {
            let stride = size / (2 * half);
            for block in data.chunks_exact_mut(2 * half) {
                let (low, high) = block.split_at_mut(half);
                for (index, (low, high)) in low.iter_mut().zip(high.iter_mut()).enumerate() {
                    let twiddle = self.twiddles[index * stride];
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

/// The MDCT of one block length.
pub struct Mdct {
    /// The block's length in samples (twice the lines).
    length: usize,
    fft: Fft,
    /// The rotations before and after the FFT, a quarter of the length
    /// each.
    before: Vec<[f32; 2]>,
    after: Vec<[f32; 2]>,
    folded: Vec<f32>,
    work: Vec<[f32; 2]>,
}

impl Mdct {
    pub fn new(length: usize) -> Mdct {
        let lines = length / 2;
        let quarter = length / 4;
        // exp(-iπ (index + offset) / lines), times `scale`.
        let rotation = |index: usize, offset: f64, scale: f64| {
            let angle = -PI * (index as f64 + offset) / lines as f64;
            [(scale * angle.cos()) as f32, (scale * angle.sin()) as f32]
        };
        Mdct {
            length,
            fft: Fft::new(quarter),
            before: (0..quarter)
                .map(|index| rotation(index, 0.0, 1.0))
                .collect(),
            after: (0..quarter)
                .map(|index| rotation(index, 0.25, 2.0))
                .collect(),
            folded: vec![0.0; lines],
            work: vec![[0.0; 2]; quarter],
        }
    }

    /// Transforms `samples` (the block, already windowed) into `lines`,
    /// half as many.
    pub fn forward(&mut self, samples: &[f32], lines: &mut [f32]) {
        let length = self.length;
        let half = length / 2;
        let quarter = length / 4;
        if samples.len() < length || lines.len() < half {
            return;
        }
        // Fold the block into half its length: the MDCT is then the
        // DCT-IV of the result.
        let three_quarters = 3 * quarter;
        for index in 0..quarter {
            self.folded[index] =
                -samples[three_quarters - 1 - index] - samples[three_quarters + index];
        }
        for index in quarter..half {
            self.folded[index] = samples[index - quarter] - samples[three_quarters - 1 - index];
        }
        // The DCT-IV through a complex FFT of half its length.
        for (index, slot) in self.work.iter_mut().enumerate() {
            let real = self.folded[2 * index];
            let imaginary = self.folded[half - 1 - 2 * index];
            let turn = self.before[index];
            *slot = [
                real * turn[0] - imaginary * turn[1],
                real * turn[1] + imaginary * turn[0],
            ];
        }
        self.fft.process(&mut self.work);
        for (index, value) in self.work.iter().enumerate() {
            let turn = self.after[index];
            let real = value[0] * turn[0] - value[1] * turn[1];
            let imaginary = value[0] * turn[1] + value[1] * turn[0];
            lines[2 * index] = real;
            lines[half - 1 - 2 * index] = -imaginary;
        }
    }
}

/// The rising half of a sine window of `length` samples: `length / 2`
/// values.
pub fn sine_window(length: usize) -> Vec<f32> {
    (0..length / 2)
        .map(|index| (PI / length as f64 * (index as f64 + 0.5)).sin() as f32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(samples: &[f32]) -> Vec<f64> {
        let length = samples.len();
        let origin = length as f64 / 4.0 + 0.5;
        (0..length / 2)
            .map(|line| {
                samples
                    .iter()
                    .enumerate()
                    .map(|(index, sample)| {
                        let angle = 2.0 * PI / length as f64
                            * (index as f64 + origin)
                            * (line as f64 + 0.5);
                        f64::from(*sample) * angle.cos()
                    })
                    .sum::<f64>()
                    * 2.0
            })
            .collect()
    }

    #[test]
    fn the_fast_transform_is_the_definition() {
        for length in [256usize, 2048] {
            let mut seed = 7u32;
            let samples: Vec<f32> = (0..length)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
                })
                .collect();
            let mut mdct = Mdct::new(length);
            let mut lines = vec![0.0f32; length / 2];
            mdct.forward(&samples, &mut lines);
            let expected = direct(&samples);
            for (fast, slow) in lines.iter().zip(&expected) {
                assert!(
                    (f64::from(*fast) - slow).abs() < 1e-3 * (1.0 + slow.abs()),
                    "{fast} against {slow}"
                );
            }
        }
    }

    #[test]
    fn windows_meet_the_power_complementary_condition() {
        for window in [sine_window(2048), sine_window(256)] {
            let half = window.len();
            for index in 0..half {
                let rising = window[index];
                let falling = window[half - 1 - index];
                assert!((rising * rising + falling * falling - 1.0).abs() < 1e-5);
            }
        }
    }
}
