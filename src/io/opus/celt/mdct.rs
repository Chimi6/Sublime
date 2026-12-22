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

/// `value` turned by `root`, the root of column `index`: the first
/// column's are all one, and take no multiplication.
#[inline(always)]
fn turn(value: Complex, index: usize, root: Complex) -> Complex {
    if index == 0 { value } else { value.times(root) }
}

/// A forward Fourier transform of one size.
struct Fourier {
    /// The radices the size is taken apart by, outermost first.
    factors: Vec<usize>,
    /// The turns of each pass, outermost first: for each of the pass's
    /// `part` columns, the `radix - 1` roots its rows after the first
    /// are turned by, so that a pass reads them in order.
    turns: Vec<Vec<Complex>>,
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
        let roots: Vec<Complex> = (0..size)
            .map(|index| unit(index as f64 / size as f64))
            .collect();
        let mut turns = Vec::with_capacity(factors.len());
        let mut count = size;
        for radix in &factors {
            let part = count / radix;
            let step = size / count;
            let mut pass = Vec::with_capacity(part * (radix - 1));
            for index in 0..part {
                for row in 1..*radix {
                    pass.push(roots[row * index * step]);
                }
            }
            turns.push(pass);
            count = part;
        }
        Fourier { factors, turns }
    }

    fn run(&self, input: &[Complex], output: &mut [Complex]) {
        self.pass(input, 0, 1, output, 0);
    }

    /// The transform of every `stride`-th input from `first`, into
    /// `output`, whose length says how many: the pass of `depth` and
    /// those under it.
    fn pass(
        &self,
        input: &[Complex],
        first: usize,
        stride: usize,
        output: &mut [Complex],
        depth: usize,
    ) {
        let count = output.len();
        let Some(radix) = self.factors.get(depth).copied() else {
            if let Some(slot) = output.first_mut() {
                *slot = input.get(first).copied().unwrap_or_default();
            }
            return;
        };
        let rest = &self.factors[depth + 1..];
        let part = count / radix;
        if rest == [4] && part == 4 {
            // The last pass at once, four inputs a chunk with no turns:
            // what a pass of its own would do, without the calls.
            for (index, chunk) in output.chunks_exact_mut(4).enumerate() {
                let start = first + index * stride;
                let step = stride * radix;
                let at =
                    |place: usize| input.get(start + place * step).copied().unwrap_or_default();
                let quad = Fourier::four(at(0), at(1), at(2), at(3));
                chunk.copy_from_slice(&quad);
            }
        } else if part == 1 {
            for (index, slot) in output.iter_mut().enumerate() {
                *slot = input
                    .get(first + index * stride)
                    .copied()
                    .unwrap_or_default();
            }
        } else {
            for (index, chunk) in output.chunks_exact_mut(part).enumerate() {
                self.pass(
                    input,
                    first + index * stride,
                    stride * radix,
                    chunk,
                    depth + 1,
                );
            }
        }
        let turns = &self.turns[depth];
        if turns.len() != part * (radix - 1) {
            return;
        }
        match radix {
            2 => Fourier::radix2(output, part, turns),
            3 => Fourier::radix3(output, part, turns),
            4 => Fourier::radix4(output, part, turns),
            _ => Fourier::radix5(output, part, turns),
        }
    }

    fn radix2(output: &mut [Complex], part: usize, turns: &[Complex]) {
        let (low, high) = output.split_at_mut(part);
        for index in 0..part {
            let turned = turn(high[index], index, turns[index]);
            high[index] = low[index].minus(turned);
            low[index] = low[index].plus(turned);
        }
    }

    /// A four-point transform with no turns.
    #[inline(always)]
    fn four(first: Complex, one: Complex, two: Complex, three: Complex) -> [Complex; 4] {
        let even_sum = first.plus(two);
        let even_difference = first.minus(two);
        let odd_sum = one.plus(three);
        let odd_difference = one.minus(three);
        let turned = Complex {
            real: odd_difference.imaginary,
            imaginary: -odd_difference.real,
        };
        [
            even_sum.plus(odd_sum),
            even_difference.plus(turned),
            even_sum.minus(odd_sum),
            even_difference.minus(turned),
        ]
    }

    fn radix4(output: &mut [Complex], part: usize, turns: &[Complex]) {
        let (first, rest) = output.split_at_mut(part);
        let (second, rest) = rest.split_at_mut(part);
        let (third, fourth) = rest.split_at_mut(part);
        for (index, roots) in turns.chunks_exact(3).enumerate().take(part) {
            let one = turn(second[index], index, roots[0]);
            let two = turn(third[index], index, roots[1]);
            let three = turn(fourth[index], index, roots[2]);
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

    fn radix3(output: &mut [Complex], part: usize, turns: &[Complex]) {
        // e^(-2 pi i / 3) = -1/2 - i sqrt(3)/2.
        const SINE: f32 = 0.866_025_4;
        let (first, rest) = output.split_at_mut(part);
        let (second, third) = rest.split_at_mut(part);
        for (index, roots) in turns.chunks_exact(2).enumerate().take(part) {
            let one = turn(second[index], index, roots[0]);
            let two = turn(third[index], index, roots[1]);
            let sum = one.plus(two);
            let difference = one.minus(two);
            let base = first[index];
            let middle = Complex {
                real: base.real - 0.5 * sum.real,
                imaginary: base.imaginary - 0.5 * sum.imaginary,
            };
            // Times -i sqrt(3)/2.
            let turned = Complex {
                real: SINE * difference.imaginary,
                imaginary: -SINE * difference.real,
            };
            first[index] = base.plus(sum);
            second[index] = middle.plus(turned);
            third[index] = middle.minus(turned);
        }
    }

    fn radix5(output: &mut [Complex], part: usize, turns: &[Complex]) {
        // The real and imaginary parts of e^(-2 pi i k / 5), k = 1, 2.
        const COSINE_1: f32 = 0.309_017;
        const COSINE_2: f32 = -0.809_017;
        const SINE_1: f32 = 0.951_056_5;
        const SINE_2: f32 = 0.587_785_24;
        let (first, rest) = output.split_at_mut(part);
        let (second, rest) = rest.split_at_mut(part);
        let (third, rest) = rest.split_at_mut(part);
        let (fourth, fifth) = rest.split_at_mut(part);
        for (index, roots) in turns.chunks_exact(4).enumerate().take(part) {
            let base = first[index];
            let one = turn(second[index], index, roots[0]);
            let two = turn(third[index], index, roots[1]);
            let three = turn(fourth[index], index, roots[2]);
            let four = turn(fifth[index], index, roots[3]);
            let outer_sum = one.plus(four);
            let outer_difference = one.minus(four);
            let inner_sum = two.plus(three);
            let inner_difference = two.minus(three);
            let near = Complex {
                real: base.real + COSINE_1 * outer_sum.real + COSINE_2 * inner_sum.real,
                imaginary: base.imaginary
                    + COSINE_1 * outer_sum.imaginary
                    + COSINE_2 * inner_sum.imaginary,
            };
            let far = Complex {
                real: base.real + COSINE_2 * outer_sum.real + COSINE_1 * inner_sum.real,
                imaginary: base.imaginary
                    + COSINE_2 * outer_sum.imaginary
                    + COSINE_1 * inner_sum.imaginary,
            };
            // -i (SINE_1 outer + SINE_2 inner) and -i (SINE_2 outer - SINE_1 inner).
            let near_turn = Complex {
                real: SINE_1 * outer_difference.imaginary + SINE_2 * inner_difference.imaginary,
                imaginary: -(SINE_1 * outer_difference.real + SINE_2 * inner_difference.real),
            };
            let far_turn = Complex {
                real: SINE_2 * outer_difference.imaginary - SINE_1 * inner_difference.imaginary,
                imaginary: -(SINE_2 * outer_difference.real - SINE_1 * inner_difference.real),
            };
            first[index] = base.plus(outer_sum).plus(inner_sum);
            second[index] = near.plus(near_turn);
            fifth[index] = near.minus(near_turn);
            third[index] = far.plus(far_turn);
            fourth[index] = far.minus(far_turn);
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
        // With the overlap at 120 the middle's first sample is the 60th.
        const HALF: usize = OVERLAP / 2;
        let middle = &self.middle[..count];
        let window = &CELT_WINDOW[..OVERLAP];
        let (rising, rest) = output.split_at_mut(OVERLAP);
        let (flat, falling) = rest.split_at_mut(count - OVERLAP);
        let falling = &mut falling[..OVERLAP];
        let (before, after) = rising.split_at_mut(HALF);
        for ((target, sample), weight) in before
            .iter_mut()
            .zip(middle[..HALF].iter().rev())
            .zip(window)
        {
            *target += -sample * weight;
        }
        for ((target, sample), weight) in after.iter_mut().zip(&middle[..HALF]).zip(&window[HALF..])
        {
            *target += sample * weight;
        }
        for (target, sample) in flat.iter_mut().zip(&middle[HALF..count - HALF]) {
            *target += sample;
        }
        let (before, after) = falling.split_at_mut(HALF);
        let weights = window.iter().rev();
        for ((target, sample), weight) in
            before.iter_mut().zip(&middle[count - HALF..]).zip(weights)
        {
            *target += sample * weight;
        }
        let weights = window[..HALF].iter().rev();
        let samples = middle[count - HALF..].iter().rev();
        for ((target, sample), weight) in after.iter_mut().zip(samples).zip(weights) {
            *target += sample * weight;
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
