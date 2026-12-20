//! One SILK frame of one channel (RFC 6716, sections 4.2.7.3 to
//! 4.2.7.9): its parameters as coded, then the excitation and the two
//! synthesis filters (long-term, for the pitch, and short-term, for the
//! spectral envelope), in the reference decoder's fixed point.

use super::fixed::{
    divide_q, inverse_q, log_to_linear, mla_bb, mla_wb, mul_wb, mul_ww, next_random, saturate_16,
    shift_round,
};
use super::lpc::{Codebook, MAX_ORDER, NARROW, QUANT_MAX_AMPLITUDE, WIDE, to_filter};
use crate::io::opus::range::RangeDecoder;
use crate::io::opus::tables::{
    SILK_DELTA_GAIN_ICDF, SILK_GAIN_ICDF, SILK_LAGS_STAGE2, SILK_LAGS_STAGE2_10_MS,
    SILK_LAGS_STAGE3, SILK_LAGS_STAGE3_10_MS, SILK_LSB_ICDF, SILK_LTP_FILTERS_0,
    SILK_LTP_FILTERS_1, SILK_LTP_FILTERS_2, SILK_LTP_GAIN_ICDF_0, SILK_LTP_GAIN_ICDF_1,
    SILK_LTP_GAIN_ICDF_2, SILK_LTP_PERIODICITY_ICDF, SILK_LTP_SCALE_ICDF, SILK_LTP_SCALES_Q14,
    SILK_NLSF_CB1_ICDF_NB_MB, SILK_NLSF_CB1_ICDF_WB, SILK_NLSF_CB2_ICDF_NB_MB,
    SILK_NLSF_CB2_ICDF_WB, SILK_NLSF_EXT_ICDF, SILK_NLSF_INTERPOLATION_ICDF,
    SILK_PITCH_CONTOUR_10_MS_ICDF, SILK_PITCH_CONTOUR_10_MS_NB_ICDF, SILK_PITCH_CONTOUR_ICDF,
    SILK_PITCH_CONTOUR_NB_ICDF, SILK_PITCH_DELTA_ICDF, SILK_PITCH_LAG_ICDF,
    SILK_PULSES_PER_BLOCK_ICDF, SILK_RATE_LEVELS_ICDF, SILK_SHELL_OFFSETS, SILK_SHELL_TABLE_0,
    SILK_SHELL_TABLE_1, SILK_SHELL_TABLE_2, SILK_SHELL_TABLE_3, SILK_SIGN_ICDF,
    SILK_TYPE_OFFSET_NO_VAD_ICDF, SILK_TYPE_OFFSET_VAD_ICDF, SILK_UNIFORM4_ICDF,
    SILK_UNIFORM6_ICDF, SILK_UNIFORM8_ICDF,
};

/// The most samples of a frame: 20 ms at 16 kHz.
pub const MAX_FRAME: usize = 320;
/// The most subframes of a frame.
const MAX_SUBFRAMES: usize = 4;
/// The taps of the long-term filter.
const LTP_ORDER: usize = 5;
/// The samples the long-term filter remembers: 20 ms at 16 kHz.
const MAX_LTP_MEMORY: usize = 320;

const NOT_ACTIVE: i32 = 0;
const VOICED: i32 = 2;

/// How a frame's first gain and long-term scaling are coded.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    Independently,
    /// Against the frame before, which is in the same packet.
    Conditionally,
    /// Independently, but the long-term state is known good.
    IndependentlyNoLtpScaling,
}

/// What a frame's header and parameters say.
#[derive(Default)]
struct Indices {
    signal_type: i32,
    offset_type: i32,
    gains: [i32; MAX_SUBFRAMES],
    lsf: [i32; MAX_ORDER + 1],
    interpolation: i32,
    lag_index: i32,
    contour: usize,
    periodicity: usize,
    ltp: [usize; MAX_SUBFRAMES],
    ltp_scale: usize,
    seed: i32,
}

/// The decoded parameters of one frame.
struct Control {
    gains_q16: [i32; MAX_SUBFRAMES],
    /// The filter of each half of the frame, in Q12.
    filters: [[i16; MAX_ORDER]; 2],
    pitch_lags: [i32; MAX_SUBFRAMES],
    ltp_q14: [i16; MAX_SUBFRAMES * LTP_ORDER],
    ltp_scale_q14: i32,
}

/// One channel's decoder.
pub struct Channel {
    pub sample_rate_khz: usize,
    pub frame_length: usize,
    subframes: usize,
    subframe_length: usize,
    ltp_memory: usize,
    order: usize,
    codebook: &'static Codebook,
    pub first_frame_after_reset: bool,
    previous_gain_q16: i32,
    last_gain_index: i32,
    previous_signal_type: i32,
    coded_previous_signal_type: i32,
    coded_previous_lag: i32,
    previous_lsf_q15: [i16; MAX_ORDER],
    lpc_state_q14: [i32; MAX_ORDER],
    /// The last output, for the long-term filter.
    output: [i16; MAX_LTP_MEMORY + MAX_FRAME],
    excitation_q14: [i32; MAX_FRAME],
    indices: Indices,
    /// Voice activity and redundancy flags of the frames of the packet.
    pub voice: [bool; 3],
    pub redundancy: [bool; 3],
    pub has_redundancy: bool,
    pub frames_per_packet: usize,
    pub frames_decoded: usize,
}

impl Channel {
    pub fn new() -> Channel {
        Channel {
            sample_rate_khz: 0,
            frame_length: 0,
            subframes: 4,
            subframe_length: 0,
            ltp_memory: 0,
            order: 10,
            codebook: &NARROW,
            first_frame_after_reset: true,
            previous_gain_q16: 65536,
            last_gain_index: 0,
            previous_signal_type: 0,
            coded_previous_signal_type: 0,
            coded_previous_lag: 0,
            previous_lsf_q15: [0; MAX_ORDER],
            lpc_state_q14: [0; MAX_ORDER],
            output: [0; MAX_LTP_MEMORY + MAX_FRAME],
            excitation_q14: [0; MAX_FRAME],
            indices: Indices::default(),
            voice: [false; 3],
            redundancy: [false; 3],
            has_redundancy: false,
            frames_per_packet: 1,
            frames_decoded: 0,
        }
    }

    /// As before the first frame (`silk_init_decoder`).
    pub fn reset(&mut self) {
        *self = Channel::new();
    }

    /// Clears what the side channel keeps when it starts again after
    /// frames that coded only the mid.
    pub fn restart_side(&mut self) {
        self.output.fill(0);
        self.lpc_state_q14 = [0; MAX_ORDER];
        self.last_gain_index = 10;
        self.previous_signal_type = NOT_ACTIVE;
        self.first_frame_after_reset = true;
    }

    /// Sets the internal rate and the frame's subframes
    /// (`silk_decoder_set_fs`), keeping the state when neither changes.
    pub fn configure(&mut self, sample_rate_khz: usize, subframes: usize) {
        self.subframes = subframes;
        self.subframe_length = 5 * sample_rate_khz;
        let frame_length = subframes * self.subframe_length;
        if self.sample_rate_khz != sample_rate_khz || self.frame_length != frame_length {
            if self.sample_rate_khz != sample_rate_khz {
                self.ltp_memory = 20 * sample_rate_khz;
                if sample_rate_khz == 16 {
                    self.order = 16;
                    self.codebook = &WIDE;
                } else {
                    self.order = 10;
                    self.codebook = &NARROW;
                }
                self.first_frame_after_reset = true;
                self.coded_previous_lag = 100;
                self.last_gain_index = 10;
                self.previous_signal_type = NOT_ACTIVE;
                self.output.fill(0);
                self.lpc_state_q14 = [0; MAX_ORDER];
            }
            self.sample_rate_khz = sample_rate_khz;
            self.frame_length = frame_length;
        }
    }

    /// Reads the frame's parameters without decoding it: the redundant
    /// frames of a packet are passed over this way.
    pub fn skip_redundant(&mut self, range: &mut RangeDecoder<'_>, index: usize, coding: Coding) {
        self.read_indices(range, index, true, coding);
        let mut pulses = [0i32; MAX_FRAME + 16];
        read_pulses(
            range,
            &mut pulses,
            self.indices.signal_type,
            self.indices.offset_type,
            self.frame_length,
        );
    }

    /// Decodes the next frame into `out` (`frame_length` samples).
    pub fn decode(&mut self, range: &mut RangeDecoder<'_>, coding: Coding, out: &mut [i16]) {
        let index = self.frames_decoded;
        self.read_indices(range, index, false, coding);
        let mut pulses = [0i32; MAX_FRAME + 16];
        read_pulses(
            range,
            &mut pulses,
            self.indices.signal_type,
            self.indices.offset_type,
            self.frame_length,
        );
        let control = self.parameters(coding);
        self.synthesize(&control, &pulses, out);
        self.previous_signal_type = self.indices.signal_type;
        self.first_frame_after_reset = false;
        let length = self.frame_length;
        let kept = self.ltp_memory - length;
        self.output.copy_within(length..length + kept, 0);
        self.output[kept..kept + length].copy_from_slice(&out[..length]);
    }

    fn read_indices(
        &mut self,
        range: &mut RangeDecoder<'_>,
        index: usize,
        redundant: bool,
        coding: Coding,
    ) {
        let active = redundant || self.voice.get(index).copied().unwrap_or(false);
        let kind = if active {
            range.icdf(&SILK_TYPE_OFFSET_VAD_ICDF, 8) as i32 + 2
        } else {
            range.icdf(&SILK_TYPE_OFFSET_NO_VAD_ICDF, 8) as i32
        };
        let indices = &mut self.indices;
        indices.signal_type = kind >> 1;
        indices.offset_type = kind & 1;
        let signal_type = indices.signal_type as usize;
        if coding == Coding::Conditionally {
            indices.gains[0] = range.icdf(&SILK_DELTA_GAIN_ICDF, 8) as i32;
        } else {
            let row = &SILK_GAIN_ICDF[8 * signal_type.min(2)..];
            indices.gains[0] = (range.icdf(row, 8) as i32) << 3;
            indices.gains[0] += range.icdf(&SILK_UNIFORM8_ICDF, 8) as i32;
        }
        for gain in indices.gains.iter_mut().take(self.subframes).skip(1) {
            *gain = range.icdf(&SILK_DELTA_GAIN_ICDF, 8) as i32;
        }
        let wide = self.order == 16;
        let first_stage: &[u8] = if wide {
            &SILK_NLSF_CB1_ICDF_WB
        } else {
            &SILK_NLSF_CB1_ICDF_NB_MB
        };
        let models: &[u8] = if wide {
            &SILK_NLSF_CB2_ICDF_WB
        } else {
            &SILK_NLSF_CB2_ICDF_NB_MB
        };
        let first = range.icdf(&first_stage[(signal_type >> 1) * 32..], 8);
        indices.lsf[0] = first as i32;
        let (model_starts, _) = self.codebook.unpack(first);
        for at in 0..self.order {
            let model = models.get(model_starts[at]..).unwrap_or(&[0]);
            let mut value = range.icdf(model, 8) as i32;
            if value == 0 {
                value -= range.icdf(&SILK_NLSF_EXT_ICDF, 8) as i32;
            } else if value == 2 * QUANT_MAX_AMPLITUDE {
                value += range.icdf(&SILK_NLSF_EXT_ICDF, 8) as i32;
            }
            indices.lsf[at + 1] = value - QUANT_MAX_AMPLITUDE;
        }
        indices.interpolation = if self.subframes == MAX_SUBFRAMES {
            range.icdf(&SILK_NLSF_INTERPOLATION_ICDF, 8) as i32
        } else {
            4
        };
        if indices.signal_type == VOICED {
            let mut absolute = true;
            if coding == Coding::Conditionally && self.coded_previous_signal_type == VOICED {
                let delta = range.icdf(&SILK_PITCH_DELTA_ICDF, 8) as i32;
                if delta > 0 {
                    indices.lag_index = self.coded_previous_lag + delta - 9;
                    absolute = false;
                }
            }
            if absolute {
                let high = range.icdf(&SILK_PITCH_LAG_ICDF, 8) as i32;
                let low_table: &[u8] = match self.sample_rate_khz {
                    16 => &SILK_UNIFORM8_ICDF,
                    12 => &SILK_UNIFORM6_ICDF,
                    _ => &SILK_UNIFORM4_ICDF,
                };
                indices.lag_index = high * (self.sample_rate_khz as i32 >> 1);
                indices.lag_index += range.icdf(low_table, 8) as i32;
            }
            self.coded_previous_lag = indices.lag_index;
            let contours: &[u8] = match (self.sample_rate_khz == 8, self.subframes == 4) {
                (true, true) => &SILK_PITCH_CONTOUR_NB_ICDF,
                (true, false) => &SILK_PITCH_CONTOUR_10_MS_NB_ICDF,
                (false, true) => &SILK_PITCH_CONTOUR_ICDF,
                (false, false) => &SILK_PITCH_CONTOUR_10_MS_ICDF,
            };
            indices.contour = range.icdf(contours, 8);
            indices.periodicity = range.icdf(&SILK_LTP_PERIODICITY_ICDF, 8).min(2);
            let filters: &[u8] = match indices.periodicity {
                0 => &SILK_LTP_GAIN_ICDF_0,
                1 => &SILK_LTP_GAIN_ICDF_1,
                _ => &SILK_LTP_GAIN_ICDF_2,
            };
            for filter in indices.ltp.iter_mut().take(self.subframes) {
                *filter = range.icdf(filters, 8);
            }
            indices.ltp_scale = if coding == Coding::Independently {
                range.icdf(&SILK_LTP_SCALE_ICDF, 8)
            } else {
                0
            };
        }
        self.coded_previous_signal_type = indices.signal_type;
        indices.seed = range.icdf(&SILK_UNIFORM4_ICDF, 8) as i32;
    }

    /// Section 4.2.7.4 to 4.2.7.6: gains, filters, pitch.
    fn parameters(&mut self, coding: Coding) -> Control {
        let mut control = Control {
            gains_q16: [0; MAX_SUBFRAMES],
            filters: [[0; MAX_ORDER]; 2],
            pitch_lags: [0; MAX_SUBFRAMES],
            ltp_q14: [0; MAX_SUBFRAMES * LTP_ORDER],
            ltp_scale_q14: 0,
        };
        // Gains.
        let conditional = coding == Coding::Conditionally;
        let mut previous = self.last_gain_index;
        for subframe in 0..self.subframes {
            let index = self.indices.gains[subframe];
            if subframe == 0 && !conditional {
                previous = index.max(previous - 16);
            } else {
                let step = index - 4;
                let threshold = 2 * 36 - 64 + previous;
                if step > threshold {
                    previous += (step << 1) - threshold;
                } else {
                    previous += step;
                }
            }
            previous = previous.clamp(0, 63);
            // 1907825 = 65536 * ((88 - 2) * 128 / 6) / 63; 2090 the offset.
            let log = (mul_wb(1_907_825, previous) + 2090).min(3967);
            control.gains_q16[subframe] = log_to_linear(log);
        }
        self.last_gain_index = previous;
        // Filters.
        let order = self.order;
        let mut lsf = [0i16; MAX_ORDER];
        self.codebook.decode(&self.indices.lsf, &mut lsf);
        to_filter(&lsf[..order], &mut control.filters[1]);
        if self.first_frame_after_reset {
            self.indices.interpolation = 4;
        }
        if self.indices.interpolation < 4 {
            let mut blended = [0i16; MAX_ORDER];
            for at in 0..order {
                let before = i32::from(self.previous_lsf_q15[at]);
                let now = i32::from(lsf[at]);
                blended[at] =
                    (before + ((self.indices.interpolation * (now - before)) >> 2)) as i16;
            }
            to_filter(&blended[..order], &mut control.filters[0]);
        } else {
            control.filters[0] = control.filters[1];
        }
        self.previous_lsf_q15 = lsf;
        // Pitch.
        if self.indices.signal_type == VOICED {
            let rate = self.sample_rate_khz as i32;
            let (contours, columns): (&[i8], usize) = match (rate == 8, self.subframes == 4) {
                (true, true) => (&SILK_LAGS_STAGE2, 11),
                (true, false) => (&SILK_LAGS_STAGE2_10_MS, 3),
                (false, true) => (&SILK_LAGS_STAGE3, 34),
                (false, false) => (&SILK_LAGS_STAGE3_10_MS, 12),
            };
            let shortest = 2 * rate;
            let longest = 18 * rate;
            let lag = shortest + self.indices.lag_index;
            let contour = self.indices.contour.min(columns - 1);
            let lags = control.pitch_lags.iter_mut().take(self.subframes);
            for (subframe, pitch_lag) in lags.enumerate() {
                let offset = contours
                    .get(subframe * columns + contour)
                    .copied()
                    .unwrap_or(0);
                *pitch_lag = (lag + i32::from(offset)).clamp(shortest, longest);
            }
            let filters: &[i8] = match self.indices.periodicity {
                0 => &SILK_LTP_FILTERS_0,
                1 => &SILK_LTP_FILTERS_1,
                _ => &SILK_LTP_FILTERS_2,
            };
            for subframe in 0..self.subframes {
                let row = self.indices.ltp[subframe] * LTP_ORDER;
                for tap in 0..LTP_ORDER {
                    let value = filters.get(row + tap).copied().unwrap_or(0);
                    control.ltp_q14[subframe * LTP_ORDER + tap] = (i16::from(value)) << 7;
                }
            }
            control.ltp_scale_q14 = i32::from(SILK_LTP_SCALES_Q14[self.indices.ltp_scale.min(2)]);
        } else {
            self.indices.periodicity = 0;
        }
        control
    }

    /// Section 4.2.7.9: the excitation through the long-term and the
    /// short-term filter (`silk_decode_core`).
    fn synthesize(&mut self, control: &Control, pulses: &[i32], out: &mut [i16]) {
        const OFFSETS_Q10: [[i32; 2]; 2] = [[100, 240], [32, 100]];
        let indices = &self.indices;
        let offset_q10 = OFFSETS_Q10[(indices.signal_type >> 1).clamp(0, 1) as usize]
            [indices.offset_type.clamp(0, 1) as usize];
        let interpolated = indices.interpolation < 4;
        let mut seed = indices.seed;
        let length = self.frame_length;
        for (excitation, pulse) in self.excitation_q14[..length].iter_mut().zip(pulses) {
            seed = next_random(seed);
            let mut value = pulse.wrapping_shl(14);
            if value > 0 {
                value -= 80 << 4;
            } else if value < 0 {
                value += 80 << 4;
            }
            value = value.wrapping_add(offset_q10 << 4);
            if seed < 0 {
                value = value.wrapping_neg();
            }
            *excitation = value;
            seed = seed.wrapping_add(*pulse);
        }
        let order = self.order;
        let subframe_length = self.subframe_length;
        let ltp_memory = self.ltp_memory;
        let mut lpc = [0i32; MAX_FRAME / 2 + MAX_ORDER];
        lpc[..MAX_ORDER].copy_from_slice(&self.lpc_state_q14);
        let mut ltp_input = [0i16; MAX_LTP_MEMORY + MAX_FRAME];
        let mut ltp_q15 = [0i32; 2 * MAX_FRAME];
        let mut residual = [0i32; MAX_FRAME / 4];
        let mut ltp_at = ltp_memory;
        let mut lag = 0usize;
        for subframe in 0..self.subframes {
            let filter = &control.filters[subframe >> 1];
            let taps = &control.ltp_q14[subframe * LTP_ORDER..(subframe + 1) * LTP_ORDER];
            let gain_q16 = control.gains_q16[subframe];
            let gain_q10 = gain_q16 >> 6;
            let mut inverse_gain_q31 = inverse_q(gain_q16, 47);
            let adjustment_q16 = if gain_q16 != self.previous_gain_q16 {
                let adjustment = divide_q(self.previous_gain_q16, gain_q16, 16);
                for state in lpc[..MAX_ORDER].iter_mut() {
                    *state = mul_ww(adjustment, *state);
                }
                adjustment
            } else {
                1 << 16
            };
            self.previous_gain_q16 = gain_q16;
            let excitation_start = subframe * subframe_length;
            let voiced = indices.signal_type == VOICED;
            if voiced {
                lag = usize::try_from(control.pitch_lags[subframe]).unwrap_or(0);
                if subframe == 0 || (subframe == 2 && interpolated) {
                    // Re-whiten the last output with this subframe's filter.
                    let start = ltp_memory.saturating_sub(lag + order + LTP_ORDER / 2);
                    if subframe == 2 {
                        let done = 2 * subframe_length;
                        self.output[ltp_memory..ltp_memory + done].copy_from_slice(&out[..done]);
                    }
                    let source_start = start + subframe * subframe_length;
                    analysis_filter(
                        &mut ltp_input[start..ltp_memory],
                        &self.output[source_start..source_start + ltp_memory - start],
                        &filter[..order],
                    );
                    if subframe == 0 {
                        inverse_gain_q31 = mul_wb(inverse_gain_q31, control.ltp_scale_q14) << 2;
                    }
                    for back in 0..(lag + LTP_ORDER / 2).min(ltp_at) {
                        let sample = i32::from(ltp_input[ltp_memory - back - 1]);
                        ltp_q15[ltp_at - back - 1] = mul_wb(inverse_gain_q31, sample);
                    }
                } else if adjustment_q16 != 1 << 16 {
                    for back in 0..(lag + LTP_ORDER / 2).min(ltp_at) {
                        let at = ltp_at - back - 1;
                        ltp_q15[at] = mul_ww(adjustment_q16, ltp_q15[at]);
                    }
                }
            }
            let excitation =
                &self.excitation_q14[excitation_start..excitation_start + subframe_length];
            let residual = &mut residual[..subframe_length];
            if voiced {
                for (at, (value, excited)) in residual.iter_mut().zip(excitation).enumerate() {
                    let centre = (ltp_at + at + LTP_ORDER / 2).wrapping_sub(lag);
                    let mut prediction = 2i32;
                    for (tap, weight) in taps.iter().enumerate() {
                        let source = ltp_q15.get(centre.wrapping_sub(tap)).copied().unwrap_or(0);
                        prediction = mla_wb(prediction, source, i32::from(*weight));
                    }
                    *value = excited.wrapping_add(prediction.wrapping_shl(1));
                    if let Some(slot) = ltp_q15.get_mut(ltp_at + at) {
                        *slot = value.wrapping_shl(1);
                    }
                }
                ltp_at += subframe_length;
            } else {
                residual.copy_from_slice(excitation);
            }
            let target = &mut out[excitation_start..excitation_start + subframe_length];
            // The orders a frame has, with the taps unrolled.
            match order {
                10 => synthesis_filter::<10>(&mut lpc, filter, residual, target, gain_q10),
                16 => synthesis_filter::<16>(&mut lpc, filter, residual, target, gain_q10),
                _ => {
                    for (at, (sample, value)) in target.iter_mut().zip(residual.iter()).enumerate()
                    {
                        let mut prediction = (order >> 1) as i32;
                        for (tap, weight) in filter[..order].iter().enumerate() {
                            let state = lpc[MAX_ORDER + at - tap - 1];
                            prediction = mla_wb(prediction, state, i32::from(*weight));
                        }
                        let state = value.wrapping_add(prediction.wrapping_shl(4));
                        lpc[MAX_ORDER + at] = state;
                        let scaled = shift_round(mul_ww(state, gain_q10), 8);
                        *sample = saturate_16(scaled) as i16;
                    }
                }
            }
            lpc.copy_within(subframe_length..subframe_length + MAX_ORDER, 0);
        }
        self.lpc_state_q14.copy_from_slice(&lpc[..MAX_ORDER]);
    }
}

/// The short-term synthesis filter of one subframe, of `ORDER` taps:
/// each sample of `residual` plus the prediction from the `ORDER` before
/// it (in `lpc` after its first `MAX_ORDER - ORDER`), scaled by the gain
/// into `target`.
fn synthesis_filter<const ORDER: usize>(
    lpc: &mut [i32],
    filter: &[i16],
    residual: &[i32],
    target: &mut [i16],
    gain_q10: i32,
) {
    let Some(weights) = filter
        .get(..ORDER)
        .and_then(|taps| <&[i16; ORDER]>::try_from(taps).ok())
    else {
        return;
    };
    for (at, (sample, value)) in target.iter_mut().zip(residual).enumerate() {
        let end = MAX_ORDER + at;
        let Some(window) = lpc
            .get(end - ORDER..end)
            .and_then(|states| <&[i32; ORDER]>::try_from(states).ok())
        else {
            return;
        };
        let mut prediction = (ORDER >> 1) as i32;
        for (state, weight) in window.iter().rev().zip(weights) {
            prediction = mla_wb(prediction, *state, i32::from(*weight));
        }
        let state = value.wrapping_add(prediction.wrapping_shl(4));
        if let Some(slot) = lpc.get_mut(end) {
            *slot = state;
        }
        let scaled = shift_round(mul_ww(state, gain_q10), 8);
        *sample = saturate_16(scaled) as i16;
    }
}

/// The prediction residual of `input` through `filter`
/// (`silk_LPC_analysis_filter`): the first `order` outputs are zero.
fn analysis_filter(output: &mut [i16], input: &[i16], filter: &[i16]) {
    let order = filter.len();
    let length = output.len().min(input.len());
    for at in 0..length {
        if at < order {
            output[at] = 0;
            continue;
        }
        let mut prediction = 0i32;
        for (tap, weight) in filter.iter().enumerate() {
            prediction = mla_bb(
                prediction,
                i32::from(input[at - tap - 1]),
                i32::from(*weight),
            );
        }
        let scaled = (i32::from(input[at]) << 12).wrapping_sub(prediction);
        output[at] = saturate_16(shift_round(scaled, 12)) as i16;
    }
}

/// How `total` pulses split between two halves, from `table` (section
/// 4.2.7.8.2).
fn split(range: &mut RangeDecoder<'_>, total: i32, table: &[u8]) -> (i32, i32) {
    if total <= 0 {
        return (0, 0);
    }
    let start = usize::from(SILK_SHELL_OFFSETS[total.min(16) as usize]);
    let first = range.icdf(table.get(start..).unwrap_or(&[0]), 8) as i32;
    (first, total - first)
}

/// The 16 pulses of a block that holds `total` of them.
fn shell_block(range: &mut RangeDecoder<'_>, block: &mut [i32], total: i32) {
    let (eights_low, eights_high) = split(range, total, &SILK_SHELL_TABLE_3);
    let mut fours = [0i32; 4];
    let mut pairs = [0i32; 8];
    for (half, eights) in [eights_low, eights_high].into_iter().enumerate() {
        let (low, high) = split(range, eights, &SILK_SHELL_TABLE_2);
        fours[2 * half] = low;
        fours[2 * half + 1] = high;
        for quarter in 0..2 {
            let four = fours[2 * half + quarter];
            let (low, high) = split(range, four, &SILK_SHELL_TABLE_1);
            let at = 4 * half + 2 * quarter;
            pairs[at] = low;
            pairs[at + 1] = high;
            for eighth in 0..2 {
                let pair = pairs[at + eighth];
                let (low, high) = split(range, pair, &SILK_SHELL_TABLE_0);
                let sample = 2 * (at + eighth);
                block[sample] = low;
                block[sample + 1] = high;
            }
        }
    }
}

/// Section 4.2.7.8: the frame's quantized excitation.
fn read_pulses(
    range: &mut RangeDecoder<'_>,
    pulses: &mut [i32],
    signal_type: i32,
    offset_type: i32,
    frame_length: usize,
) {
    const BLOCK: usize = 16;
    let rate_row = 9 * (signal_type >> 1).clamp(0, 1) as usize;
    let rate_level = range.icdf(&SILK_RATE_LEVELS_ICDF[rate_row..], 8).min(9);
    let blocks = frame_length.div_ceil(BLOCK).min(20);
    let mut sums = [0i32; 20];
    let mut shifts = [0u32; 20];
    for block in 0..blocks {
        let mut row = &SILK_PULSES_PER_BLOCK_ICDF[18 * rate_level..];
        loop {
            sums[block] = range.icdf(row, 8) as i32;
            if sums[block] != 17 {
                break;
            }
            shifts[block] += 1;
            let skip = usize::from(shifts[block] == 10);
            row = &SILK_PULSES_PER_BLOCK_ICDF[18 * 9 + skip..];
            if shifts[block] > 10 {
                break;
            }
        }
    }
    for block in 0..blocks {
        let samples = &mut pulses[block * BLOCK..(block + 1) * BLOCK];
        if sums[block] > 0 {
            shell_block(range, samples, sums[block]);
        } else {
            samples.fill(0);
        }
    }
    for block in 0..blocks {
        if shifts[block] == 0 {
            continue;
        }
        for sample in pulses[block * BLOCK..(block + 1) * BLOCK].iter_mut() {
            let mut magnitude = *sample;
            for _ in 0..shifts[block] {
                magnitude = (magnitude << 1) + range.icdf(&SILK_LSB_ICDF, 8) as i32;
            }
            *sample = magnitude;
        }
        sums[block] |= (shifts[block] as i32) << 5;
    }
    // The signs.
    let row = 7 * (offset_type + 2 * signal_type).clamp(0, 5) as usize;
    let probabilities = &SILK_SIGN_ICDF[row..row + 7];
    let sign_blocks = (frame_length + BLOCK / 2) >> 4;
    for block in 0..sign_blocks.min(blocks) {
        let total = sums[block];
        if total <= 0 {
            continue;
        }
        let model = [probabilities[(total & 0x1F).min(6) as usize], 0];
        for sample in pulses[block * BLOCK..(block + 1) * BLOCK].iter_mut() {
            if *sample > 0 && range.icdf(&model, 8) == 0 {
                *sample = -*sample;
            }
        }
    }
}
