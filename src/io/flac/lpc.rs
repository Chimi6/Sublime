//! Linear prediction for the FLAC encoder: window functions, the
//! autocorrelation of a windowed block, the Levinson-Durbin recursion
//! that turns it into predictor coefficients for every order at once,
//! their quantisation to integers, and the residual a quantised predictor
//! leaves.

/// The longest predictor FLAC can describe.
pub const MAX_ORDER: usize = 32;

/// The lags an autocorrelation computes in one pass: the longest
/// predictor and lag zero, rounded up so the inner loop is whole vectors.
const LAGS: usize = 36;

/// A window a block is weighted by before its autocorrelation: what
/// decides which samples the predictor fits best.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Window {
    /// Flat with cosine tapers over the fraction `0` of its length.
    Tukey(f64),
    /// A Tukey window over the part of the block from `start` to `end`
    /// (fractions of its length), zero elsewhere: a predictor fitted to
    /// that part only.
    Partial { start: f64, end: f64, taper: f64 },
    /// One everywhere but from `start` to `end`, which is cut out with
    /// tapers on both sides: a predictor fitted to the rest.
    Punchout { start: f64, end: f64, taper: f64 },
}

/// Writes a rising cosine taper into `weights`, from nearly 0 to nearly 1.
fn taper_up(weights: &mut [f64]) {
    let length = weights.len() as f64;
    for (index, weight) in weights.iter_mut().enumerate() {
        let phase = std::f64::consts::PI * (index as f64 + 0.5) / length;
        *weight *= 0.5 - 0.5 * phase.cos();
    }
}

fn taper_down(weights: &mut [f64]) {
    let length = weights.len() as f64;
    for (index, weight) in weights.iter_mut().enumerate() {
        let phase = std::f64::consts::PI * (index as f64 + 0.5) / length;
        *weight *= 0.5 + 0.5 * phase.cos();
    }
}

impl Window {
    /// The window's weights for a block of `length` samples.
    pub fn weights(&self, length: usize) -> Vec<f64> {
        let mut weights = vec![1.0; length];
        let at = |fraction: f64| ((fraction * length as f64) as usize).min(length);
        match *self {
            Window::Tukey(taper) => {
                let edge = ((taper * 0.5 * length as f64) as usize).min(length / 2);
                taper_up(&mut weights[..edge]);
                taper_down(&mut weights[length - edge..]);
            }
            Window::Partial { start, end, taper } => {
                let (start, end) = (at(start), at(end).max(at(start)));
                let edge = ((taper * 0.5 * (end - start) as f64) as usize).min((end - start) / 2);
                weights[..start].fill(0.0);
                weights[end..].fill(0.0);
                taper_up(&mut weights[start..start + edge]);
                taper_down(&mut weights[end - edge..end]);
            }
            Window::Punchout { start, end, taper } => {
                let (start, end) = (at(start), at(end).max(at(start)));
                let edge = (taper * 0.5 * length as f64) as usize;
                weights[start..end].fill(0.0);
                let head = edge.min(start / 2);
                taper_up(&mut weights[..head]);
                taper_down(&mut weights[start - head..start]);
                let tail = edge.min((length - end) / 2);
                taper_up(&mut weights[end..end + tail]);
                taper_down(&mut weights[length - tail..]);
            }
        }
        weights
    }
}

/// The autocorrelation of `windowed` at lags 0 to `max_lag`, into
/// `lags`. `windowed` must end with at least `LAGS` zeros of padding
/// beyond `length`, so every sample's inner loop is the same fixed
/// length with no test: one multiply-add per lag, in vector lanes.
pub fn autocorrelate(
    windowed: &[f64],
    length: usize,
    max_lag: usize,
    lags: &mut [f64; MAX_ORDER + 1],
) {
    debug_assert!(windowed.len() >= length + LAGS);
    if max_lag < 12 {
        accumulate::<12>(windowed, length, lags);
    } else if max_lag < 16 {
        accumulate::<16>(windowed, length, lags);
    } else {
        accumulate::<LAGS>(windowed, length, lags);
    }
}

fn accumulate<const COUNT: usize>(
    windowed: &[f64],
    length: usize,
    lags: &mut [f64; MAX_ORDER + 1],
) {
    let mut sums = [0.0f64; COUNT];
    for (index, sample) in windowed[..length].iter().enumerate() {
        let Some(ahead): Option<&[f64; COUNT]> = windowed[index..].first_chunk::<COUNT>() else {
            break;
        };
        for lag in 0..COUNT {
            sums[lag] += sample * ahead[lag];
        }
    }
    let kept = COUNT.min(MAX_ORDER + 1);
    lags[..kept].copy_from_slice(&sums[..kept]);
}

/// Predictor coefficients for every order up to a maximum, and the
/// prediction error each leaves.
pub struct Predictors {
    /// `coefficients[order - 1][..order]`: most recent sample first.
    pub coefficients: [[f64; MAX_ORDER]; MAX_ORDER],
    /// `error[order - 1]`: the energy the order's predictor leaves.
    pub error: [f64; MAX_ORDER],
    /// The orders that were computed: fewer than asked when the error
    /// reached zero.
    pub orders: usize,
}

impl Predictors {
    pub fn new() -> Predictors {
        Predictors {
            coefficients: [[0.0; MAX_ORDER]; MAX_ORDER],
            error: [0.0; MAX_ORDER],
            orders: 0,
        }
    }

    /// The Levinson-Durbin recursion over an autocorrelation.
    pub fn solve(&mut self, lags: &[f64; MAX_ORDER + 1], max_order: usize) {
        let mut working = [0.0f64; MAX_ORDER];
        let mut error = lags[0];
        self.orders = 0;
        for order in 0..max_order {
            if error <= 0.0 {
                break;
            }
            let mut reflection = -lags[order + 1];
            for tap in 0..order {
                reflection -= working[tap] * lags[order - tap];
            }
            reflection /= error;
            working[order] = reflection;
            let half = order / 2;
            for tap in 0..half {
                let mirrored = order - 1 - tap;
                let earlier = working[tap];
                working[tap] += reflection * working[mirrored];
                working[mirrored] += reflection * earlier;
            }
            if order % 2 == 1 {
                working[half] += working[half] * reflection;
            }
            error *= 1.0 - reflection * reflection;
            for tap in 0..=order {
                self.coefficients[order][tap] = -working[tap];
            }
            self.error[order] = error;
            self.orders = order + 1;
        }
    }

    /// The order whose predictor is expected to cost the fewest bits
    /// for a block of `samples` samples, each warm-up sample and
    /// coefficient costing `overhead` bits; and that expected cost.
    pub fn best_order(&self, samples: usize, overhead: f64) -> (usize, f64) {
        let scale = 0.5 / samples as f64;
        let mut best = (1, f64::MAX);
        for order in 1..=self.orders {
            let bits = expected_bits(self.error[order - 1], scale) * (samples - order) as f64
                + order as f64 * overhead;
            if bits < best.1 {
                best = (order, bits);
            }
        }
        best
    }

    /// The expected cost of `order`'s predictor, as `best_order` counts.
    pub fn expected(&self, order: usize, samples: usize, overhead: f64) -> f64 {
        let scale = 0.5 / samples as f64;
        expected_bits(self.error[order - 1], scale) * (samples - order) as f64
            + order as f64 * overhead
    }
}

impl Default for Predictors {
    fn default() -> Predictors {
        Predictors::new()
    }
}

/// The bits a residual sample is expected to take when the predictor
/// leaves `error` energy over the block.
fn expected_bits(error: f64, scale: f64) -> f64 {
    if error > 0.0 {
        let bits = 0.5 * (scale * error).log2();
        bits.max(0.0)
    } else {
        0.0
    }
}

/// A predictor in integers: `prediction = sum(coefficient * sample) >> shift`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quantized {
    pub order: usize,
    /// Most recent sample first, as the stream stores them.
    pub coefficients: [i32; MAX_ORDER],
    pub precision: u32,
    pub shift: u32,
}

impl Quantized {
    /// The sum of the coefficients' magnitudes: how far a prediction
    /// can reach.
    pub fn reach(&self) -> u64 {
        self.coefficients[..self.order]
            .iter()
            .map(|coefficient| u64::from(coefficient.unsigned_abs()))
            .sum()
    }
}

/// Quantises `real` (most recent sample first) to `precision`-bit
/// integers and a shift, carrying each coefficient's rounding error
/// into the next. `None` when the coefficients are all zero or too
/// large for any shift.
pub fn quantize(real: &[f64], precision: u32) -> Option<Quantized> {
    let order = real.len();
    let largest = real
        .iter()
        .fold(0.0f64, |largest, value| largest.max(value.abs()));
    if largest <= 0.0 || !largest.is_finite() {
        return None;
    }
    let highest = (1i64 << (precision - 1)) - 1;
    let lowest = -(1i64 << (precision - 1));
    // The whole bits of the largest coefficient: 2^exponent <= largest.
    let exponent = largest.log2().floor() as i32;
    let wanted = precision as i32 - 1 - exponent - 1;
    if wanted < -16 {
        return None;
    }
    let shift = wanted.clamp(0, 15);
    // A negative shift cannot be stored: the coefficients are scaled
    // down instead and saturate.
    let scale = 2f64.powi(wanted.min(15));
    let mut coefficients = [0i32; MAX_ORDER];
    let mut error = 0.0f64;
    for (slot, value) in coefficients.iter_mut().zip(real) {
        error += value * scale;
        let rounded = (error.round() as i64).clamp(lowest, highest);
        error -= rounded as f64;
        *slot = rounded as i32;
    }
    Some(Quantized {
        order,
        coefficients,
        precision,
        shift: shift as u32,
    })
}

/// The residual of `samples` under a predictor, into `residual[order..]`,
/// in 32-bit arithmetic: exact when every sum fits 32 bits, which the
/// caller has made sure of. Eight samples at a time, so each coefficient
/// multiplies a vector of samples.
pub fn residual_narrow(samples: &[i32], predictor: &Quantized, residual: &mut [i32]) {
    let order = predictor.order;
    let shift = predictor.shift;
    let coefficients = &predictor.coefficients[..order];
    let length = samples.len();
    let mut index = order;
    while index + 8 <= length {
        let mut sums = [0i32; 8];
        for (tap, coefficient) in coefficients.iter().enumerate() {
            let start = index - 1 - tap;
            let Some(history): Option<&[i32; 8]> = samples[start..].first_chunk::<8>() else {
                return;
            };
            for lane in 0..8 {
                sums[lane] = sums[lane].wrapping_add(coefficient.wrapping_mul(history[lane]));
            }
        }
        let Some(current): Option<&[i32; 8]> = samples[index..].first_chunk::<8>() else {
            return;
        };
        let Some(target): Option<&mut [i32; 8]> = residual[index..].first_chunk_mut::<8>() else {
            return;
        };
        for lane in 0..8 {
            target[lane] = current[lane].wrapping_sub(sums[lane] >> shift);
        }
        index += 8;
    }
    while index < length {
        let mut sum = 0i32;
        for (tap, coefficient) in coefficients.iter().enumerate() {
            sum = sum.wrapping_add(coefficient.wrapping_mul(samples[index - 1 - tap]));
        }
        residual[index] = samples[index].wrapping_sub(sum >> shift);
        index += 1;
    }
}

/// The residual in 64-bit arithmetic, for samples and coefficients whose
/// sums pass 32 bits. False when a residual does not fit the 32 bits the
/// stream gives it (never for audio of 24 bits or fewer).
pub fn residual_wide(samples: &[i32], predictor: &Quantized, residual: &mut [i32]) -> bool {
    let order = predictor.order;
    let shift = predictor.shift;
    let mut oldest_first = [0i64; MAX_ORDER];
    for (slot, coefficient) in oldest_first[..order]
        .iter_mut()
        .zip(predictor.coefficients[..order].iter().rev())
    {
        *slot = i64::from(*coefficient);
    }
    let oldest_first = &oldest_first[..order];
    let mut fits = true;
    for index in order..samples.len() {
        let history = &samples[index - order..index];
        let mut sum = 0i64;
        for (sample, coefficient) in history.iter().zip(oldest_first) {
            sum += coefficient * i64::from(*sample);
        }
        let value = i64::from(samples[index]) - (sum >> shift);
        fits &= value > i64::from(i32::MIN) && value <= i64::from(i32::MAX);
        residual[index] = value as i32;
    }
    fits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_the_length_asked_and_within_zero_and_one() {
        let windows = [
            Window::Tukey(0.5),
            Window::Tukey(0.0),
            Window::Tukey(1.0),
            Window::Partial {
                start: 0.0,
                end: 0.5,
                taper: 0.5,
            },
            Window::Partial {
                start: 0.5,
                end: 1.0,
                taper: 0.5,
            },
            Window::Punchout {
                start: 0.25,
                end: 0.5,
                taper: 0.1,
            },
            Window::Punchout {
                start: 0.0,
                end: 0.3,
                taper: 0.1,
            },
        ];
        for window in windows {
            for length in [1usize, 2, 7, 16, 192, 4096] {
                let weights = window.weights(length);
                assert_eq!(weights.len(), length);
                assert!(weights.iter().all(|weight| (0.0..=1.0).contains(weight)));
            }
        }
        let tukey = Window::Tukey(0.5).weights(4096);
        assert_eq!(tukey[2048], 1.0);
        assert!(tukey[0] < 0.001 && tukey[4095] < 0.001);
        let partial = Window::Partial {
            start: 0.0,
            end: 0.5,
            taper: 0.5,
        }
        .weights(4096);
        assert_eq!(partial[3000], 0.0);
        assert_eq!(partial[1024], 1.0);
    }

    fn padded(samples: &[f64]) -> Vec<f64> {
        let mut padded = samples.to_vec();
        padded.resize(samples.len() + LAGS, 0.0);
        padded
    }

    #[test]
    fn the_autocorrelation_is_the_sum_of_lagged_products() {
        let samples: Vec<f64> = (0..300)
            .map(|index| ((index * 37) % 101) as f64 - 50.0)
            .collect();
        let windowed = padded(&samples);
        for max_lag in [1, 8, 12, 15, 32] {
            let mut lags = [0.0; MAX_ORDER + 1];
            autocorrelate(&windowed, samples.len(), max_lag, &mut lags);
            for lag in 0..=max_lag {
                let expected: f64 = (lag..samples.len())
                    .map(|index| samples[index] * samples[index - lag])
                    .sum();
                assert_eq!(lags[lag], expected, "lag {lag} of {max_lag}");
            }
        }
    }

    /// A signal made by a known two-tap recursion is predicted by it.
    #[test]
    fn levinson_finds_the_recursion_that_made_the_signal() {
        let mut samples = vec![0.0f64, 0.0];
        let mut state = 1u32;
        for index in 2..4096 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let drive = f64::from(state >> 16) - 32768.0;
            let next: f64 = 1.8 * samples[index - 1] - 0.9 * samples[index - 2] + drive;
            samples.push(next);
        }
        let windowed = padded(&samples);
        let mut lags = [0.0; MAX_ORDER + 1];
        autocorrelate(&windowed, samples.len(), 8, &mut lags);
        let mut predictors = Predictors::new();
        predictors.solve(&lags, 8);
        assert_eq!(predictors.orders, 8);
        let second = &predictors.coefficients[1];
        assert!((second[0] - 1.8).abs() < 0.05, "{second:?}");
        assert!((second[1] + 0.9).abs() < 0.05, "{second:?}");
        assert!(predictors.error[1] < lags[0] / 10.0);
        let (order, _) = predictors.best_order(4096, 16.0 + 12.0);
        assert!((2..=8).contains(&order));
    }

    #[test]
    fn quantised_coefficients_fit_their_precision() {
        let real = [1.8, -0.9, 0.05, -0.001];
        for precision in 5..=15 {
            let quantized = quantize(&real, precision).unwrap();
            let limit = 1i32 << (precision - 1);
            for coefficient in &quantized.coefficients[..4] {
                assert!((-limit..limit).contains(coefficient));
            }
            let scale = f64::from(1u32 << quantized.shift);
            let first = f64::from(quantized.coefficients[0]) / scale;
            assert!((first - 1.8).abs() < 0.2, "{precision}: {first}");
        }
        assert_eq!(quantize(&[0.0, 0.0], 12), None);
        assert!(quantize(&[1e9], 12).is_none());
        let large = quantize(&[40000.0], 12).unwrap();
        assert_eq!((large.shift, large.coefficients[0]), (0, 1250));
    }

    #[test]
    fn both_residuals_agree_and_undo() {
        let samples: Vec<i32> = (0..1000)
            .map(|index: i32| ((index * index * 31) % 4001) - 2000 + (index % 7) * 300)
            .collect();
        for order in [1usize, 2, 5, 8, 12, 13, 32] {
            let real: Vec<f64> = (0..order).map(|tap| 0.9 / (tap as f64 + 1.3)).collect();
            let predictor = quantize(&real, 12).unwrap();
            let mut narrow = vec![0i32; samples.len()];
            let mut wide = vec![0i32; samples.len()];
            residual_narrow(&samples, &predictor, &mut narrow);
            assert!(residual_wide(&samples, &predictor, &mut wide));
            assert_eq!(narrow[order..], wide[order..], "order {order}");
            // Undo it as a decoder does.
            let mut restored = samples[..order].to_vec();
            for index in order..samples.len() {
                let sum: i64 = (0..order)
                    .map(|tap| {
                        i64::from(predictor.coefficients[tap])
                            * i64::from(restored[index - 1 - tap])
                    })
                    .sum();
                restored.push(wide[index] + (sum >> predictor.shift) as i32);
            }
            assert_eq!(restored, samples);
        }
    }
}
