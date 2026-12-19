//! The inverse lapped transform of CELT (RFC 6716, section 4.3.7): 120,
//! 240, 480 or 960 coefficients become twice as many samples, of which
//! only the middle is not zero, since the window overlaps its
//! neighbours by 120 samples whatever the length. Computed through a
//! complex Fourier transform of half the coefficients, whose sizes (60
//! to 480) are products of 2, 3 and 5.

use crate::io::opus::tables::CELT_WINDOW;

/// The samples two neighbouring blocks share.
pub const OVERLAP: usize = 120;

#[derive(Clone, Copy, Default)]
struct Complex {
    real: f32,
    imaginary: f32,
}

impl Complex {
    fn times(self, other: Complex) -> Complex {
        Complex {
            real: self.real * other.real - self.imaginary * other.imaginary,
            imaginary: self.real * other.imaginary + self.imaginary * other.real,
        }
    }

    fn plus(self, other: Complex) -> Complex {
        Complex {
            real: self.real + other.real,
            imaginary: self.imaginary + other.imaginary,
        }
    }

    fn minus(self, other: Complex) -> Complex {
        Complex {
            real: self.real - other.real,
            imaginary: self.imaginary - other.imaginary,
        }
    }
}

fn unit(turns: f64) -> Complex {
    let angle = -2.0 * std::f64::consts::PI * turns;
    Complex {
        real: angle.cos() as f32,
        imaginary: angle.sin() as f32,
    }
}

/// A forward Fourier transform of one size.
struct Fourier {
    size: usize,
    /// The radices the size is taken apart by, outermost first.
    factors: Vec<usize>,
    /// The size's roots of unity.
    roots: Vec<Complex>,
}

impl Fourier {
    fn new(size: usize) -> Fourier {
        let mut factors = Vec::new();
        let mut left = size;
        for radix in [4, 2, 3, 5] {
            while left % radix == 0 {
                factors.push(radix);
                left /= radix;
            }
        }
        // The small radices do the last, largest passes.
        factors.reverse();
        let roots = (0..size)
            .map(|index| unit(index as f64 / size as f64))
            .collect();
        Fourier {
            size,
            factors,
            roots,
        }
    }

    fn run(&self, input: &[Complex], output: &mut [Complex]) {
        self.pass(input, 0, 1, output, &self.factors);
    }

    /// The transform of every `stride`-th input from `first`, into
    /// `output`, whose length says how many.
    fn pass(
        &self,
        input: &[Complex],
        first: usize,
        stride: usize,
        output: &mut [Complex],
        factors: &[usize],
    ) {
        let count = output.len();
        let Some((radix, rest)) = factors.split_first() else {
            if let Some(slot) = output.first_mut() {
                *slot = input[first];
            }
            return;
        };
        let radix = *radix;
        let part = count / radix;
        if part == 1 {
            for (index, slot) in output.iter_mut().enumerate() {
                *slot = input[first + index * stride];
            }
        } else {
            for (index, chunk) in output.chunks_exact_mut(part).enumerate() {
                self.pass(input, first + index * stride, stride * radix, chunk, rest);
            }
        }
        let step = self.size / count;
        match radix {
            2 => self.radix2(output, part, step),
            4 => self.radix4(output, part, step),
            _ => self.radix_any(output, radix, part, step),
        }
    }

    fn radix2(&self, output: &mut [Complex], part: usize, step: usize) {
        let (low, high) = output.split_at_mut(part);
        for index in 0..part {
            let turned = high[index].times(self.roots[index * step]);
            high[index] = low[index].minus(turned);
            low[index] = low[index].plus(turned);
        }
    }

    fn radix4(&self, output: &mut [Complex], part: usize, step: usize) {
        let (first, rest) = output.split_at_mut(part);
        let (second, rest) = rest.split_at_mut(part);
        let (third, fourth) = rest.split_at_mut(part);
        for index in 0..part {
            let one = second[index].times(self.roots[index * step]);
            let two = third[index].times(self.roots[2 * index * step]);
            let three = fourth[index].times(self.roots[3 * index * step]);
            let even_sum = first[index].plus(two);
            let even_difference = first[index].minus(two);
            let odd_sum = one.plus(three);
            let odd_difference = one.minus(three);
            // Times -i: a quarter turn forward.
            let turned = Complex {
                real: odd_difference.imaginary,
                imaginary: -odd_difference.real,
            };
            first[index] = even_sum.plus(odd_sum);
            third[index] = even_sum.minus(odd_sum);
            second[index] = even_difference.plus(turned);
            fourth[index] = even_difference.minus(turned);
        }
    }

    fn radix_any(&self, output: &mut [Complex], radix: usize, part: usize, step: usize) {
        let mut column = [Complex::default(); 5];
        let count = output.len();
        for index in 0..part {
            for (branch, slot) in column.iter_mut().enumerate().take(radix) {
                *slot = output[branch * part + index];
            }
            for target in 0..radix {
                let position = target * part + index;
                let mut sum = column[0];
                let mut turn = 0;
                for value in column.iter().take(radix).skip(1) {
                    turn += position * step;
                    if turn >= self.size {
                        turn %= self.size;
                    }
                    sum = sum.plus(value.times(self.roots[turn]));
                }
                let _ = count;
                output[position] = sum;
            }
        }
    }
}

/// The inverse transform of one block length.
struct Plan {
    coefficients: usize,
    fourier: Fourier,
    before: Vec<Complex>,
    after: Vec<Complex>,
}

impl Plan {
    fn new(coefficients: usize) -> Plan {
        let half = coefficients / 2;
        let length = coefficients as f64;
        let before = (0..half)
            .map(|index| unit((4 * index + 1) as f64 / (8.0 * length)))
            .collect();
        let after = (0..half)
            .map(|index| unit(index as f64 / (2.0 * length)))
            .collect();
        Plan {
            coefficients,
            fourier: Fourier::new(half),
            before,
            after,
        }
    }
}

/// The inverse transforms of the four block lengths.
pub struct Mdct {
    plans: [Plan; 4],
    folded: Vec<Complex>,
    spectrum: Vec<Complex>,
    /// The middle of a block's samples, before the window: the rest
    /// mirrors it.
    middle: Vec<f32>,
}

impl Default for Mdct {
    fn default() -> Mdct {
        Mdct::new()
    }
}

impl Mdct {
    pub fn new() -> Mdct {
        Mdct {
            plans: [
                Plan::new(120),
                Plan::new(240),
                Plan::new(480),
                Plan::new(960),
            ],
            folded: vec![Complex::default(); 480],
            spectrum: vec![Complex::default(); 480],
            middle: vec![0.0; 960],
        }
    }

    /// Adds to `output` the windowed samples of the block whose
    /// coefficients are every `stride`-th of `input` from `first`:
    /// `120 << size_shift` of them, giving that many samples and 120
    /// more.
    pub fn backward(
        &mut self,
        size_shift: usize,
        input: &[f32],
        first: usize,
        stride: usize,
        output: &mut [f32],
    ) {
        let plan = &self.plans[size_shift.min(3)];
        let count = plan.coefficients;
        let half = count / 2;
        let last = first + (count - 1) * stride;
        if last >= input.len() || output.len() < count + OVERLAP {
            return;
        }
        for index in 0..half {
            let value = Complex {
                real: input[first + (count - 1 - 2 * index) * stride],
                imaginary: -input[first + 2 * index * stride],
            };
            self.folded[index] = value.times(plan.before[index]);
        }
        plan.fourier
            .run(&self.folded[..half], &mut self.spectrum[..half]);
        for index in 0..half {
            let value = self.spectrum[index].times(plan.after[index]);
            self.middle[2 * index] = value.real;
            self.middle[count - 1 - 2 * index] = value.imaginary;
        }
        // The samples from a quarter to three quarters of the way are
        // `middle`; before and after, its mirror images. The window
        // is zero outside the block's middle and its two overlaps.
        let lead = (count - OVERLAP) / 2;
        let middle = &self.middle[..count];
        for index in 0..OVERLAP {
            let at = lead + index;
            let sample = if at < half {
                -middle[half - 1 - at]
            } else {
                middle[at - half]
            };
            output[index] += sample * CELT_WINDOW[index];
        }
        for (index, target) in output.iter_mut().enumerate().take(count).skip(OVERLAP) {
            let at = lead + index;
            let sample = if at < half {
                -middle[half - 1 - at]
            } else if at < half + count {
                middle[at - half]
            } else {
                middle[2 * count + half - 1 - at]
            };
            *target += sample;
        }
        for index in 0..OVERLAP {
            let at = lead + count + index;
            let sample = if at < half + count {
                middle[at - half]
            } else {
                middle[2 * count + half - 1 - at]
            };
            output[count + index] += sample * CELT_WINDOW[OVERLAP - 1 - index];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(input: &[f32]) -> Vec<f64> {
        let count = input.len();
        let mut output = vec![0f64; 2 * count];
        for (time, slot) in output.iter_mut().enumerate() {
            let mut sum = 0f64;
            for (frequency, value) in input.iter().enumerate() {
                let phase = std::f64::consts::PI / count as f64
                    * (time as f64 + 0.5 + count as f64 / 2.0)
                    * (frequency as f64 + 0.5);
                sum += f64::from(*value) * phase.cos();
            }
            *slot = sum;
        }
        output
    }

    #[test]
    fn the_fast_transform_is_the_definition_windowed() {
        let mut mdct = Mdct::new();
        let mut seed = 12345u32;
        for size_shift in 0..4 {
            let count = 120usize << size_shift;
            let input: Vec<f32> = (0..count)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 8) as f32 / (1 << 23) as f32 - 1.0
                })
                .collect();
            let expected = direct(&input);
            let mut output = vec![0f32; count + OVERLAP];
            mdct.backward(size_shift, &input, 0, 1, &mut output);
            let lead = (count - OVERLAP) / 2;
            for (index, sample) in output.iter().enumerate() {
                let window = if index < OVERLAP {
                    CELT_WINDOW[index]
                } else if index < count {
                    1.0
                } else {
                    CELT_WINDOW[OVERLAP - 1 - (index - count)]
                };
                let wanted = expected[lead + index] * f64::from(window);
                let error = (f64::from(*sample) - wanted).abs();
                assert!(error < 2e-3, "size {count} sample {index}: {error}");
            }
        }
    }
}
