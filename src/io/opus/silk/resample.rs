//! SILK's resampler from its internal rate to 48 kHz (the reference
//! decoder's `silk_resampler` with `silk_resampler_private_IIR_FIR`,
//! RFC 8251's fix of its buffer applied): doubled by an all-pass
//! filter pair, then interpolated by a 12-phase FIR filter. Part of the
//! decoder's normative output, so it is the reference's to the bit.

use super::fixed::{mla_bb, mla_wb, mul_bb, mul_wb, saturate_16, shift_round};
use crate::io::opus::tables::{SILK_FRAC_FIR_12, SILK_UP2_HQ_0, SILK_UP2_HQ_1};

/// The taps of the interpolating filter.
const FIR_ORDER: usize = 8;
/// The output rate, in kHz.
const OUTPUT_KHZ: usize = 48;
/// The most input samples taken at once: 10 ms at 16 kHz.
const MAX_BATCH: usize = 160;

#[derive(Clone, Default)]
pub struct Resampler {
    input_khz: usize,
    input_delay: usize,
    inverse_ratio_q16: i32,
    all_pass: [i32; 6],
    fir: [i16; FIR_ORDER],
    delay: [i16; 16],
}

impl Resampler {
    /// From `input_khz` (8, 12 or 16) to 48 kHz.
    pub fn new(input_khz: usize) -> Resampler {
        let input_khz = match input_khz {
            8 | 12 => input_khz,
            _ => 16,
        };
        let input_delay = match input_khz {
            8 => 0,
            12 => 4,
            _ => 7,
        };
        let input_hz = input_khz as i32 * 1000;
        let output_hz = OUTPUT_KHZ as i32 * 1000;
        let mut inverse_ratio_q16 = ((input_hz << 15) / output_hz) << 2;
        while super::fixed::mul_ww(inverse_ratio_q16, output_hz) < input_hz << 1 {
            inverse_ratio_q16 += 1;
        }
        Resampler {
            input_khz,
            input_delay,
            inverse_ratio_q16,
            all_pass: [0; 6],
            fir: [0; FIR_ORDER],
            delay: [0; 16],
        }
    }

    /// Whether this resamples from `input_khz`.
    pub fn is_for(&self, input_khz: usize) -> bool {
        self.input_khz == input_khz
    }

    /// Resamples `input` (at least a millisecond of it) into `output`;
    /// returns the samples written.
    pub fn run(&mut self, input: &[i16], output: &mut [i16]) -> usize {
        let per_ms = self.input_khz;
        if input.len() < per_ms || self.input_khz == 0 {
            return 0;
        }
        let fresh = per_ms - self.input_delay;
        self.delay[self.input_delay..per_ms].copy_from_slice(&input[..fresh]);
        let delayed = self.delay;
        let mut written = self.interpolate(&delayed[..per_ms], output);
        written += self.interpolate(
            &input[fresh..input.len() - self.input_delay],
            &mut output[written..],
        );
        let tail = input.len() - self.input_delay;
        self.delay[..self.input_delay].copy_from_slice(&input[tail..]);
        written
    }

    /// Doubles the rate of `input`, then interpolates it to 48 kHz.
    fn interpolate(&mut self, mut input: &[i16], output: &mut [i16]) -> usize {
        let mut buffer = [0i16; 2 * MAX_BATCH + FIR_ORDER];
        buffer[..FIR_ORDER].copy_from_slice(&self.fir);
        let batch = self.input_khz * 10;
        let mut written = 0;
        let mut taken;
        loop {
            taken = input.len().min(batch);
            let doubled = &mut buffer[FIR_ORDER..FIR_ORDER + 2 * taken];
            up2(&mut self.all_pass, doubled, &input[..taken]);
            let end_q16 = (taken as i32) << 17;
            let mut index_q16 = 0i32;
            while index_q16 < end_q16 {
                let phase = mul_wb(index_q16 & 0xFFFF, 12) as usize;
                let at = (index_q16 >> 16) as usize;
                let taps = &buffer[at..at + FIR_ORDER];
                let forward = &SILK_FRAC_FIR_12[4 * phase..4 * phase + 4];
                let mirrored = &SILK_FRAC_FIR_12[4 * (11 - phase)..4 * (11 - phase) + 4];
                let mut sum = mul_bb(i32::from(taps[0]), i32::from(forward[0]));
                sum = mla_bb(sum, i32::from(taps[1]), i32::from(forward[1]));
                sum = mla_bb(sum, i32::from(taps[2]), i32::from(forward[2]));
                sum = mla_bb(sum, i32::from(taps[3]), i32::from(forward[3]));
                sum = mla_bb(sum, i32::from(taps[4]), i32::from(mirrored[3]));
                sum = mla_bb(sum, i32::from(taps[5]), i32::from(mirrored[2]));
                sum = mla_bb(sum, i32::from(taps[6]), i32::from(mirrored[1]));
                sum = mla_bb(sum, i32::from(taps[7]), i32::from(mirrored[0]));
                if let Some(slot) = output.get_mut(written) {
                    *slot = saturate_16(shift_round(sum, 15)) as i16;
                }
                written += 1;
                index_q16 += self.inverse_ratio_q16;
            }
            input = &input[taken..];
            if input.is_empty() {
                break;
            }
            buffer.copy_within(2 * taken..2 * taken + FIR_ORDER, 0);
        }
        self.fir
            .copy_from_slice(&buffer[2 * taken..2 * taken + FIR_ORDER]);
        written.min(output.len())
    }
}

/// Doubles the rate of `input` into `output` with two chains of three
/// all-pass sections (`silk_resampler_private_up2_HQ`).
fn up2(state: &mut [i32; 6], output: &mut [i16], input: &[i16]) {
    for (at, sample) in input.iter().enumerate() {
        let wide = i32::from(*sample) << 10;
        for (phase, coefficients) in [SILK_UP2_HQ_0, SILK_UP2_HQ_1].iter().enumerate() {
            let memory = &mut state[3 * phase..3 * phase + 3];
            let difference = wide.wrapping_sub(memory[0]);
            let step = mul_wb(difference, i32::from(coefficients[0]));
            let first = memory[0].wrapping_add(step);
            memory[0] = wide.wrapping_add(step);
            let difference = first.wrapping_sub(memory[1]);
            let step = mul_wb(difference, i32::from(coefficients[1]));
            let second = memory[1].wrapping_add(step);
            memory[1] = first.wrapping_add(step);
            let difference = second.wrapping_sub(memory[2]);
            let step = mla_wb(difference, difference, i32::from(coefficients[2]));
            let third = memory[2].wrapping_add(step);
            memory[2] = second.wrapping_add(step);
            output[2 * at + phase] = saturate_16(shift_round(third, 10)) as i16;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rate_makes_three_to_six_times_as_many_samples() {
        for (rate, factor) in [(8, 6), (12, 4), (16, 3)] {
            let mut resampler = Resampler::new(rate);
            let input: Vec<i16> = (0..rate * 20).map(|at| (at as i16 % 50) * 100).collect();
            let mut output = vec![0i16; 960];
            assert_eq!(resampler.run(&input, &mut output), input.len() * factor);
        }
    }

    #[test]
    fn a_steady_level_comes_out_steady() {
        let mut resampler = Resampler::new(16);
        let input = vec![8000i16; 320];
        let mut output = vec![0i16; 960];
        for _ in 0..3 {
            resampler.run(&input, &mut output);
        }
        assert!(
            output
                .iter()
                .all(|sample| (i32::from(*sample) - 8000).abs() < 80)
        );
    }
}
