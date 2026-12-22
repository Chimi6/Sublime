//! High frequency generation (ISO/IEC 14496-3, 4.6.18.6) and
//! adjustment (4.6.18.7): the low band's QMF samples whitened and
//! copied up in patches, then each envelope's bands brought to the
//! energy the stream gives them, with the limiter, the noise floor and
//! the added sinusoids; and around them the dequantisation of what was
//! read and the gathering of one frame's QMF samples for synthesis.

use super::bands::Bands;
use super::tables::NOISE;
use super::{
    ADJUST_OFFSET, ChannelData, Complex, Element, HIGH_BANDS, Header, LOW_SLOTS, MAX_ENVELOPES,
    OUT_SLOTS, SLOTS, Scratch,
};

/// The slot the high band's generator starts the frame at (t_HFGen).
const GENERATOR_OFFSET: usize = 8;

/// The noise floors' offset (NOISE_FLOOR_OFFSET).
const NOISE_OFFSET: i32 = 6;

/// 2^x for an integer x, exactly, as a float: zero below the smallest
/// subnormal and infinity above the largest.
fn exp2_int(power: i32) -> f32 {
    if (-126..=127).contains(&power) {
        return f32::from_bits(((power + 127) as u32) << 23);
    }
    if power > 127 {
        return f32::INFINITY;
    }
    if power > -150 {
        return f32::from_bits(1u32 << (power + 149));
    }
    0.0
}

/// 2^(value / 2) for the half-step envelope scales.
fn exp2_half(value: i32, offset: i32) -> f32 {
    let whole = exp2_int((value >> 1) + offset);
    if value & 1 == 0 {
        whole
    } else {
        (f64::from(whole) * std::f64::consts::SQRT_2) as f32
    }
}

/// The sum of squares of `values`, in the reference decoder's order:
/// two running sums, of the real and of the imaginary parts.
fn sum_squares(values: &[Complex]) -> f32 {
    let mut real = 0.0f32;
    let mut imaginary = 0.0f32;
    for pair in values.chunks(2) {
        for value in pair {
            real += value[0] * value[0];
            imaginary += value[1] * value[1];
        }
    }
    real + imaginary
}

impl Element {
    /// Dequantisation and, for a coupled pair, the stereo decoding of
    /// the envelopes and noise floors (4.6.18.3.5).
    pub(super) fn dequantise(&mut self) {
        let Some(bands) = self.bands.as_ref() else {
            return;
        };
        let noise_count = bands.noise_count();
        if self.pair && self.coupling {
            let [first, second] = &mut self.data;
            let pan_offset = if first.amp_res { 12 } else { 24 };
            for envelope in 1..=first.num_env {
                let count = bands.count(first.freq_res[envelope]).min(HIGH_BANDS);
                for band in 0..count {
                    let level = first.env_q[envelope][band];
                    let balance = pan_offset - second.env_q[envelope][band];
                    let (mut level, ratio) = if first.amp_res {
                        (exp2_int(level + 7), exp2_int(balance))
                    } else {
                        (exp2_half(level, 7), exp2_half(balance, 0))
                    };
                    if level > 1e20 {
                        level = 1.0;
                    }
                    let factor = level / (1.0 + ratio);
                    first.env[envelope][band] = factor;
                    second.env[envelope][band] = factor * ratio;
                }
            }
            for floor in 1..=first.num_noise {
                for band in 0..noise_count {
                    let level = exp2_int(NOISE_OFFSET - first.noise_q[floor][band] + 1);
                    let ratio = exp2_int(12 - second.noise_q[floor][band]);
                    let factor = level / (1.0 + ratio);
                    first.noise[floor][band] = factor;
                    second.noise[floor][band] = factor * ratio;
                }
            }
            return;
        }
        let channels = if self.pair { 2 } else { 1 };
        for data in self.data.iter_mut().take(channels) {
            for envelope in 1..=data.num_env {
                let count = bands.count(data.freq_res[envelope]).min(HIGH_BANDS);
                for band in 0..count {
                    let quantised = data.env_q[envelope][band];
                    let mut value = if data.amp_res {
                        exp2_int(quantised + 6)
                    } else {
                        exp2_half(quantised, 6)
                    };
                    if value > 1e20 {
                        value = 1.0;
                    }
                    data.env[envelope][band] = value;
                }
            }
            for floor in 1..=data.num_noise {
                for band in 0..noise_count {
                    data.noise[floor][band] = exp2_int(NOISE_OFFSET - data.noise_q[floor][band]);
                }
            }
        }
    }

    /// The low band of one channel for the generator: this frame's 32
    /// slots after 8 of the last frame's (each below its frame's kx).
    pub(super) fn low_band(&mut self, channel: usize) {
        let data = &self.data[channel];
        let low = &mut self.scratch.x_low;
        for band in low.iter_mut() {
            band.fill([0.0; 2]);
        }
        let now = self.kx[1].min(32);
        for (band, slots) in low.iter_mut().enumerate().take(now) {
            for (slot, target) in slots[GENERATOR_OFFSET..].iter_mut().enumerate() {
                *target = data.w_now[slot][band];
            }
        }
        let before = self.kx[0].min(32);
        for (band, slots) in low.iter_mut().enumerate().take(before) {
            for (slot, target) in slots[..GENERATOR_OFFSET].iter_mut().enumerate() {
                *target = data.w_last[slot + SLOTS - GENERATOR_OFFSET][band];
            }
        }
    }

    /// The frame's QMF samples for synthesis (4.6.18.8): the low band
    /// and the adjusted high band, with the slots the last frame's last
    /// envelope reaches into this one taken from that frame.
    pub(super) fn gather(&mut self, channel: usize) {
        let data = &self.data[channel];
        let scratch = &mut self.scratch;
        let planes = &mut scratch.x[channel];
        let carried = (2 * data.t_env_old)
            .saturating_sub(SLOTS)
            .min(OUT_SLOTS - SLOTS);
        let [real, imaginary] = &mut **planes;
        let low = &scratch.x_low;
        let (kx_last, m_last) = (self.kx[0].min(32), self.m[0]);
        let (kx_now, m_now) = (self.kx[1].min(32), self.m[1]);
        // Each slot's bands from the low band, from the high band, and
        // past both nothing.
        for slot in 0..OUT_SLOTS {
            let (kx, high_end) = if slot < carried {
                (kx_last, (kx_last + m_last).min(64))
            } else if slot < SLOTS {
                (kx_now, (kx_now + m_now).min(64))
            } else {
                (kx_now, kx_now)
            };
            let high = if slot < carried {
                &data.y_last[slot + SLOTS]
            } else {
                &data.y_now[slot.min(OUT_SLOTS - 1)]
            };
            let (row_re, row_im) = (&mut real[slot], &mut imaginary[slot]);
            for band in kx..high_end {
                row_re[band] = high[band][0];
                row_im[band] = high[band][1];
            }
            row_re[high_end..].fill(0.0);
            row_im[high_end..].fill(0.0);
        }
        for (band, values) in low.iter().enumerate() {
            let from = if band < kx_now { carried } else { OUT_SLOTS };
            let to = if band < kx_last { carried } else { 0 };
            for slot in 0..to {
                real[slot][band] = values[slot + ADJUST_OFFSET][0];
                imaginary[slot][band] = values[slot + ADJUST_OFFSET][1];
            }
            for slot in from..OUT_SLOTS {
                real[slot][band] = values[slot + ADJUST_OFFSET][0];
                imaginary[slot][band] = values[slot + ADJUST_OFFSET][1];
            }
        }
    }
}

/// The linear predictor of each low band (4.6.18.6.2): its two
/// coefficients from the band's covariances.
pub(super) fn inverse_filter(scratch: &mut Scratch, k0: usize) {
    for band in 0..k0.min(32) {
        let x = &scratch.x_low[band];
        // The sums over slots 1 to 37, in four running sums each (the
        // slots taken in turn), so that they do not wait on each other.
        let mut lanes = [[0.0f32; 4]; 5];
        let mut accumulate = |index: usize, lane: usize| {
            let here = x[index];
            let next = x[index + 1];
            let after = x[index + 2];
            lanes[0][lane] += here[0] * here[0] + here[1] * here[1];
            lanes[1][lane] += here[0] * next[0] + here[1] * next[1];
            lanes[2][lane] += here[0] * next[1] - here[1] * next[0];
            lanes[3][lane] += here[0] * after[0] + here[1] * after[1];
            lanes[4][lane] += here[0] * after[1] - here[1] * after[0];
        };
        // Slots 1 to 36 four at a time, then slot 37.
        for base in (1..LOW_SLOTS - 3).step_by(4) {
            accumulate(base, 0);
            accumulate(base + 1, 1);
            accumulate(base + 2, 2);
            accumulate(base + 3, 3);
        }
        accumulate(LOW_SLOTS - 3, 0);
        let total = |sums: &[f32; 4]| (sums[0] + sums[1]) + (sums[2] + sums[3]);
        let real_sum0 = total(&lanes[0]);
        let real_sum1 = total(&lanes[1]);
        let imag_sum1 = total(&lanes[2]);
        let real_sum2 = x[0][0] * x[2][0] + x[0][1] * x[2][1] + total(&lanes[3]);
        let imag_sum2 = x[0][0] * x[2][1] - x[0][1] * x[2][0] + total(&lanes[4]);
        // phi[i][j] of the standard, by the reference decoder's names:
        // phi_0_1 = phi(0, 1) etc.
        let phi_2_0 = [real_sum2, imag_sum2];
        let phi_1_1_real = real_sum0 + x[0][0] * x[0][0] + x[0][1] * x[0][1];
        let phi_0_0_real = real_sum0 + x[38][0] * x[38][0] + x[38][1] * x[38][1];
        let phi_1_0 = [
            real_sum1 + x[0][0] * x[1][0] + x[0][1] * x[1][1],
            imag_sum1 + x[0][0] * x[1][1] - x[0][1] * x[1][0],
        ];
        let phi_0_1 = [
            real_sum1 + x[38][0] * x[39][0] + x[38][1] * x[39][1],
            imag_sum1 + x[38][0] * x[39][1] - x[38][1] * x[39][0],
        ];
        let determinant = phi_1_1_real * phi_0_0_real
            - (phi_1_0[0] * phi_1_0[0] + phi_1_0[1] * phi_1_0[1]) / 1.000001;
        let mut alpha1 = [0.0f32; 2];
        if determinant != 0.0 {
            let real =
                phi_0_1[0] * phi_1_0[0] - phi_0_1[1] * phi_1_0[1] - phi_2_0[0] * phi_0_0_real;
            let imaginary =
                phi_0_1[0] * phi_1_0[1] + phi_0_1[1] * phi_1_0[0] - phi_2_0[1] * phi_0_0_real;
            alpha1 = [real / determinant, imaginary / determinant];
        }
        let mut alpha0 = [0.0f32; 2];
        if phi_0_0_real != 0.0 {
            let real = phi_0_1[0] + alpha1[0] * phi_1_0[0] + alpha1[1] * phi_1_0[1];
            let imaginary = phi_0_1[1] + alpha1[1] * phi_1_0[0] - alpha1[0] * phi_1_0[1];
            alpha0 = [-real / phi_0_0_real, -imaginary / phi_0_0_real];
        }
        let too_large = alpha1[0] * alpha1[0] + alpha1[1] * alpha1[1] >= 16.0
            || alpha0[0] * alpha0[0] + alpha0[1] * alpha0[1] >= 16.0;
        if too_large {
            alpha0 = [0.0; 2];
            alpha1 = [0.0; 2];
        }
        scratch.alpha0[band] = alpha0;
        scratch.alpha1[band] = alpha1;
    }
}

/// The chirp factors of each noise band (4.6.18.6.2), from this
/// frame's inverse filtering levels and the last's.
pub(super) fn chirp(data: &mut ChannelData, noise_count: usize) {
    const LEVELS: [f32; 4] = [0.0, 0.75, 0.9, 0.98];
    for band in 0..noise_count.min(5) {
        let now = data.invf[0][band];
        let before = data.invf[1][band];
        let mut factor = if now + before == 1 {
            0.6
        } else {
            LEVELS[usize::from(now & 3)]
        };
        let previous = data.bw[band];
        if factor < previous {
            factor = 0.75 * factor + 0.25 * previous;
        } else {
            factor = 0.90625 * factor + 0.09375 * previous;
        }
        data.bw[band] = if factor < 0.015625 { 0.0 } else { factor };
    }
}

/// The high band (4.6.18.6.3): each patch's low bands, filtered.
pub(super) fn generate(
    scratch: &mut Scratch,
    data: &ChannelData,
    bands: &Bands,
    kx: usize,
    m: usize,
) {
    let start = ADJUST_OFFSET + 2 * data.t_env[0];
    let end = (ADJUST_OFFSET + 2 * data.t_env[data.num_env]).min(LOW_SLOTS);
    let noise_count = bands.noise_count();
    let mut band = kx;
    let mut group = 0usize;
    for (width, first) in bands.patch_widths.iter().zip(&bands.patch_starts) {
        for step in 0..*width {
            let source = first + step;
            if band >= 64 || source >= 32 {
                return;
            }
            while group <= noise_count && band >= bands.noise[group] {
                group += 1;
            }
            let chirp = data.bw[group.saturating_sub(1).min(4)];
            let a1 = scratch.alpha1[source];
            let a0 = scratch.alpha0[source];
            let coefficients = [
                a1[0] * chirp * chirp,
                a1[1] * chirp * chirp,
                a0[0] * chirp,
                a0[1] * chirp,
            ];
            let low = &scratch.x_low[source];
            let high = &mut scratch.x_high[band];
            for slot in start.max(2)..end {
                let two = low[slot - 2];
                let one = low[slot - 1];
                let now = low[slot];
                high[slot] = [
                    two[0] * coefficients[0] - two[1] * coefficients[1] + one[0] * coefficients[2]
                        - one[1] * coefficients[3]
                        + now[0],
                    two[1] * coefficients[0]
                        + two[0] * coefficients[1]
                        + one[1] * coefficients[2]
                        + one[0] * coefficients[3]
                        + now[1],
                ];
            }
            band += 1;
        }
    }
    for rest in scratch.x_high.iter_mut().take((kx + m).min(64)).skip(band) {
        rest.fill([0.0; 2]);
    }
}

/// The mapping of envelopes, noise floors and sinusoids onto the QMF
/// bands of the high band (4.6.18.7.2). An error when the tables were
/// not made for this frame's kx.
pub(super) fn map(
    scratch: &mut Scratch,
    data: &mut ChannelData,
    bands: &Bands,
    kx: usize,
) -> Result<(), ()> {
    for row in data.s_index.iter_mut().skip(1).take(7) {
        row.fill(false);
    }
    let high_count = bands.count(true);
    for envelope in 0..data.num_env.min(MAX_ENVELOPES) {
        let resolution = data.freq_res[envelope + 1];
        let table = bands.table(resolution);
        if table.first() != Some(&kx) {
            return Err(());
        }
        for (band, edges) in table.windows(2).enumerate() {
            let value = data.env[envelope + 1][band.min(HIGH_BANDS - 1)];
            for qmf in edges[0]..edges[1] {
                let slot = qmf
                    .checked_sub(kx)
                    .and_then(|at| scratch.e_orig[envelope].get_mut(at));
                if let Some(slot) = slot {
                    *slot = value;
                }
            }
        }
        let floor = usize::from(data.num_noise > 1 && data.t_env[envelope] >= data.t_q[1]);
        for (band, edges) in bands.noise.windows(2).enumerate() {
            let value = data.noise[floor + 1][band.min(4)];
            for qmf in edges[0]..edges[1] {
                let slot = qmf
                    .checked_sub(kx)
                    .and_then(|at| scratch.q_mapped[envelope].get_mut(at));
                if let Some(slot) = slot {
                    *slot = value;
                }
            }
        }
        if data.add_harmonic_flag {
            for band in 0..high_count.min(HIGH_BANDS) {
                let middle = (bands.high[band] + bands.high[band + 1]) >> 1;
                let at = middle.saturating_sub(kx).min(HIGH_BANDS - 1);
                let sounding = envelope as i32 >= data.e_a[1] || data.s_index[0][at];
                data.s_index[envelope + 1][at] = data.add_harmonic[band] && sounding;
            }
        }
        for edges in table.windows(2) {
            let from = edges[0].saturating_sub(kx).min(HIGH_BANDS);
            let to = edges[1].saturating_sub(kx).min(HIGH_BANDS).max(from);
            let present = data.s_index[envelope + 1][from..to]
                .iter()
                .any(|flag| *flag);
            scratch.s_mapped[envelope][from..to].fill(present);
        }
    }
    data.s_index[0] = data.s_index[data.num_env.min(8)];
    Ok(())
}

/// The energy of each band of each envelope of the generated high band
/// (4.6.18.7.3).
pub(super) fn estimate(
    scratch: &mut Scratch,
    data: &ChannelData,
    bands: &Bands,
    header: &Header,
    kx: usize,
    m: usize,
) {
    for envelope in 0..data.num_env.min(MAX_ENVELOPES) {
        let from = data.t_env[envelope] * 2 + ADJUST_OFFSET;
        let to = (data.t_env[envelope + 1] * 2 + ADJUST_OFFSET).min(LOW_SLOTS);
        if header.interpolate {
            let scale = 0.5 / (data.t_env[envelope + 1] - data.t_env[envelope]) as f32;
            for band in 0..m.min(HIGH_BANDS) {
                let values = &scratch.x_high[band + kx][from..to];
                scratch.e_curr[envelope][band] = sum_squares(values) * scale;
            }
        } else {
            let size = 2 * (data.t_env[envelope + 1] - data.t_env[envelope]);
            let table = bands.table(data.freq_res[envelope + 1]);
            for edges in table.windows(2) {
                let mut sum = 0.0f32;
                for qmf in edges[0]..edges[1].min(64) {
                    sum += sum_squares(&scratch.x_high[qmf][from..to]);
                }
                let denominator = (size * (edges[1] - edges[0])) as f32;
                sum /= denominator;
                for qmf in edges[0]..edges[1] {
                    let slot = qmf
                        .checked_sub(kx)
                        .and_then(|at| scratch.e_curr[envelope].get_mut(at));
                    if let Some(slot) = slot {
                        *slot = sum;
                    }
                }
            }
        }
    }
}

/// The gains, noise levels and sinusoid levels of each band
/// (4.6.18.7.4 and 4.6.18.7.5), with the limiter and its compensation.
pub(super) fn gains(
    scratch: &mut Scratch,
    data: &ChannelData,
    bands: &Bands,
    header: &Header,
    kx: usize,
) {
    const LIMITS: [f32; 4] = [0.70795, 1.0, 1.41254, 10_000_000_000.0];
    let limit = LIMITS[usize::from(header.limiter_gains & 3)];
    for envelope in 0..data.num_env.min(MAX_ENVELOPES) {
        let e = envelope as i32;
        let delta = if e == data.e_a[1] || e == data.e_a[0] {
            0.0
        } else {
            1.0
        };
        let s_index = &data.s_index[envelope + 1];
        for edges in bands.limiter.windows(2) {
            let from = edges[0].saturating_sub(kx).min(HIGH_BANDS);
            let to = edges[1].saturating_sub(kx).min(HIGH_BANDS).max(from);
            for band in from..to {
                let original = scratch.e_orig[envelope][band];
                let noise = scratch.q_mapped[envelope][band];
                let current = scratch.e_curr[envelope][band];
                let temp = original / (1.0 + noise);
                scratch.q_m[envelope][band] = (temp * noise).sqrt();
                let sine = if s_index[band] { 1.0 } else { 0.0 };
                scratch.s_m[envelope][band] = (temp * sine).sqrt();
                let gain = if !scratch.s_mapped[envelope][band] {
                    (original / ((1.0 + current) * (1.0 + noise * delta))).sqrt()
                } else {
                    (original * noise / ((1.0 + current) * (1.0 + noise))).sqrt()
                };
                scratch.gain[envelope][band] = gain + f32::MIN_POSITIVE;
            }
            let mut sum_original = 0.0f32;
            let mut sum_current = 0.0f32;
            for band in from..to {
                sum_original += scratch.e_orig[envelope][band];
                sum_current += scratch.e_curr[envelope][band];
            }
            let gain_max = (limit
                * ((f32::EPSILON + sum_original) / (f32::EPSILON + sum_current)).sqrt())
            .min(100_000.0);
            for band in from..to {
                let noise_max =
                    scratch.q_m[envelope][band] * gain_max / scratch.gain[envelope][band];
                scratch.q_m[envelope][band] = scratch.q_m[envelope][band].min(noise_max);
                scratch.gain[envelope][band] = scratch.gain[envelope][band].min(gain_max);
            }
            let mut sum_original = 0.0f32;
            let mut sum_adjusted = 0.0f32;
            for band in from..to {
                sum_original += scratch.e_orig[envelope][band];
                let gain = scratch.gain[envelope][band];
                let sine = scratch.s_m[envelope][band];
                let noise = scratch.q_m[envelope][band];
                let noisy = if delta != 0.0 && sine == 0.0 {
                    1.0
                } else {
                    0.0
                };
                sum_adjusted += scratch.e_curr[envelope][band] * gain * gain
                    + sine * sine
                    + noisy * noise * noise;
            }
            let boost = ((f32::EPSILON + sum_original) / (f32::EPSILON + sum_adjusted))
                .sqrt()
                .min(1.584_893_2);
            for band in from..to {
                scratch.gain[envelope][band] *= boost;
                scratch.q_m[envelope][band] *= boost;
                scratch.s_m[envelope][band] *= boost;
            }
        }
    }
}

/// The adjusted high band (4.6.18.7.6): the generated bands times the
/// smoothed gains, and the noise or sinusoid each band has.
pub(super) fn assemble(
    scratch: &mut Scratch,
    data: &mut ChannelData,
    header: &Header,
    reset: bool,
    kx: usize,
    m: usize,
) {
    const SMOOTH: [f32; 5] = [
        0.333_333_33,
        0.301_502_83,
        0.218_169_5,
        0.115_163_83,
        0.031_830_5,
    ];
    let smoothing_length = if header.smoothing { 0 } else { 4 };
    let m = m.min(HIGH_BANDS);
    let first_slot = 2 * data.t_env[0];
    if reset {
        for index in 0..smoothing_length {
            let row = (index + first_slot).min(41);
            data.g_temp[row][..m].copy_from_slice(&scratch.gain[0][..m]);
            data.q_temp[row][..m].copy_from_slice(&scratch.q_m[0][..m]);
        }
    } else if smoothing_length > 0 {
        for index in 0..4 {
            let to = (index + first_slot).min(41);
            let from = (index + 2 * data.t_env_old).min(41);
            data.g_temp[to] = data.g_temp[from];
            data.q_temp[to] = data.q_temp[from];
        }
    }
    let num_env = data.num_env.min(MAX_ENVELOPES);
    for envelope in 0..num_env {
        for slot in 2 * data.t_env[envelope]..2 * data.t_env[envelope + 1] {
            let row = (smoothing_length + slot).min(41);
            data.g_temp[row][..m].copy_from_slice(&scratch.gain[envelope][..m]);
            data.q_temp[row][..m].copy_from_slice(&scratch.q_m[envelope][..m]);
        }
    }
    let mut noise_index = data.noise_index;
    let mut sine_index = data.sine_index;
    let mut g_filtered = [0.0f32; HIGH_BANDS];
    let mut q_filtered = [0.0f32; HIGH_BANDS];
    for envelope in 0..num_env {
        let e = envelope as i32;
        let transient = e == data.e_a[0] || e == data.e_a[1];
        for slot in 2 * data.t_env[envelope]..2 * data.t_env[envelope + 1] {
            if slot >= OUT_SLOTS {
                break;
            }
            if smoothing_length > 0 && !transient {
                let newest = slot + smoothing_length;
                for band in 0..m {
                    let mut gain = 0.0f32;
                    let mut noise = 0.0f32;
                    for (back, weight) in SMOOTH.iter().enumerate().take(smoothing_length + 1) {
                        let row = (newest - back).min(41);
                        gain += data.g_temp[row][band] * weight;
                        noise += data.q_temp[row][band] * weight;
                    }
                    g_filtered[band] = gain;
                    q_filtered[band] = noise;
                }
            } else {
                let row = (slot + smoothing_length).min(41);
                g_filtered[..m].copy_from_slice(&data.g_temp[row][..m]);
                q_filtered[..m].copy_from_slice(&data.q_temp[slot.min(41)][..m]);
            }
            let out = &mut data.y_now[slot];
            for (band, gain) in g_filtered.iter().enumerate().take(m) {
                let Some(value) = scratch
                    .x_high
                    .get(kx + band)
                    .map(|row| row[slot + ADJUST_OFFSET])
                else {
                    break;
                };
                if let Some(target) = out.get_mut(kx + band) {
                    *target = [value[0] * gain, value[1] * gain];
                }
            }
            let sines = &scratch.s_m[envelope];
            if !transient {
                let (sign_re, mut sign_im) = match sine_index {
                    0 => (1.0f32, 0.0f32),
                    1 => (0.0, if kx & 1 == 1 { -1.0 } else { 1.0 }),
                    2 => (-1.0, 0.0),
                    _ => (0.0, if kx & 1 == 1 { 1.0 } else { -1.0 }),
                };
                let mut index = noise_index;
                for band in 0..m {
                    index = (index + 1) & 0x1FF;
                    let Some(target) = out.get_mut(kx + band) else {
                        break;
                    };
                    if sines[band] != 0.0 {
                        target[0] += sines[band] * sign_re;
                        target[1] += sines[band] * sign_im;
                    } else {
                        target[0] += q_filtered[band] * NOISE[2 * index];
                        target[1] += q_filtered[band] * NOISE[2 * index + 1];
                    }
                    // Only the imaginary part alternates with the band.
                    sign_im = -sign_im;
                }
            } else {
                let part = sine_index & 1;
                let a = 1.0 - (((sine_index + (kx & 1)) & 2) as f32);
                let b = if part == 1 { -a } else { a };
                for (band, sine) in sines.iter().enumerate().take(m) {
                    let sign = if band % 2 == 0 { a } else { b };
                    if let Some(target) = out.get_mut(kx + band) {
                        target[part] += sine * sign;
                    }
                }
            }
            noise_index = (noise_index + m) & 0x1FF;
            sine_index = (sine_index + 1) & 3;
        }
    }
    data.noise_index = noise_index;
    data.sine_index = sine_index;
}
