//! The SILK layer of Opus (RFC 6716, section 4.2): linear prediction
//! for speech, at 8, 12 or 16 kHz inside, resampled to 48 kHz. Fixed
//! point throughout, as the reference decoder, whose output this
//! matches to the sample.
//!
//! Only frames that arrived are decoded: the redundant (LBRR) copies a
//! packet may carry of the frames before it are read past, and there
//! is no concealment of lost frames.

mod fixed;
mod frame;
mod lpc;
mod resample;

use self::fixed::{mla_wb, mul_bb, mul_wb, saturate_16, shift_round};
use self::frame::{Channel, Coding, MAX_FRAME};
use self::resample::Resampler;
use crate::io::opus::range::RangeDecoder;
use crate::io::opus::tables::{
    SILK_LBRR_FLAGS_2_ICDF, SILK_LBRR_FLAGS_3_ICDF, SILK_STEREO_ONLY_MID_ICDF,
    SILK_STEREO_PRED_JOINT_ICDF, SILK_STEREO_PRED_Q13, SILK_UNIFORM3_ICDF, SILK_UNIFORM5_ICDF,
};

/// The most samples one SILK frame becomes at 48 kHz: 20 ms.
pub const MAX_OUTPUT: usize = 960;

/// What the stereo prediction keeps between frames.
#[derive(Default)]
struct Stereo {
    previous_q13: [i32; 2],
    mid: [i16; 2],
    side: [i16; 2],
}

/// The SILK decoder of one Opus stream (`silk_Decode`).
pub struct Silk {
    channels: [Channel; 2],
    resamplers: [Resampler; 2],
    stereo: Stereo,
    /// The output channels: the Opus decoder's.
    api_channels: usize,
    /// The channels coded in the last packet.
    internal_channels: usize,
    previous_mid_only: bool,
}

/// What a packet says of its SILK frames.
#[derive(Clone, Copy)]
pub struct Layout {
    /// The channels the packet codes.
    pub channels: usize,
    /// The internal sample rate in kHz: 8, 12 or 16.
    pub rate_khz: usize,
    /// The duration of the Opus frame in milliseconds: 10, 20, 40 or 60.
    pub duration_ms: usize,
}

impl Silk {
    pub fn new(api_channels: usize) -> Silk {
        Silk {
            channels: [Channel::new(), Channel::new()],
            resamplers: [Resampler::default(), Resampler::default()],
            stereo: Stereo::default(),
            api_channels: api_channels.clamp(1, 2),
            internal_channels: 0,
            previous_mid_only: false,
        }
    }

    /// As before the first packet (`silk_InitDecoder`, with RFC 8251's
    /// reset of the stereo state).
    pub fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.reset();
        }
        self.stereo = Stereo::default();
        self.previous_mid_only = false;
        self.internal_channels = 0;
    }

    /// Decodes one SILK frame (10 or 20 ms) of the packet into `out`,
    /// one row a channel at 48 kHz; `first` for the first frame of the
    /// packet. Returns the samples written to each row.
    pub fn decode(
        &mut self,
        range: &mut RangeDecoder<'_>,
        layout: Layout,
        first: bool,
        out: &mut [[f32; MAX_OUTPUT]; 2],
    ) -> usize {
        let internal = layout.channels.clamp(1, 2);
        if first {
            for channel in self.channels.iter_mut().take(internal) {
                channel.frames_decoded = 0;
            }
        }
        if internal > self.internal_channels && self.internal_channels == 1 {
            self.channels[1].reset();
        }
        let stereo_to_mono = internal == 1
            && self.internal_channels == 2
            && layout.rate_khz == self.channels[0].sample_rate_khz;
        if self.channels[0].frames_decoded == 0 {
            let (frames, subframes) = match layout.duration_ms {
                10 => (1, 2),
                40 => (2, 4),
                60 => (3, 4),
                _ => (1, 4),
            };
            for at in 0..internal {
                let channel = &mut self.channels[at];
                channel.frames_per_packet = frames;
                let rate_changed = channel.sample_rate_khz != layout.rate_khz;
                channel.configure(layout.rate_khz, subframes);
                if rate_changed || !self.resamplers[at].is_for(layout.rate_khz) {
                    self.resamplers[at] = Resampler::new(layout.rate_khz);
                }
            }
        }
        if self.api_channels == 2
            && internal == 2
            && (self.internal_channels == 1 || self.internal_channels == 0)
        {
            self.stereo.previous_q13 = [0; 2];
            self.stereo.side = [0; 2];
            self.resamplers[1] = self.resamplers[0].clone();
        }
        self.internal_channels = internal;
        let mut prediction = [0i32; 2];
        let mut mid_only = false;
        if self.channels[0].frames_decoded == 0 {
            self.read_packet_flags(range, internal);
        }
        if internal == 2 {
            prediction = read_stereo_prediction(range);
            let index = self.channels[0].frames_decoded;
            if !self.channels[1].voice.get(index).copied().unwrap_or(false) {
                mid_only = range.icdf(&SILK_STEREO_ONLY_MID_ICDF, 8) == 1;
            }
        }
        if internal == 2 && !mid_only && self.previous_mid_only {
            self.channels[1].restart_side();
        }
        // Each channel's samples, two of the last frame's before them.
        let mut decoded = [[0i16; MAX_FRAME + 2]; 2];
        let mut length = self.channels[0].frame_length;
        for at in 0..internal {
            let has_side = !mid_only;
            if at == 0 || has_side {
                let index = self.channels[0].frames_decoded as isize - at as isize;
                let coding = if index <= 0 {
                    Coding::Independently
                } else if at > 0 && self.previous_mid_only {
                    Coding::IndependentlyNoLtpScaling
                } else {
                    Coding::Conditionally
                };
                let channel = &mut self.channels[at];
                length = channel.frame_length;
                channel.decode(range, coding, &mut decoded[at][2..2 + length]);
            } else {
                decoded[at][2..2 + length].fill(0);
            }
            self.channels[at].frames_decoded += 1;
        }
        if self.api_channels == 2 && internal == 2 {
            let rate = self.channels[0].sample_rate_khz;
            let (mid, side) = decoded.split_at_mut(1);
            mid_side_to_left_right(
                &mut self.stereo,
                &mut mid[0],
                &mut side[0],
                prediction,
                rate,
                length,
            );
        } else {
            decoded[0][..2].copy_from_slice(&self.stereo.mid);
            self.stereo
                .mid
                .copy_from_slice(&decoded[0][length..length + 2]);
        }
        let mut produced = 0;
        let mut resampled = [0i16; MAX_OUTPUT];
        for at in 0..self.api_channels.min(internal) {
            produced = self.resamplers[at].run(&decoded[at][1..1 + length], &mut resampled);
            for (target, sample) in out[at].iter_mut().zip(&resampled[..produced]) {
                *target = f32::from(*sample) * (1.0 / 32768.0);
            }
        }
        if self.api_channels == 2 && internal == 1 {
            if stereo_to_mono {
                produced = self.resamplers[1].run(&decoded[0][1..1 + length], &mut resampled);
                for (target, sample) in out[1].iter_mut().zip(&resampled[..produced]) {
                    *target = f32::from(*sample) * (1.0 / 32768.0);
                }
            } else {
                let (first, second) = out.split_at_mut(1);
                second[0][..produced].copy_from_slice(&first[0][..produced]);
            }
        }
        self.previous_mid_only = mid_only;
        produced
    }

    /// The packet's voice activity and redundancy flags, and past its
    /// redundant frames.
    fn read_packet_flags(&mut self, range: &mut RangeDecoder<'_>, internal: usize) {
        for channel in self.channels.iter_mut().take(internal) {
            for flag in channel.voice.iter_mut().take(channel.frames_per_packet) {
                *flag = range.bit_logp(1);
            }
            channel.has_redundancy = range.bit_logp(1);
        }
        for channel in self.channels.iter_mut().take(internal) {
            channel.redundancy = [false; 3];
            if !channel.has_redundancy {
                continue;
            }
            if channel.frames_per_packet == 1 {
                channel.redundancy[0] = true;
            } else {
                let table: &[u8] = if channel.frames_per_packet == 2 {
                    &SILK_LBRR_FLAGS_2_ICDF
                } else {
                    &SILK_LBRR_FLAGS_3_ICDF
                };
                let symbol = range.icdf(table, 8) + 1;
                for (index, flag) in channel.redundancy.iter_mut().enumerate() {
                    *flag = (symbol >> index) & 1 != 0;
                }
            }
        }
        let frames = self.channels[0].frames_per_packet;
        for index in 0..frames {
            for at in 0..internal {
                if !self.channels[at].redundancy[index] {
                    continue;
                }
                if internal == 2 && at == 0 {
                    read_stereo_prediction(range);
                    if !self.channels[1].redundancy[index] {
                        range.icdf(&SILK_STEREO_ONLY_MID_ICDF, 8);
                    }
                }
                let coding = if index > 0 && self.channels[at].redundancy[index - 1] {
                    Coding::Conditionally
                } else {
                    Coding::Independently
                };
                self.channels[at].skip_redundant(range, index, coding);
            }
        }
    }
}

/// The two stereo prediction weights, in Q13.
fn read_stereo_prediction(range: &mut RangeDecoder<'_>) -> [i32; 2] {
    let joint = range.icdf(&SILK_STEREO_PRED_JOINT_ICDF, 8) as i32;
    let mut indices = [[0i32; 3]; 2];
    indices[0][2] = joint / 5;
    indices[1][2] = joint - 5 * indices[0][2];
    for row in &mut indices {
        row[0] = range.icdf(&SILK_UNIFORM3_ICDF, 8) as i32;
        row[1] = range.icdf(&SILK_UNIFORM5_ICDF, 8) as i32;
    }
    let mut prediction = [0i32; 2];
    for (weight, row) in prediction.iter_mut().zip(indices.iter_mut()) {
        row[0] += 3 * row[2];
        let at = row[0].clamp(0, 14) as usize;
        let low = i32::from(SILK_STEREO_PRED_Q13[at]);
        let high = i32::from(SILK_STEREO_PRED_Q13[at + 1]);
        // 6554 = 0.5 / 5 in Q16.
        let step = mul_wb(high - low, 6554);
        *weight = low + mul_bb(step, 2 * row[1] + 1);
    }
    prediction[0] -= prediction[1];
    prediction
}

/// Undoes the stereo prediction and mid-side coding in place: `mid`
/// becomes the left channel and `side` the right, each with two samples
/// of the frame before first (`silk_stereo_MS_to_LR`).
fn mid_side_to_left_right(
    state: &mut Stereo,
    mid: &mut [i16; MAX_FRAME + 2],
    side: &mut [i16; MAX_FRAME + 2],
    prediction: [i32; 2],
    rate_khz: usize,
    length: usize,
) {
    mid[..2].copy_from_slice(&state.mid);
    side[..2].copy_from_slice(&state.side);
    state.mid.copy_from_slice(&mid[length..length + 2]);
    state.side.copy_from_slice(&side[length..length + 2]);
    let mut first = state.previous_q13[0];
    let mut second = state.previous_q13[1];
    let interpolation = (8 * rate_khz).min(length);
    let denominator_q16 = (1i32 << 16) / (8 * rate_khz as i32).max(1);
    let first_step = shift_round(mul_bb(prediction[0] - first, denominator_q16), 16);
    let second_step = shift_round(mul_bb(prediction[1] - second, denominator_q16), 16);
    for at in 0..length {
        if at < interpolation {
            first += first_step;
            second += second_step;
        } else {
            first = prediction[0];
            second = prediction[1];
        }
        let around = i32::from(mid[at]) + i32::from(mid[at + 2]) + (i32::from(mid[at + 1]) << 1);
        let mut sum = mla_wb(i32::from(side[at + 1]) << 8, around << 9, first);
        sum = mla_wb(sum, i32::from(mid[at + 1]) << 11, second);
        side[at + 1] = saturate_16(shift_round(sum, 8)) as i16;
    }
    state.previous_q13 = prediction;
    for at in 1..=length {
        let left = i32::from(mid[at]) + i32::from(side[at]);
        let right = i32::from(mid[at]) - i32::from(side[at]);
        mid[at] = saturate_16(left) as i16;
        side[at] = saturate_16(right) as i16;
    }
}
