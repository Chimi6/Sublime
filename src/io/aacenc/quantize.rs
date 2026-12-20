//! Quantisation (ISO/IEC 14496-3, 4.6.2, run backwards): a line's
//! magnitude to the power 3/4, divided by the band's step and rounded
//! a little below the nearest whole number; what a decoder makes of the
//! result; and the noise between the two.
//!
//! A scale factor `s` makes the step `2^((s - 100) * 3/16)` in the
//! 3/4-power domain, and a quantised value `q` decodes to
//! `q^(4/3) * 2^((s - 100) / 4)`.

use std::sync::OnceLock;

use super::huffman::MAX_QUANTISED;
use super::math;

/// What is added before rounding down: rounding to nearest less a
/// little, which spends fewer bits for the same noise (the value most
/// encoders use).
const ROUNDING: f32 = 0.4054;

/// The scale factor of a step of one.
pub const UNIT: i32 = 100;

struct Tables {
    /// `q^(4/3)` for every quantised magnitude.
    expanded: Vec<f32>,
    /// `2^(-(s - 100) * 3/16)` and `2^((s - 100) / 4)` for every scale
    /// factor.
    inverse_step: [f32; 256],
    gain: [f32; 256],
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let expanded = (0..=MAX_QUANTISED)
            .map(|value| math::pow(f64::from(value), 4.0 / 3.0) as f32)
            .collect();
        let mut inverse_step = [0.0f32; 256];
        let mut gain = [0.0f32; 256];
        for factor in 0..256 {
            let offset = factor as f64 - f64::from(UNIT);
            inverse_step[factor] = math::exp2(-offset * 3.0 / 16.0) as f32;
            gain[factor] = math::exp2(offset / 4.0) as f32;
        }
        Tables {
            expanded,
            inverse_step,
            gain,
        }
    })
}

/// Quantises a band's lines at scale factor `factor`: `compressed` are
/// their magnitudes to the power 3/4, `lines` the signed lines. Fills
/// `values` and gives the noise (the squared error) and the largest
/// magnitude.
pub fn quantise(lines: &[f32], compressed: &[f32], factor: i32, values: &mut [i16]) -> (f32, u32) {
    let tables = tables();
    let index = factor.clamp(0, 255) as usize;
    let inverse = tables.inverse_step[index];
    let gain = tables.gain[index];
    let mut noise = 0.0f32;
    let mut largest = 0u32;
    for ((line, power), value) in lines.iter().zip(compressed).zip(values.iter_mut()) {
        let magnitude = ((power * inverse + ROUNDING) as u32).min(MAX_QUANTISED);
        let restored = tables.expanded[magnitude as usize] * gain;
        let error = line.abs() - restored;
        noise += error * error;
        largest = largest.max(magnitude);
        let signed = magnitude as i16;
        *value = if *line < 0.0 { -signed } else { signed };
    }
    (noise, largest)
}

/// The noise and the largest magnitude a band would have at `factor`,
/// without keeping the values.
pub fn noise_at(lines: &[f32], compressed: &[f32], factor: i32) -> (f32, u32) {
    let tables = tables();
    let index = factor.clamp(0, 255) as usize;
    let inverse = tables.inverse_step[index];
    let gain = tables.gain[index];
    let mut noise = 0.0f32;
    let mut largest = 0u32;
    for (line, power) in lines.iter().zip(compressed) {
        let magnitude = ((power * inverse + ROUNDING) as u32).min(MAX_QUANTISED);
        let restored = tables.expanded[magnitude as usize] * gain;
        let error = line.abs() - restored;
        noise += error * error;
        largest = largest.max(magnitude);
    }
    (noise, largest)
}

/// The smallest scale factor at which no line of a band whose largest
/// compressed magnitude is `peak` passes the largest value a stream
/// holds.
pub fn lowest_factor(peak: f32) -> i32 {
    if peak <= 0.0 {
        return 0;
    }
    let ratio = peak / (MAX_QUANTISED as f32 - ROUNDING);
    // Clamped before it is a whole number: a peak of infinity is one.
    let steps = (16.0 / 3.0 * math::log2(f64::from(ratio)))
        .ceil()
        .clamp(-1000.0, 1000.0);
    let factor = steps as i32 + UNIT;
    factor.clamp(0, 255)
}

/// The scale factor whose noise in a band would be about `allowed`,
/// by the noise of uniform rounding in the compressed domain (exact for
/// large values, an underestimate for small): `form` is the sum of the
/// square roots of the band's magnitudes.
pub fn estimate_factor(allowed: f32, form: f32) -> i32 {
    if form <= 0.0 || allowed <= 0.0 {
        return 255;
    }
    // noise = 4/27 * 2^(3/8 (s - 100)) * form
    let ratio = 27.0 * allowed / (4.0 * form);
    let steps = (8.0 / 3.0 * math::log2(f64::from(ratio)))
        .floor()
        .clamp(-1000.0, 1000.0);
    let factor = steps as i32 + UNIT;
    factor.clamp(0, 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_comes_back_near_itself() {
        let lines = [1000.0f32, -250.5, 3.0, 0.0];
        let compressed: Vec<f32> = lines.iter().map(|line| line.abs().powf(0.75)).collect();
        let mut values = [0i16; 4];
        let (noise, largest) = quantise(&lines, &compressed, UNIT, &mut values);
        assert_eq!(values, [178, -63, 2, 0]);
        assert_eq!(largest, 178);
        assert!(noise < 50.0, "{noise}");
    }

    #[test]
    fn the_lowest_factor_keeps_values_in_range() {
        let line = 1.0e9f32;
        let compressed = line.powf(0.75);
        let factor = lowest_factor(compressed);
        let (_, largest) = noise_at(&[line], &[compressed], factor);
        assert!(largest <= MAX_QUANTISED);
        let (_, over) = noise_at(&[line], &[compressed], factor - 1);
        assert_eq!(over, MAX_QUANTISED);
    }
}
