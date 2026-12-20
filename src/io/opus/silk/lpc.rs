//! From the coded line spectral frequencies to the prediction filter
//! (RFC 6716, sections 4.2.7.5.2 to 4.2.7.5.8): the two-stage
//! dequantization, the stabilization that keeps the frequencies apart,
//! and the conversion to filter coefficients, bandwidth-expanded until
//! the filter is stable. With RFC 8251's fixes for wrap-around.

use super::fixed::{
    inverse_q, leading_zeros, mla_wb, mul_bb, mul_high, mul_ww, shift_round, shift_round_64,
    sqrt_approx,
};
use crate::io::opus::tables::{
    SILK_LSF_COS, SILK_NLSF_CB1_NB_MB_Q8, SILK_NLSF_CB1_WB_Q8, SILK_NLSF_CB2_SELECT_NB_MB,
    SILK_NLSF_CB2_SELECT_WB, SILK_NLSF_DELTA_MIN_NB_MB_Q15, SILK_NLSF_DELTA_MIN_WB_Q15,
    SILK_NLSF_PRED_NB_MB_Q8, SILK_NLSF_PRED_WB_Q8,
};

/// The most coefficients of a prediction filter: 16 at 16 kHz.
pub const MAX_ORDER: usize = 16;

/// A coded residual's largest magnitude before the extension.
pub const QUANT_MAX_AMPLITUDE: i32 = 4;

/// One of the two codebooks of line spectral frequencies.
pub struct Codebook {
    pub order: usize,
    step_q16: i32,
    first_stage: &'static [u8],
    select: &'static [u8],
    predictors: &'static [u8],
    delta_min: &'static [i16],
}

/// The codebook at 8 and 12 kHz.
pub const NARROW: Codebook = Codebook {
    order: 10,
    step_q16: 11796,
    first_stage: &SILK_NLSF_CB1_NB_MB_Q8,
    select: &SILK_NLSF_CB2_SELECT_NB_MB,
    predictors: &SILK_NLSF_PRED_NB_MB_Q8,
    delta_min: &SILK_NLSF_DELTA_MIN_NB_MB_Q15,
};

/// The codebook at 16 kHz.
pub const WIDE: Codebook = Codebook {
    order: 16,
    step_q16: 9830,
    first_stage: &SILK_NLSF_CB1_WB_Q8,
    select: &SILK_NLSF_CB2_SELECT_WB,
    predictors: &SILK_NLSF_PRED_WB_Q8,
    delta_min: &SILK_NLSF_DELTA_MIN_WB_Q15,
};

impl Codebook {
    /// For each coefficient after first-stage vector `index`: where its
    /// residual model starts in the table of models, and the weight it
    /// is predicted from the next one with.
    pub fn unpack(&self, index: usize) -> ([usize; MAX_ORDER], [i32; MAX_ORDER]) {
        let mut models = [0usize; MAX_ORDER];
        let mut weights = [0i32; MAX_ORDER];
        let order = self.order;
        let row = index * order / 2;
        for pair in 0..order / 2 {
            let entry = usize::from(self.select.get(row + pair).copied().unwrap_or(0));
            let at = 2 * pair;
            models[at] = ((entry >> 1) & 7) * (2 * QUANT_MAX_AMPLITUDE as usize + 1);
            let first = at + (entry & 1) * (order - 1);
            weights[at] = i32::from(self.predictors.get(first).copied().unwrap_or(0));
            models[at + 1] = ((entry >> 5) & 7) * (2 * QUANT_MAX_AMPLITUDE as usize + 1);
            let second = at + ((entry >> 4) & 1) * (order - 1) + 1;
            weights[at + 1] = i32::from(self.predictors.get(second).copied().unwrap_or(0));
        }
        (models, weights)
    }

    /// The frequencies, in Q15, of first-stage vector `indices[0]` and
    /// the residuals `indices[1..]`.
    pub fn decode(&self, indices: &[i32; MAX_ORDER + 1], frequencies: &mut [i16; MAX_ORDER]) {
        let order = self.order;
        let first = usize::try_from(indices[0]).unwrap_or(0).min(31);
        let vector = &self.first_stage[first * order..first * order + order];
        for (frequency, value) in frequencies.iter_mut().zip(vector) {
            *frequency = (i32::from(*value) << 7) as i16;
        }
        let (_, weights) = self.unpack(first);
        // The residuals, each predicted from the one above it.
        let mut residuals = [0i32; MAX_ORDER];
        let mut out = 0i32;
        for at in (0..order).rev() {
            let predicted = mul_bb(out, weights[at]) >> 8;
            out = indices[at + 1] << 10;
            if out > 0 {
                out -= 102;
            } else if out < 0 {
                out += 102;
            }
            out = mla_wb(predicted, out, self.step_q16);
            residuals[at] = out;
        }
        let weights = laroia_weights(frequencies, order);
        for at in 0..order {
            let root = sqrt_approx(i32::from(weights[at]) << 16);
            let step = if root == 0 {
                0
            } else {
                ((residuals[at] as i16 as i32) << 14) / root
            };
            let value = i32::from(frequencies[at]) + step;
            frequencies[at] = value.clamp(0, 32767) as i16;
        }
        stabilize(&mut frequencies[..order], self.delta_min);
    }
}

/// The weights the residuals were quantized with (Laroia's), in Q2.
fn laroia_weights(frequencies: &[i16; MAX_ORDER], order: usize) -> [i16; MAX_ORDER] {
    let mut weights = [0i16; MAX_ORDER];
    let inverse = |gap: i32| (1i32 << 17) / gap.max(1);
    let mut low = inverse(i32::from(frequencies[0]));
    let mut high = inverse(i32::from(frequencies[1]) - i32::from(frequencies[0]));
    weights[0] = (low + high).min(32767) as i16;
    let mut at = 1;
    while at + 1 < order {
        low = inverse(i32::from(frequencies[at + 1]) - i32::from(frequencies[at]));
        weights[at] = (low + high).min(32767) as i16;
        high = inverse(i32::from(frequencies[at + 2]) - i32::from(frequencies[at + 1]));
        weights[at + 1] = (low + high).min(32767) as i16;
        at += 2;
    }
    low = inverse(32768 - i32::from(frequencies[order - 1]));
    weights[order - 1] = (low + high).min(32767) as i16;
    weights
}

/// Moves the frequencies apart until each is at least its minimum
/// distance from its neighbours and the ends.
fn stabilize(frequencies: &mut [i16], delta_min: &[i16]) {
    const MAX_LOOPS: usize = 20;
    let order = frequencies.len();
    let delta = |at: usize| i32::from(delta_min[at]);
    for _ in 0..MAX_LOOPS {
        let mut smallest = i32::from(frequencies[0]) - delta(0);
        let mut worst = 0;
        for at in 1..order {
            let gap = i32::from(frequencies[at]) - (i32::from(frequencies[at - 1]) + delta(at));
            if gap < smallest {
                smallest = gap;
                worst = at;
            }
        }
        let gap = 32768 - (i32::from(frequencies[order - 1]) + delta(order));
        if gap < smallest {
            smallest = gap;
            worst = order;
        }
        if smallest >= 0 {
            return;
        }
        if worst == 0 {
            frequencies[0] = delta(0) as i16;
        } else if worst == order {
            frequencies[order - 1] = (32768 - delta(order)) as i16;
        } else {
            let mut lowest_centre: i32 = (0..worst).map(delta).sum();
            lowest_centre += delta(worst) >> 1;
            let mut highest_centre = 32768;
            for at in (worst + 1..=order).rev() {
                highest_centre -= delta(at);
            }
            highest_centre -= delta(worst) >> 1;
            let pair = i32::from(frequencies[worst - 1]) + i32::from(frequencies[worst]);
            let centre = shift_round(pair, 1);
            let centre = if lowest_centre <= highest_centre {
                centre.clamp(lowest_centre, highest_centre)
            } else {
                centre.clamp(highest_centre, lowest_centre)
            };
            let below = centre - (delta(worst) >> 1);
            frequencies[worst - 1] = below as i16;
            frequencies[worst] = (below + delta(worst)) as i16;
        }
    }
    // Still too close: sorted, and pushed apart from each side.
    frequencies.sort_unstable();
    frequencies[0] = i32::from(frequencies[0]).max(delta(0)) as i16;
    for at in 1..order {
        let floor = (i32::from(frequencies[at - 1]) + delta(at)).min(i32::from(i16::MAX));
        frequencies[at] = i32::from(frequencies[at]).max(floor) as i16;
    }
    let top = 32768 - delta(order);
    frequencies[order - 1] = i32::from(frequencies[order - 1]).min(top) as i16;
    for at in (0..order - 1).rev() {
        let ceiling = i32::from(frequencies[at + 1]) - delta(at + 1);
        frequencies[at] = i32::from(frequencies[at]).min(ceiling) as i16;
    }
}

/// `coefficients *= chirp^(i+1)`, in Q16, for 32-bit coefficients.
fn bandwidth_expand_32(coefficients: &mut [i32], mut chirp_q16: i32) {
    let chirp_less_one = chirp_q16 - 65536;
    let last = coefficients.len() - 1;
    for coefficient in coefficients[..last].iter_mut() {
        *coefficient = mul_ww(chirp_q16, *coefficient);
        chirp_q16 += shift_round(chirp_q16.wrapping_mul(chirp_less_one), 16);
    }
    coefficients[last] = mul_ww(chirp_q16, coefficients[last]);
}

/// The polynomial whose roots are the cosines `cosines[0], [2], ...`.
fn find_polynomial(out: &mut [i32], cosines: &[i32], half: usize) {
    out[0] = 1 << 16;
    out[1] = -cosines[0];
    for order in 1..half {
        let cosine = cosines[2 * order];
        let product = shift_round_64(i64::from(cosine) * i64::from(out[order]), 16) as i32;
        out[order + 1] = (out[order - 1] << 1).wrapping_sub(product);
        for at in (2..=order).rev() {
            let product = shift_round_64(i64::from(cosine) * i64::from(out[at - 1]), 16) as i32;
            out[at] = out[at].wrapping_add(out[at - 2].wrapping_sub(product));
        }
        out[1] = out[1].wrapping_sub(cosine);
    }
}

/// The prediction filter, in Q12, of `frequencies` (Q15).
pub fn to_filter(frequencies: &[i16], filter: &mut [i16; MAX_ORDER]) {
    const ORDER_16: [usize; 16] = [0, 15, 8, 7, 4, 11, 12, 3, 2, 13, 10, 5, 6, 9, 14, 1];
    const ORDER_10: [usize; 10] = [0, 9, 6, 3, 4, 5, 8, 1, 2, 7];
    let order = frequencies.len();
    let ordering: &[usize] = if order == 16 { &ORDER_16 } else { &ORDER_10 };
    let mut cosines = [0i32; MAX_ORDER];
    for (at, frequency) in frequencies.iter().enumerate() {
        let frequency = i32::from(*frequency).max(0);
        let whole = (frequency >> 8).min(127) as usize;
        let fraction = frequency - ((whole as i32) << 8);
        let cosine = i32::from(SILK_LSF_COS[whole]);
        let delta = i32::from(SILK_LSF_COS[whole + 1]) - cosine;
        cosines[ordering[at]] = shift_round((cosine << 8) + delta * fraction, 4);
    }
    let half = order / 2;
    let mut even = [0i32; MAX_ORDER / 2 + 1];
    let mut odd = [0i32; MAX_ORDER / 2 + 1];
    find_polynomial(&mut even, &cosines, half);
    find_polynomial(&mut odd, &cosines[1..], half);
    let mut wide = [0i32; MAX_ORDER];
    for at in 0..half {
        let sum = even[at + 1].wrapping_add(even[at]);
        let difference = odd[at + 1].wrapping_sub(odd[at]);
        wide[at] = difference.wrapping_neg().wrapping_sub(sum);
        wide[order - at - 1] = difference.wrapping_sub(sum);
    }
    let wide = &mut wide[..order];
    let mut fitted = false;
    for _ in 0..10 {
        let mut largest = 0i32;
        let mut largest_at = 0usize;
        for (at, value) in wide.iter().enumerate() {
            let magnitude = value.wrapping_abs();
            if magnitude > largest {
                largest = magnitude;
                largest_at = at;
            }
        }
        let largest = shift_round(largest, 5);
        if largest > i32::from(i16::MAX) {
            let largest = largest.min(163_838);
            let numerator = (largest - i32::from(i16::MAX)) << 14;
            let denominator = largest.wrapping_mul(largest_at as i32 + 1) >> 2;
            let chirp = 65470 - numerator / denominator.max(1);
            bandwidth_expand_32(wide, chirp);
        } else {
            fitted = true;
            break;
        }
    }
    if fitted {
        for (coefficient, value) in filter.iter_mut().zip(wide.iter()) {
            *coefficient = shift_round(*value, 5) as i16;
        }
    } else {
        for (coefficient, value) in filter.iter_mut().zip(wide.iter_mut()) {
            *coefficient = shift_round(*value, 5).clamp(-32768, 32767) as i16;
            *value = i32::from(*coefficient) << 5;
        }
    }
    // Weakened until the filter is stable enough.
    for round in 0..16 {
        if inverse_prediction_gain(&filter[..order]) >= 107_374 {
            break;
        }
        bandwidth_expand_32(wide, 65536 - (2 << round));
        for (coefficient, value) in filter.iter_mut().zip(wide.iter()) {
            *coefficient = shift_round(*value, 5) as i16;
        }
    }
}

/// The inverse of the filter's prediction gain in Q30; 0 for a filter
/// that is unstable or nearly so.
fn inverse_prediction_gain(filter: &[i16]) -> i32 {
    const Q: u32 = 24;
    const LIMIT: i32 = 16_773_022;
    let order = filter.len();
    let mut rows = [[0i32; MAX_ORDER]; 2];
    let mut current = order & 1;
    let mut response = 0i32;
    for (at, coefficient) in filter.iter().enumerate() {
        response += i32::from(*coefficient);
        rows[current][at] = i32::from(*coefficient) << (Q - 12);
    }
    if response >= 4096 {
        return 0;
    }
    let mut gain_q30 = 1i32 << 30;
    for step in (1..order).rev() {
        let top = rows[current][step];
        if !(-LIMIT..=LIMIT).contains(&top) {
            return 0;
        }
        let reflection = (top << (31 - Q)).wrapping_neg();
        let remaining = (1i32 << 30) - mul_high(reflection, reflection);
        let bits = 32 - leading_zeros(remaining.wrapping_abs());
        let inverse = inverse_q(remaining, bits + 30);
        gain_q30 = mul_high(gain_q30, remaining) << 2;
        let old = current;
        current = step & 1;
        for at in 0..step {
            let scaled = shift_round_64(
                i64::from(rows[old][step - at - 1]) * i64::from(reflection),
                31,
            ) as i32;
            let difference = rows[old][at].saturating_sub(scaled);
            let updated = shift_round_64(i64::from(difference) * i64::from(inverse), bits as u32);
            if updated > i64::from(i32::MAX) || updated < i64::from(i32::MIN) {
                return 0;
            }
            rows[current][at] = updated as i32;
        }
    }
    let top = rows[current][0];
    if !(-LIMIT..=LIMIT).contains(&top) {
        return 0;
    }
    let reflection = (top << (31 - Q)).wrapping_neg();
    let remaining = (1i32 << 30) - mul_high(reflection, reflection);
    mul_high(gain_q30, remaining) << 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evenly_spread_frequencies_make_a_flat_filter() {
        let mut frequencies = [0i16; 10];
        for (at, frequency) in frequencies.iter_mut().enumerate() {
            *frequency = (32768 * (at as i32 + 1) / 11) as i16;
        }
        let mut filter = [0i16; MAX_ORDER];
        to_filter(&frequencies, &mut filter);
        assert!(filter.iter().all(|value| value.abs() < 64), "{filter:?}");
    }

    #[test]
    fn crowded_frequencies_are_moved_apart() {
        let mut frequencies = [16000i16; 10];
        stabilize(&mut frequencies, &SILK_NLSF_DELTA_MIN_NB_MB_Q15);
        for at in 1..10 {
            let gap = i32::from(frequencies[at]) - i32::from(frequencies[at - 1]);
            assert!(gap >= i32::from(SILK_NLSF_DELTA_MIN_NB_MB_Q15[at]));
        }
    }
}
