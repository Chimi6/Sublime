//! High frequency generation (ISO/IEC 14496-3, 4.6.18.6) and
//! adjustment (4.6.18.7): the low band's QMF samples whitened and
//! copied up in patches, then each envelope's bands brought to the
//! energy the stream gives them, with the limiter, the noise floor and
//! the added sinusoids; and around them the dequantisation of what was
//! read and the gathering of one frame's QMF samples for synthesis.

use std::ops::Range;
use std::sync::OnceLock;

use super::bands::Bands;
use super::qmf::rows_of;
use super::tables::NOISE;
use super::{
    ADJUST_OFFSET, ChannelData, Element, GAIN_SLOTS, HIGH_BANDS, Header, LOW_SLOTS, MAX_ENVELOPES,
    OLD_SLOTS, OUT_SLOTS, Row, SLOTS, Scratch,
};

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

/// The energy of a run of complex values: the sum of their squares,
/// four running sums of the real parts and four of the imaginary ones.
fn energy(real: &[f32], imaginary: &[f32]) -> f32 {
    let mut real_sums = [0.0f32; 4];
    let mut imaginary_sums = [0.0f32; 4];
    let real_runs = real.chunks_exact(4);
    let imaginary_runs = imaginary.chunks_exact(4);
    let rest = real_runs
        .remainder()
        .iter()
        .chain(imaginary_runs.remainder());
    let rest: f32 = rest.map(|value| value * value).sum();
    for (real, imaginary) in real_runs.zip(imaginary_runs) {
        for lane in 0..4 {
            real_sums[lane] += real[lane] * real[lane];
            imaginary_sums[lane] += imaginary[lane] * imaginary[lane];
        }
    }
    total(&real_sums) + total(&imaginary_sums) + rest
}

/// Four running sums as one.
#[inline]
fn total(sums: &[f32; 4]) -> f32 {
    (sums[0] + sums[1]) + (sums[2] + sums[3])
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
    /// slots, which the analysis has put there, after 8 of the last
    /// frame's (each below its frame's kx).
    pub(super) fn low_band(&mut self, channel: usize) {
        let last = &mut self.data[channel].low_last;
        let low = &mut self.scratch.x_low;
        for (rows, last) in [&mut low.re, &mut low.im].into_iter().zip(last.iter_mut()) {
            for (band, (row, last)) in rows.iter_mut().zip(last).enumerate() {
                let (old, now) = row.split_at_mut(OLD_SLOTS);
                if band < self.kx[0] {
                    old.copy_from_slice(last);
                } else {
                    old.fill(0.0);
                }
                last.copy_from_slice(&now[SLOTS - OLD_SLOTS..]);
                if band >= self.kx[1] {
                    now.fill(0.0);
                }
            }
        }
    }

    /// The frame's QMF samples for synthesis (4.6.18.8): the low band
    /// and the adjusted high band, with the slots the last frame's last
    /// envelope reaches into this one taken from that frame.
    pub(super) fn gather(&mut self, channel: usize) {
        let data = &self.data[channel];
        let scratch = &mut self.scratch;
        let carried = (2 * data.t_env_old)
            .saturating_sub(SLOTS)
            .min(OUT_SLOTS - SLOTS);
        let (kx_last, m_last) = (self.kx[0].min(32), self.m[0]);
        let (kx_now, m_now) = (self.kx[1].min(32), self.m[1]);
        let out = &mut scratch.x[channel];
        let low = &scratch.x_low;
        let (now, last) = (&data.y_now, &data.y_last);
        gather_rows(
            &mut out.re,
            &low.re,
            [&last.re, &now.re],
            [(kx_last, m_last), (kx_now, m_now)],
            carried,
        );
        gather_rows(
            &mut out.im,
            &low.im,
            [&last.im, &now.im],
            [(kx_last, m_last), (kx_now, m_now)],
            carried,
        );
    }
}

/// One part, real or imaginary, of a frame's QMF samples for synthesis.
/// `spans` has kx and M of the last frame, for the `carried` slots, and
/// of this one: each slot's bands are from the low band below kx, from
/// the high one for M more, and past both nothing.
fn gather_rows(
    out: &mut [Row; 64],
    low: &[Row; 32],
    high: [&[Row; HIGH_BANDS]; 2],
    spans: [(usize, usize); 2],
    carried: usize,
) {
    let [last, now] = high;
    let [(kx_last, m_last), (kx_now, m_now)] = spans;
    for (band, out) in out.iter_mut().enumerate() {
        let (first, rest) = out[..OUT_SLOTS].split_at_mut(carried);
        match (low.get(band), band.checked_sub(kx_last)) {
            (Some(row), None) => first.copy_from_slice(&row[ADJUST_OFFSET..][..carried]),
            (_, Some(at)) if at < m_last.min(HIGH_BANDS) => {
                first.copy_from_slice(&last[at][SLOTS..][..carried]);
            }
            _ => first.fill(0.0),
        }
        match (low.get(band), band.checked_sub(kx_now)) {
            (Some(row), None) => {
                rest.copy_from_slice(&row[ADJUST_OFFSET + carried..ADJUST_OFFSET + OUT_SLOTS]);
            }
            (_, Some(at)) if at < m_now.min(HIGH_BANDS) => {
                let (frame, ahead) = rest.split_at_mut(SLOTS - carried);
                frame.copy_from_slice(&now[at][carried..SLOTS]);
                ahead.fill(0.0);
            }
            _ => rest.fill(0.0),
        }
    }
}

/// The sums a band's predictor is made from, over slots 1 to 37: of
/// each value with itself, and with the conjugate of the one a slot and
/// of the one two slots before it (real and imaginary parts).
fn covariances(re: &Row, im: &Row) -> [f32; 5] {
    const COUNT: usize = LOW_SLOTS - 3;
    // The products first and then their sums: a loop that does both the
    // compiler does not make vectors of.
    let mut products = [[0.0f32; COUNT]; 5];
    let [energy, near_re, near_im, far_re, far_im] = &mut products;
    for at in 0..COUNT {
        let (here_re, here_im) = (re[at + 1], im[at + 1]);
        let (next_re, next_im) = (re[at + 2], im[at + 2]);
        let (after_re, after_im) = (re[at + 3], im[at + 3]);
        energy[at] = here_re * here_re + here_im * here_im;
        near_re[at] = here_re * next_re + here_im * next_im;
        near_im[at] = here_re * next_im - here_im * next_re;
        far_re[at] = here_re * after_re + here_im * after_im;
        far_im[at] = here_re * after_im - here_im * after_re;
    }
    products.map(|products| {
        // Four running sums, the slots taken in turn.
        let mut sums = [0.0f32; 4];
        let fours = products.chunks_exact(4);
        let last = fours.remainder().first().copied().unwrap_or(0.0);
        for four in fours {
            for lane in 0..4 {
                sums[lane] += four[lane];
            }
        }
        sums[0] += last;
        total(&sums)
    })
}

/// The linear predictor of each low band (4.6.18.6.2): its two
/// coefficients from the band's covariances.
pub(super) fn inverse_filter(scratch: &mut Scratch, k0: usize) {
    for band in 0..k0.min(32) {
        let (re, im) = (&scratch.x_low.re[band], &scratch.x_low.im[band]);
        let x = |slot: usize| [re[slot], im[slot]];
        let [real_sum0, real_sum1, imag_sum1, real_sum2, imag_sum2] = covariances(re, im);
        let (x0, x1, x2, x38, x39) = (x(0), x(1), x(2), x(38), x(39));
        let real_sum2 = x0[0] * x2[0] + x0[1] * x2[1] + real_sum2;
        let imag_sum2 = x0[0] * x2[1] - x0[1] * x2[0] + imag_sum2;
        // phi[i][j] of the standard, by the reference decoder's names:
        // phi_0_1 = phi(0, 1) etc.
        let phi_2_0 = [real_sum2, imag_sum2];
        let phi_1_1_real = real_sum0 + x0[0] * x0[0] + x0[1] * x0[1];
        let phi_0_0_real = real_sum0 + x38[0] * x38[0] + x38[1] * x38[1];
        let phi_1_0 = [
            real_sum1 + x0[0] * x1[0] + x0[1] * x1[1],
            imag_sum1 + x0[0] * x1[1] - x0[1] * x1[0],
        ];
        let phi_0_1 = [
            real_sum1 + x38[0] * x39[0] + x38[1] * x39[1],
            imag_sum1 + x38[0] * x39[1] - x38[1] * x39[0],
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
            let (low, high) = (&scratch.x_low, &mut scratch.x_high);
            let slots = start.max(2)..end;
            whiten(
                (&low.re[source], &low.im[source]),
                coefficients,
                (&mut high.re[band], &mut high.im[band]),
                slots,
            );
            band += 1;
        }
    }
    for rest in band..(kx + m).min(64) {
        scratch.x_high.re[rest].fill(0.0);
        scratch.x_high.im[rest].fill(0.0);
    }
}

/// A low band through its two-tap predictor, over `slots`, none of them
/// under 2.
fn whiten(
    low: (&Row, &Row),
    coefficients: [f32; 4],
    high: (&mut Row, &mut Row),
    slots: Range<usize>,
) {
    let (start, end) = (slots.start, slots.end.min(LOW_SLOTS));
    if start < 2 || start >= end {
        return;
    }
    let (low_re, low_im) = low;
    let (two_re, two_im) = (&low_re[start - 2..end - 2], &low_im[start - 2..end - 2]);
    let (one_re, one_im) = (&low_re[start - 1..end - 1], &low_im[start - 1..end - 1]);
    let (now_re, now_im) = (&low_re[start..end], &low_im[start..end]);
    let (high_re, high_im) = (&mut high.0[start..end], &mut high.1[start..end]);
    let count = end - start;
    for slot in 0..count {
        high_re[slot] = two_re[slot] * coefficients[0] - two_im[slot] * coefficients[1]
            + one_re[slot] * coefficients[2]
            - one_im[slot] * coefficients[3]
            + now_re[slot];
        high_im[slot] = two_im[slot] * coefficients[0]
            + two_re[slot] * coefficients[1]
            + one_im[slot] * coefficients[2]
            + one_re[slot] * coefficients[3]
            + now_im[slot];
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
                let real = &scratch.x_high.re[band + kx][from..to];
                let imaginary = &scratch.x_high.im[band + kx][from..to];
                scratch.e_curr[envelope][band] = energy(real, imaginary) * scale;
            }
        } else {
            let size = 2 * (data.t_env[envelope + 1] - data.t_env[envelope]);
            let table = bands.table(data.freq_res[envelope + 1]);
            for edges in table.windows(2) {
                let mut sum = 0.0f32;
                for qmf in edges[0]..edges[1].min(64) {
                    let real = &scratch.x_high.re[qmf][from..to];
                    sum += energy(real, &scratch.x_high.im[qmf][from..to]);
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
    let smoothing_length = if header.smoothing { 0 } else { 4 };
    let m = m.min(HIGH_BANDS);
    let num_env = data.num_env.min(MAX_ENVELOPES);
    // Each envelope's slots, and whether it holds a transient (its gains
    // are not smoothed, and it has no noise).
    let mut envelopes = [(0usize, 0usize, false); MAX_ENVELOPES];
    for (envelope, target) in envelopes.iter_mut().enumerate().take(num_env) {
        let e = envelope as i32;
        let start = (2 * data.t_env[envelope]).min(OUT_SLOTS);
        let end = (2 * data.t_env[envelope + 1]).clamp(start, OUT_SLOTS);
        *target = (start, end, e == data.e_a[0] || e == data.e_a[1]);
    }
    let envelopes = &envelopes[..num_env];
    let first_slot = 2 * data.t_env[0];
    for band in 0..m {
        for (rows, levels) in [
            (&mut data.g_temp, &scratch.gain),
            (&mut data.q_temp, &scratch.q_m),
        ] {
            let row = &mut rows[band];
            for index in 0..smoothing_length {
                let to = (index + first_slot).min(GAIN_SLOTS - 1);
                let from = (index + 2 * data.t_env_old).min(GAIN_SLOTS - 1);
                row[to] = if reset { levels[0][band] } else { row[from] };
            }
            for ((start, end, _), levels) in envelopes.iter().zip(levels) {
                row[smoothing_length + start..smoothing_length + end].fill(levels[band]);
            }
        }
    }
    // Where each slot starts in the noise table, and the sinusoids' sign
    // in it: the real part's, and the imaginary one's, which turns over
    // from band to band.
    let mut noise_starts = [0usize; LOW_SLOTS];
    let mut signs = [[0.0f32; LOW_SLOTS]; 2];
    let odd = if kx & 1 == 1 { -1.0 } else { 1.0 };
    for (start, end, _) in envelopes {
        for slot in *start..*end {
            noise_starts[slot] = data.noise_index + 1;
            match data.sine_index {
                0 => signs[0][slot] = 1.0,
                1 => signs[1][slot] = odd,
                2 => signs[0][slot] = -1.0,
                _ => signs[1][slot] = -odd,
            }
            data.noise_index = (data.noise_index + m) & 0x1FF;
            data.sine_index = (data.sine_index + 1) & 3;
        }
    }
    let table = noise_table();
    let mut noise = [[[0.0f32; LOW_SLOTS]; 4]; 2];
    for band in 0..m {
        if band % 4 == 0 {
            for (rows, table) in noise.iter_mut().zip(table) {
                noise_rows(table, &noise_starts, band, rows);
            }
        }
        let mut gains = [0.0f32; LOW_SLOTS];
        let mut levels = [0.0f32; LOW_SLOTS];
        for (envelope, (start, end, transient)) in envelopes.iter().enumerate() {
            let slots = *start..*end;
            let (gain_row, level_row) = (&data.g_temp[band], &data.q_temp[band]);
            if smoothing_length > 0 && !transient {
                smooth(gain_row, &mut gains, slots.clone());
                smooth(level_row, &mut levels, slots.clone());
            } else {
                gains[slots.clone()].copy_from_slice(&gain_row[smoothing_length..][slots.clone()]);
                levels[slots.clone()].copy_from_slice(&level_row[slots.clone()]);
            }
            // No noise in a transient's envelope, nor under a sinusoid.
            if *transient || scratch.s_m[envelope][band] != 0.0 {
                levels[slots].fill(0.0);
            }
        }
        let (Some(real), Some(imaginary)) = (
            scratch.x_high.re.get(kx + band),
            scratch.x_high.im.get(kx + band),
        ) else {
            break;
        };
        let slots = envelopes.first().map_or(0, |(start, ..)| *start)
            ..envelopes.last().map_or(0, |(_, end, _)| *end);
        adjust_row(
            real,
            &gains,
            &levels,
            &noise[0][band % 4],
            &mut data.y_now.re[band],
            slots.clone(),
        );
        adjust_row(
            imaginary,
            &gains,
            &levels,
            &noise[1][band % 4],
            &mut data.y_now.im[band],
            slots,
        );
        let turned = if band % 2 == 0 { 1.0 } else { -1.0 };
        for (envelope, (start, end, _)) in envelopes.iter().enumerate() {
            let sine = scratch.s_m[envelope][band];
            if sine == 0.0 {
                continue;
            }
            for slot in *start..*end {
                data.y_now.re[band][slot] += sine * signs[0][slot];
                data.y_now.im[band][slot] += sine * turned * signs[1][slot];
            }
        }
    }
}

/// A row of gains or noise levels smoothed over the four slots before
/// each (4.6.18.7.6). `values` starts four slots ahead of `out`.
fn smooth(values: &[f32; GAIN_SLOTS], out: &mut Row, slots: Range<usize>) {
    const WEIGHTS: [f32; 5] = [
        0.333_333_33,
        0.301_502_83,
        0.218_169_5,
        0.115_163_83,
        0.031_830_5,
    ];
    for slot in slots.start..slots.end.min(OUT_SLOTS) {
        out[slot] = values[slot + 4] * WEIGHTS[0]
            + values[slot + 3] * WEIGHTS[1]
            + values[slot + 2] * WEIGHTS[2]
            + values[slot + 1] * WEIGHTS[3]
            + values[slot] * WEIGHTS[4];
    }
}

/// One part of a band's generated values times their gains, with noise
/// at its level.
fn adjust_row(
    values: &Row,
    gains: &Row,
    levels: &Row,
    noise: &Row,
    out: &mut Row,
    slots: Range<usize>,
) {
    for slot in slots.start..slots.end.min(LOW_SLOTS - ADJUST_OFFSET) {
        out[slot] = values[slot + ADJUST_OFFSET] * gains[slot] + levels[slot] * noise[slot];
    }
}

/// What a run of bands may take from the noise table: it starts at any
/// of 512 places and wraps around.
const NOISE_RUN: usize = 512 + 1 + HIGH_BANDS;

/// The noise table's real and imaginary parts, its start again after its
/// end.
fn noise_table() -> &'static [[f32; NOISE_RUN]; 2] {
    static TABLE: OnceLock<[[f32; NOISE_RUN]; 2]> = OnceLock::new();
    TABLE.get_or_init(|| {
        std::array::from_fn(|part| std::array::from_fn(|at| NOISE[2 * (at & 0x1FF) + part]))
    })
}

/// The noise of four bands from `band` on, over the slots.
fn noise_rows(
    table: &[f32; NOISE_RUN],
    starts: &[usize; LOW_SLOTS],
    band: usize,
    rows: &mut [Row; 4],
) {
    let mut fours = [[0.0f32; 4]; LOW_SLOTS];
    for (four, start) in fours.iter_mut().zip(starts) {
        if let Some(run) = table.get(start + band..).and_then(|run| run.first_chunk()) {
            *four = *run;
        }
    }
    rows_of(&fours, rows);
}
