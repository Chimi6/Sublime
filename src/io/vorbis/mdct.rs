//! The inverse modified discrete cosine transform that turns a block's
//! spectrum back into samples:
//!
//! ```text
//! y[i] = sum over k < n/2 of X[k] cos(2 pi / n (i + 1/2 + n/4) (k + 1/2))
//! ```
//!
//! for `i` in `0..n`, with no scale. The first half of `y` is odd about
//! its middle and the second half even, so a quarter of the values tell
//! the rest; they come out of one complex transform of `n/4` points:
//! with `Z[q] = X[2q] - j X[n/2 - 1 - 2q]`,
//!
//! ```text
//! W[p] = e^(j (2 pi p / n + pi / 4 + pi / 2n))
//!        sum over q < n/4 of Z[q] (-1)^q e^(j 2 pi q / n) e^(j 2 pi p q / (n/4))
//! y[2p] = Re W[p]        y[n/2 + 2p] = -Im W[p]
//! ```
//!
//! and `y[n/2 - 1 - i] = -y[i]`, `y[n - 1 - i] = y[n/2 + i]`.

use std::f64::consts::PI;

/// The transform for one block size.
pub struct Imdct {
    /// A quarter of the block size: the points of the complex transform.
    points: usize,
    /// Where each input point goes so the transform can run in place.
    reversed: Vec<u16>,
    pre_real: Vec<f32>,
    pre_imaginary: Vec<f32>,
    post_real: Vec<f32>,
    post_imaginary: Vec<f32>,
    /// The rotations of every stage, one stage after another: a stage
    /// that joins halves of `half` points has its `half` rotations at
    /// `half..2 * half`.
    turn_real: Vec<f32>,
    turn_imaginary: Vec<f32>,
    real: Vec<f32>,
    imaginary: Vec<f32>,
}

impl Imdct {
    /// For blocks of `size` samples: a power of two from 64 to 8192.
    pub fn new(size: usize) -> Imdct {
        debug_assert!(size.is_power_of_two() && (64..=8192).contains(&size));
        let points = size / 4;
        let bits = points.trailing_zeros();
        let reversed = (0..points)
            .map(|index| ((index as u32).reverse_bits() >> (32 - bits)) as u16)
            .collect();
        let whole = size as f64;
        let mut pre_real = Vec::with_capacity(points);
        let mut pre_imaginary = Vec::with_capacity(points);
        let mut post_real = Vec::with_capacity(points);
        let mut post_imaginary = Vec::with_capacity(points);
        for index in 0..points {
            let sign = if index % 2 == 0 { 1.0 } else { -1.0 };
            let before = 2.0 * PI * index as f64 / whole;
            pre_real.push((sign * before.cos()) as f32);
            pre_imaginary.push((sign * before.sin()) as f32);
            let after = before + PI / 4.0 + PI / (2.0 * whole);
            post_real.push(after.cos() as f32);
            post_imaginary.push(after.sin() as f32);
        }
        let mut turn_real = vec![0f32; points];
        let mut turn_imaginary = vec![0f32; points];
        let mut half = 1;
        while half < points {
            for index in 0..half {
                let angle = PI * index as f64 / half as f64;
                turn_real[half + index] = angle.cos() as f32;
                turn_imaginary[half + index] = angle.sin() as f32;
            }
            half *= 2;
        }
        Imdct {
            points,
            reversed,
            pre_real,
            pre_imaginary,
            post_real,
            post_imaginary,
            turn_real,
            turn_imaginary,
            real: vec![0f32; points],
            imaginary: vec![0f32; points],
        }
    }

    /// The block's samples from its `spectrum` (half the block size):
    /// the first half of them into `left`, the second into `right`,
    /// before any window.
    pub fn inverse(&mut self, spectrum: &[f32], left: &mut [f32], right: &mut [f32]) {
        let points = self.points;
        let half = points * 2;
        let (Some(spectrum), Some(left), Some(right)) = (
            spectrum.get(..half),
            left.get_mut(..half),
            right.get_mut(..half),
        ) else {
            return;
        };
        for index in 0..points {
            let even = spectrum[2 * index];
            let odd = -spectrum[half - 1 - 2 * index];
            let turn_real = self.pre_real[index];
            let turn_imaginary = self.pre_imaginary[index];
            let place = usize::from(self.reversed[index]);
            self.real[place] = even * turn_real - odd * turn_imaginary;
            self.imaginary[place] = even * turn_imaginary + odd * turn_real;
        }
        transform(
            &mut self.real,
            &mut self.imaginary,
            &self.turn_real,
            &self.turn_imaginary,
        );
        for index in 0..points {
            let real = self.real[index];
            let imaginary = self.imaginary[index];
            let turn_real = self.post_real[index];
            let turn_imaginary = self.post_imaginary[index];
            let first = real * turn_real - imaginary * turn_imaginary;
            let second = -(real * turn_imaginary + imaginary * turn_real);
            left[2 * index] = first;
            left[half - 1 - 2 * index] = -first;
            right[2 * index] = second;
            right[half - 1 - 2 * index] = second;
        }
    }
}

/// The discrete Fourier transform with the positive exponent, without
/// scale, in place, of points given in bit-reversed order. At least
/// four points, a power of two.
fn transform(real: &mut [f32], imaginary: &mut [f32], turn_real: &[f32], turn_imaginary: &[f32]) {
    let points = real.len();
    // The first two stages turn by nothing and by a quarter: no
    // multiplications.
    for (real, imaginary) in real.chunks_exact_mut(4).zip(imaginary.chunks_exact_mut(4)) {
        let sum_real = real[0] + real[1];
        let sum_imaginary = imaginary[0] + imaginary[1];
        let difference_real = real[0] - real[1];
        let difference_imaginary = imaginary[0] - imaginary[1];
        let far_sum_real = real[2] + real[3];
        let far_sum_imaginary = imaginary[2] + imaginary[3];
        // The far difference times j.
        let far_turned_real = imaginary[3] - imaginary[2];
        let far_turned_imaginary = real[2] - real[3];
        real[0] = sum_real + far_sum_real;
        imaginary[0] = sum_imaginary + far_sum_imaginary;
        real[2] = sum_real - far_sum_real;
        imaginary[2] = sum_imaginary - far_sum_imaginary;
        real[1] = difference_real + far_turned_real;
        imaginary[1] = difference_imaginary + far_turned_imaginary;
        real[3] = difference_real - far_turned_real;
        imaginary[3] = difference_imaginary - far_turned_imaginary;
    }
    let mut half = 4;
    while half < points {
        let turns_real = &turn_real[half..2 * half];
        let turns_imaginary = &turn_imaginary[half..2 * half];
        let blocks = real
            .chunks_exact_mut(2 * half)
            .zip(imaginary.chunks_exact_mut(2 * half));
        for (real, imaginary) in blocks {
            let (low_real, high_real) = real.split_at_mut(half);
            let (low_imaginary, high_imaginary) = imaginary.split_at_mut(half);
            for index in 0..half {
                let turned_real = high_real[index] * turns_real[index]
                    - high_imaginary[index] * turns_imaginary[index];
                let turned_imaginary = high_real[index] * turns_imaginary[index]
                    + high_imaginary[index] * turns_real[index];
                high_real[index] = low_real[index] - turned_real;
                high_imaginary[index] = low_imaginary[index] - turned_imaginary;
                low_real[index] += turned_real;
                low_imaginary[index] += turned_imaginary;
            }
        }
        half *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The definition, term by term.
    fn slow(spectrum: &[f32]) -> Vec<f64> {
        let size = spectrum.len() * 2;
        let mut samples = Vec::with_capacity(size);
        for index in 0..size {
            let mut sum = 0f64;
            for (bin, value) in spectrum.iter().enumerate() {
                let phase = 2.0 * PI / size as f64
                    * (index as f64 + 0.5 + size as f64 / 4.0)
                    * (bin as f64 + 0.5);
                sum += f64::from(*value) * phase.cos();
            }
            samples.push(sum);
        }
        samples
    }

    #[test]
    fn the_fast_transform_is_the_definition() {
        let mut state = 0x2545_F491u32;
        for size in [64usize, 128, 256, 1024, 2048] {
            let spectrum: Vec<f32> = (0..size / 2)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 8) as f32 / (1 << 23) as f32 - 1.0
                })
                .collect();
            let expected = slow(&spectrum);
            let mut left = vec![0f32; size / 2];
            let mut right = vec![0f32; size / 2];
            let mut imdct = Imdct::new(size);
            imdct.inverse(&spectrum, &mut left, &mut right);
            let ours = left.iter().chain(right.iter());
            for (index, (ours, expected)) in ours.zip(expected.iter()).enumerate() {
                let error = (f64::from(*ours) - expected).abs();
                assert!(
                    error < 2e-4,
                    "size {size} sample {index}: {ours} for {expected}"
                );
            }
        }
    }
}
