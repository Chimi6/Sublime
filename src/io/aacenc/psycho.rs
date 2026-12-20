//! The psychoacoustic model: for each scale factor band of a window,
//! how much noise the ear would not hear in it. It works on the
//! transform's own lines, as the 3GPP reference model (TS 26.403) does,
//! so it costs no transform of its own:
//!
//! - each band's energy, spread over its neighbours by a masking curve
//!   that falls 15 dB a Bark towards higher frequencies and 30 dB a Bark
//!   towards lower ones;
//! - a signal-to-mask ratio between that of noise (5.5 dB) and that of
//!   a tone (14.5 dB plus the band's height in Bark, Johnston's), by how
//!   tonal the band is, measured by the flatness of its lines' energies;
//! - the threshold in quiet as its floor, at a loud listening level
//!   (a full-scale sine at 120 dB), so that it removes only what nobody
//!   hears;
//! - a tilt: less noise in bands that are narrow in lines for their
//!   width in Bark (the low ones), where a decibel less noise costs few
//!   bits.
//!
//! What it gives is the starting point: the rate control raises every
//! band's threshold together until the frame fits its bits.

use super::math;

/// The level, in dB SPL, a full-scale sine is taken to play at.
const LISTENING_SPL: f32 = 120.0;
/// The highest the threshold in quiet is taken to be, in dB SPL (it
/// rises without end towards 20 kHz).
const QUIET_CEILING: f32 = 96.0;
/// The power of a band's lines per Bark (over 32) its allowed noise is
/// multiplied by.
const TILT: f32 = 0.6;
/// Decibels a Bark the masking falls by towards higher and towards
/// lower frequencies.
const SLOPE_UP: f32 = 15.0;
const SLOPE_DOWN: f32 = 30.0;
/// The signal-to-mask ratio of noise, and of a tone less its height in
/// Bark, in decibels.
const NOISE_RATIO: f32 = 5.5;
const TONE_RATIO: f32 = 14.5;
/// The flatness (in dB, of the lines' energies in pairs) of noise and
/// of a pure tone: between the two a band is partly tonal.
const FLAT_NOISE: f32 = -3.0;
const FLAT_TONE: f32 = -25.0;
/// How much the threshold of a long block may rise over the last one's:
/// an attack's noise must not spread back before it.
const PRE_ECHO: f32 = 4.0;

/// A level in decibels as a factor of energy.
fn decibels(level: f32) -> f32 {
    math::pow(10.0, f64::from(level) / 10.0) as f32
}

/// The Bark scale (Zwicker and Terhardt).
pub fn bark(frequency: f32) -> f32 {
    13.0 * (0.00076 * frequency).atan() + 3.5 * (frequency / 7500.0).powi(2).atan()
}

/// The threshold in quiet in dB SPL (Terhardt), held at the level of
/// 20 Hz below that.
pub fn quiet_spl(frequency: f32) -> f32 {
    let kilohertz = f64::from(frequency / 1000.0).max(0.02);
    let off_centre = kilohertz - 3.3;
    let dip = math::exp2(-0.6 * off_centre * off_centre / std::f64::consts::LN_2);
    let fourth = kilohertz * kilohertz * kilohertz * kilohertz;
    let level = 3.64 * math::pow(kilohertz, -0.8) - 6.5 * dip + 0.001 * fourth;
    (level as f32).min(QUIET_CEILING)
}

/// The bands of one window length at one sampling rate, and what the
/// model needs of each.
pub struct Bands {
    pub offsets: &'static [u16],
    /// The masking a band's energy leaves in the next band up and in
    /// the next band down, as factors.
    up: Vec<f32>,
    down: Vec<f32>,
    /// The threshold in quiet, as a band's energy.
    pub quiet: Vec<f32>,
    /// The signal-to-mask ratio of a tone, as a factor.
    tone: Vec<f32>,
    /// What the allowed noise is multiplied by: less where a band is
    /// narrow in lines for its width in Bark.
    tilt: Vec<f32>,
}

impl Bands {
    /// `lines` is the window's (1024 or 128).
    pub fn new(offsets: &'static [u16], sample_rate: u32, lines: usize) -> Bands {
        let count = offsets.len().saturating_sub(1);
        let hertz_per_line = sample_rate as f32 / 2.0 / lines as f32;
        let centre = |band: usize| {
            let middle = (f32::from(offsets[band]) + f32::from(offsets[band + 1])) / 2.0;
            bark(middle * hertz_per_line)
        };
        let centres: Vec<f32> = (0..count).map(centre).collect();
        let mut up = vec![0.0; count];
        let mut down = vec![0.0; count];
        for band in 1..count {
            let distance = centres[band] - centres[band - 1];
            up[band] = decibels(-SLOPE_UP * distance);
            down[band - 1] = decibels(-SLOPE_DOWN * distance);
        }
        // A full-scale sine's energy in the lines of one window: the
        // transform's gain is twice the lines squared on the mean square.
        let full_scale = (lines as f32).powi(2) * 32768.0f32.powi(2);
        let quiet = (0..count)
            .map(|band| {
                let lowest = (usize::from(offsets[band])..usize::from(offsets[band + 1]))
                    .map(|line| quiet_spl((line as f32 + 0.5) * hertz_per_line))
                    .fold(f32::MAX, f32::min);
                full_scale * decibels(lowest - LISTENING_SPL)
            })
            .collect();
        let tone = centres
            .iter()
            .map(|height| decibels(-(TONE_RATIO + height)))
            .collect();
        let alpha = TILT;
        let tilt = (0..count)
            .map(|band| {
                let start = f32::from(offsets[band]);
                let end = f32::from(offsets[band + 1]);
                let width = bark(end * hertz_per_line) - bark(start * hertz_per_line);
                let per_bark = (end - start) / width.max(0.01) * 1024.0 / lines as f32;
                math::pow(f64::from(per_bark / 32.0), f64::from(alpha)) as f32
            })
            .collect();
        Bands {
            offsets,
            up,
            down,
            quiet,
            tone,
            tilt,
        }
    }

    pub fn count(&self) -> usize {
        self.offsets.len() - 1
    }
}

/// What the model says of one window's bands.
#[derive(Clone)]
pub struct Masking {
    pub energy: Vec<f32>,
    pub threshold: Vec<f32>,
    /// The threshold before the tilt: what the next block's pre-echo
    /// limit is measured from.
    pub raw: Vec<f32>,
}

impl Masking {
    pub fn new(bands: usize) -> Masking {
        Masking {
            energy: vec![0.0; bands],
            threshold: vec![0.0; bands],
            raw: vec![0.0; bands],
        }
    }
}

/// Fills `masking` for the first `count` bands of one window's `lines`.
/// `tonal` measures each band's tonality (long blocks); short windows
/// are taken as noise. `previous` is the last long block's thresholds,
/// for the pre-echo limit.
pub fn analyse(
    bands: &Bands,
    lines: &[f32],
    count: usize,
    tonal: bool,
    previous: Option<&[f32]>,
    masking: &mut Masking,
) {
    let count = count.min(bands.count());
    let noise = decibels(-NOISE_RATIO);
    let mut ratio = [0.0f32; 64];
    for band in 0..count {
        let start = usize::from(bands.offsets[band]);
        let end = usize::from(bands.offsets[band + 1]);
        let Some(band_lines) = lines.get(start..end) else {
            continue;
        };
        let energy: f32 = band_lines.iter().map(|line| line * line).sum();
        masking.energy[band] = energy;
        // The flatness of the energies of pairs of lines: a pair holds
        // a steady tone's energy whatever its phase.
        let mut tonality = 0.0;
        if tonal && energy > 0.0 {
            let mut log_sum = 0.0f32;
            let mut pairs = 0usize;
            for pair in band_lines.chunks_exact(2) {
                let pair_energy = pair[0] * pair[0] + pair[1] * pair[1];
                log_sum += math::ln(f64::from(pair_energy + energy * 1e-9 + 1e-9)) as f32;
                pairs += 1;
            }
            let mean = energy / pairs.max(1) as f32;
            let flatness_db = 10.0 / std::f32::consts::LN_10
                * (log_sum / pairs.max(1) as f32 - math::ln(f64::from(mean + 1e-9)) as f32);
            tonality = ((FLAT_NOISE - flatness_db) / (FLAT_NOISE - FLAT_TONE)).clamp(0.0, 1.0);
        }
        // Between the two ratios, in decibels.
        let mixed = math::log2(f64::from(noise)) * f64::from(1.0 - tonality)
            + math::log2(f64::from(bands.tone[band])) * f64::from(tonality);
        ratio[band] = math::exp2(mixed) as f32;
    }
    // Spread: up the bands, then down.
    let spread = &mut masking.threshold;
    let mut carried = 0.0f32;
    for band in 0..count {
        carried = masking.energy[band].max(carried * bands.up[band]);
        spread[band] = carried;
    }
    let mut carried = 0.0f32;
    for band in (0..count).rev() {
        carried = spread[band].max(carried * bands.down[band]);
        spread[band] = carried;
    }
    for band in 0..count {
        let mut threshold = masking.threshold[band] * ratio[band];
        if let Some(previous) = previous
            && let Some(last) = previous.get(band)
            && *last > 0.0
        {
            threshold = threshold.min(PRE_ECHO * last);
        }
        masking.raw[band] = threshold.max(bands.quiet[band]);
        masking.threshold[band] = (threshold * bands.tilt[band]).max(bands.quiet[band]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::aac::tables::SWB_OFFSET_1024;

    #[test]
    fn a_tone_is_given_less_noise_than_noise() {
        let bands = Bands::new(SWB_OFFSET_1024[4], 44100, 1024);
        let count = bands.count();
        let mut tone = vec![0.0f32; 1024];
        tone[100] = 1.0e6;
        tone[101] = 0.5e6;
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..1024)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 1.0e5
            })
            .collect();
        let band = (0..count)
            .find(|band| usize::from(bands.offsets[band + 1]) > 100)
            .unwrap();
        let start = usize::from(bands.offsets[band]);
        let end = usize::from(bands.offsets[band + 1]);
        let noise_energy: f32 = noise[start..end].iter().map(|line| line * line).sum();
        let scale = ((1.0e12 + 0.25e12) / noise_energy).sqrt();
        let noise: Vec<f32> = noise.iter().map(|line| line * scale).collect();
        let mut tonal = Masking::new(count);
        let mut noisy = Masking::new(count);
        analyse(&bands, &tone, count, true, None, &mut tonal);
        analyse(&bands, &noise, count, true, None, &mut noisy);
        assert!(tonal.threshold[band] * 10.0 < noisy.threshold[band]);
    }
}
