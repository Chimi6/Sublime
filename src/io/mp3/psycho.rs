//! The psychoacoustic model: how much noise each scalefactor band of a
//! granule can hold before it is heard.
//!
//! A windowed Fourier transform of the sound under the granule gives the
//! energy in each of about seventy partitions of the spectrum, a third of
//! a critical band (Bark) wide. Each partition masks its neighbours: its
//! energy, lowered by the signal-to-noise ratio a masker of its kind
//! needs (a tone masks far less than noise does), spreads up and down the
//! Bark scale, and the sum over all maskers is the threshold. The
//! threshold may not rise faster than the sound did (a quiet stretch
//! before an attack is not masked by the attack), and is never below the
//! threshold of hearing in quiet. What the encoder takes away is, for
//! each scalefactor band, the ratio of threshold to energy.
//!
//! The model is this encoder's own: the textbook's spreading function
//! (Schroeder's) and tone and noise offsets (Johnston's), with a measure
//! of tonality taken from how peaked the spectrum is around a partition.

// The loops here run one position over several tables at once.
#![allow(clippy::needless_range_loop)]

use std::f64::consts::PI;

use super::tables::{LONG_BANDS, SHORT_BANDS};

/// The samples under a long block's transform, and under each of a short
/// block's three.
pub const LONG_SIZE: usize = 1024;
pub const SHORT_SIZE: usize = 256;

/// A partition's width in Bark.
const PARTITION_BARK: f64 = 1.0 / 3.0;

/// The signal-to-noise ratio a tone needs as a masker at Bark 0, and
/// what it gains with every Bark; and what noise needs. In decibels.
const TONE_OFFSET: f32 = 18.0;
const NOISE_OFFSET: f32 = 6.0;

/// What a tone needs more for every Bark it lies below ten: the ear
/// follows a low tone's level closely. In decibels.
const LOW_TONE: f32 = 0.75;

/// How much the threshold may rise from one granule to the next.
const RISE: f32 = 2.0;

/// The energy all 576 lines of a granule hold for a signal of unit
/// variance: the gain of the analysis filter and the transform together.
pub const GRANULE_ENERGY: f32 = 2.0;

/// A complex Fourier transform of a power-of-two size.
struct Fourier {
    size: usize,
    /// Where each position's value goes before the passes.
    reversed: Vec<u32>,
    /// `cos` and `-sin` of every angle the passes turn by.
    turns: Vec<(f32, f32)>,
}

impl Fourier {
    fn new(size: usize) -> Fourier {
        let bits = size.trailing_zeros();
        let reversed = (0..size as u32)
            .map(|index| index.reverse_bits() >> (32 - bits))
            .collect();
        let turns = (0..size / 2)
            .map(|step| {
                let angle = 2.0 * PI * step as f64 / size as f64;
                (angle.cos() as f32, -(angle.sin() as f32))
            })
            .collect();
        Fourier {
            size,
            reversed,
            turns,
        }
    }

    /// Transforms `real` (and zeros for the imaginary part) in place.
    fn run(&self, real: &mut [f32], imaginary: &mut [f32]) {
        for (index, target) in self.reversed.iter().enumerate() {
            let target = *target as usize;
            if index < target {
                real.swap(index, target);
            }
        }
        imaginary.fill(0.0);
        let mut span = 1;
        while span < self.size {
            let stride = self.size / (2 * span);
            for start in (0..self.size).step_by(2 * span) {
                for offset in 0..span {
                    let (cos, sin) = self.turns[offset * stride];
                    let low = start + offset;
                    let high = low + span;
                    let turned_real = real[high] * cos - imaginary[high] * sin;
                    let turned_imaginary = real[high] * sin + imaginary[high] * cos;
                    real[high] = real[low] - turned_real;
                    imaginary[high] = imaginary[low] - turned_imaginary;
                    real[low] += turned_real;
                    imaginary[low] += turned_imaginary;
                }
            }
            span *= 2;
        }
    }
}

/// A frequency in Bark (Zwicker's formula).
fn bark(hertz: f64) -> f64 {
    13.0 * (0.00076 * hertz).atan() + 3.5 * ((hertz / 7500.0) * (hertz / 7500.0)).atan()
}

/// The threshold of hearing in quiet, in decibels of sound pressure
/// (Terhardt's formula).
fn quiet(hertz: f64) -> f64 {
    let kilohertz = (hertz / 1000.0).max(0.02);
    3.64 * kilohertz.powf(-0.8) - 6.5 * (-0.6 * (kilohertz - 3.3) * (kilohertz - 3.3)).exp()
        + 0.001 * kilohertz.powi(4)
}

/// How much of a masker's energy reaches a place `distance` Bark above
/// it (Schroeder's spreading function).
fn spreading(distance: f64) -> f64 {
    let shifted = distance + 0.474;
    let decibels = 15.81 + 7.5 * shifted - 17.5 * (1.0 + shifted * shifted).sqrt();
    10f64.powf(decibels / 10.0)
}

/// The transform of one block size and everything derived from its
/// bins.
struct Bank {
    size: usize,
    fourier: Fourier,
    window: Vec<f32>,
    partitions: usize,
    /// The first bin of each partition, and the end.
    edges: Vec<usize>,
    /// Each partition's place in Bark.
    place: Vec<f32>,
    /// How tonal a partition is taken to be whatever is measured: low
    /// partitions are too narrow to measure.
    assumed: Vec<f32>,
    /// The bins a partition's tonality is measured over.
    around: Vec<(usize, usize)>,
    /// `spread[maskee * partitions + masker]`.
    spread: Vec<f32>,
    /// For each scalefactor band, the partitions under it and how much
    /// of each.
    bands: Vec<Vec<(usize, f32)>>,
}

impl Bank {
    fn new(size: usize, rate: u32, band_edges: &[u16], lines: usize) -> Bank {
        let bins = size / 2;
        let hertz = |bin: f64| bin * f64::from(rate) / size as f64;
        let mut edges = vec![0usize];
        let mut start_bark = bark(hertz(0.0));
        for bin in 1..bins {
            let here = bark(hertz(bin as f64));
            if here - start_bark >= PARTITION_BARK {
                edges.push(bin);
                start_bark = here;
            }
        }
        edges.push(bins);
        let partitions = edges.len() - 1;
        let mut place = Vec::with_capacity(partitions);
        let mut assumed = Vec::with_capacity(partitions);
        let mut around = Vec::with_capacity(partitions);
        for partition in 0..partitions {
            let middle = (edges[partition] + edges[partition + 1]) as f64 / 2.0;
            let here = bark(hertz(middle));
            place.push(here as f32);
            assumed.push(((8.0 - here) / 4.0).clamp(0.0, 1.0) as f32);
            // At least twelve bins, and at least the partition and its
            // two neighbours.
            let mut low = edges[partition.saturating_sub(1)];
            let mut high = edges[(partition + 2).min(partitions)];
            while high - low < 12 && (low > 0 || high < bins) {
                low = low.saturating_sub(1);
                high = (high + 1).min(bins);
            }
            around.push((low, high));
        }
        let mut spread = vec![0f32; partitions * partitions];
        for maskee in 0..partitions {
            let mut total = 0.0;
            let mut row = vec![0f64; partitions];
            for (masker, value) in row.iter_mut().enumerate() {
                let reach = spreading(f64::from(place[maskee]) - f64::from(place[masker]));
                *value = if reach < 1e-6 { 0.0 } else { reach };
                total += *value;
            }
            for (masker, value) in row.iter().enumerate() {
                spread[maskee * partitions + masker] = (value / total) as f32;
            }
        }
        let mut bands = Vec::new();
        for pair in band_edges.windows(2) {
            let low = f64::from(pair[0]) * bins as f64 / lines as f64;
            let high = f64::from(pair[1]) * bins as f64 / lines as f64;
            let mut under = Vec::new();
            for partition in 0..partitions {
                let from = (edges[partition] as f64).max(low);
                let to = (edges[partition + 1] as f64).min(high);
                if to > from {
                    let width = (edges[partition + 1] - edges[partition]) as f64;
                    under.push((partition, ((to - from) / width) as f32));
                }
            }
            bands.push(under);
        }
        let window = (0..size)
            .map(|at| (0.5 - 0.5 * (2.0 * PI * (at as f64 + 0.5) / size as f64).cos()) as f32)
            .collect();
        Bank {
            size,
            fourier: Fourier::new(size),
            window,
            partitions,
            edges,
            place,
            assumed,
            around,
            spread,
            bands,
        }
    }

    /// The spectrum of `samples` (as many as the block size) under the
    /// window: the first half of the bins.
    fn spectrum(&self, samples: &[f32], spectrum: &mut Spectrum) {
        let mut real = vec![0f32; self.size];
        let mut imaginary = vec![0f32; self.size];
        for (target, (sample, shape)) in real.iter_mut().zip(samples.iter().zip(&self.window)) {
            *target = sample * shape;
        }
        self.fourier.run(&mut real, &mut imaginary);
        let bins = self.size / 2;
        spectrum.real.clear();
        spectrum.real.extend_from_slice(&real[..bins]);
        spectrum.imaginary.clear();
        spectrum.imaginary.extend_from_slice(&imaginary[..bins]);
    }

    /// The energy and the masking threshold of each partition, from the
    /// energy of each bin. `offset` (decibels) is added to the
    /// signal-to-noise ratio every masker needs.
    fn mask(&self, energy: &[f32], offset: f32, masked: &mut Masked) {
        let partitions = self.partitions;
        masked.energy.clear();
        masked.threshold.clear();
        masked.lowered.clear();
        for partition in 0..partitions {
            let bins = &energy[self.edges[partition]..self.edges[partition + 1]];
            let total: f32 = bins.iter().sum();
            masked.energy.push(total);
            // How peaked the spectrum is around the partition: a tone
            // stands far above the mean, noise a little.
            let (low, high) = self.around[partition];
            let near = &energy[low..high];
            let count = near.len() as f32;
            let mean = near.iter().sum::<f32>() / count;
            let peak = near.iter().fold(0f32, |peak, value| peak.max(*value));
            let of_noise = 1.15 * (count.ln() + 0.58);
            let of_tone = 0.45 * count;
            let measured = if mean > 0.0 && of_tone > of_noise * 1.1 {
                ((peak / mean - of_noise) / (of_tone - of_noise)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let tonal = measured.max(self.assumed[partition]);
            let low = (10.0 - self.place[partition]).max(0.0);
            let tone = TONE_OFFSET + LOW_TONE * low;
            let needed = tonal * tone + (1.0 - tonal) * NOISE_OFFSET + offset;
            masked.lowered.push(total * decibels_down(needed));
        }
        for maskee in 0..partitions {
            let row = &self.spread[maskee * partitions..(maskee + 1) * partitions];
            let mut sum = 0f32;
            for (reach, masker) in row.iter().zip(&masked.lowered) {
                sum += reach * masker;
            }
            masked.threshold.push(sum);
        }
    }

    /// For each scalefactor band, the ratio of threshold to energy.
    fn ratios(&self, masked: &Masked, ratios: &mut [f32]) {
        for (ratio, under) in ratios.iter_mut().zip(&self.bands) {
            let mut energy = 0f32;
            let mut threshold = 0f32;
            for (partition, share) in under {
                energy += share * masked.energy[*partition];
                threshold += share * masked.threshold[*partition];
            }
            *ratio = if energy > 1e-30 {
                (threshold / energy).min(1.0)
            } else {
                1.0
            };
        }
    }
}

/// Ten to the power `-decibels / 10`.
fn decibels_down(decibels: f32) -> f32 {
    (-(decibels) * std::f32::consts::LN_10 / 10.0).exp()
}

/// Half a transform's bins.
#[derive(Default, Clone)]
pub struct Spectrum {
    real: Vec<f32>,
    imaginary: Vec<f32>,
}

impl Spectrum {
    /// The energy of each bin.
    fn energy(&self, energy: &mut Vec<f32>) {
        energy.clear();
        let pairs = self.real.iter().zip(&self.imaginary);
        energy.extend(pairs.map(|(real, imaginary)| real * real + imaginary * imaginary));
    }

    /// The spectra of the sum and the difference of two channels, each
    /// over the square root of two: what mid/side stereo codes.
    fn mid_side(left: &Spectrum, right: &Spectrum, mid: &mut Spectrum, side: &mut Spectrum) {
        let scale = std::f32::consts::FRAC_1_SQRT_2;
        let mix =
            |ones: &[f32], others: &[f32], sums: &mut Vec<f32>, differences: &mut Vec<f32>| {
                sums.clear();
                differences.clear();
                for (one, other) in ones.iter().zip(others) {
                    sums.push((one + other) * scale);
                    differences.push((one - other) * scale);
                }
            };
        mix(&left.real, &right.real, &mut mid.real, &mut side.real);
        mix(
            &left.imaginary,
            &right.imaginary,
            &mut mid.imaginary,
            &mut side.imaginary,
        );
    }
}

/// The energy and threshold of every partition of one block.
#[derive(Default, Clone)]
pub struct Masked {
    energy: Vec<f32>,
    threshold: Vec<f32>,
    /// Each partition's energy as a masker: lowered by the ratio it
    /// needs.
    lowered: Vec<f32>,
}

/// The model for one sample rate.
pub struct Model {
    long: Bank,
    short: Bank,
    /// The threshold in quiet of each long and each short scalefactor
    /// band, as energy of the transform's lines.
    quiet_long: [f32; 22],
    quiet_short: [f32; 13],
}

/// What the model says of one granule of one channel (or of the mid or
/// the side of two): the ratio of threshold to energy for each long
/// band, and for each short band of each window.
#[derive(Clone, Copy)]
pub struct Ratios {
    pub long: [f32; 22],
    pub short: [[f32; 13]; 3],
}

impl Default for Ratios {
    fn default() -> Ratios {
        Ratios {
            long: [1.0; 22],
            short: [[1.0; 13]; 3],
        }
    }
}

/// The spectra of one channel under one block: the long transform's,
/// and the one before it (for the limit on the threshold's rise).
#[derive(Default, Clone)]
pub struct Heard {
    long: Spectrum,
    before: Spectrum,
    short: [Spectrum; 3],
}

impl Model {
    pub fn new(rate: u32, table: usize) -> Model {
        let long = Bank::new(LONG_SIZE, rate, &LONG_BANDS[table], 576);
        let short = Bank::new(SHORT_SIZE, rate, &SHORT_BANDS[table], 192);
        let quiet_of = |edges: &[u16], lines: f64, band: usize| {
            let nyquist = f64::from(rate) / 2.0;
            let low = f64::from(edges[band]) / lines * nyquist;
            let high = f64::from(edges[band + 1]) / lines * nyquist;
            // The quietest audible tone anywhere in the band, taking
            // full scale as 96 dB: its power, as line energy, for every
            // critical band the band spans.
            let mut least = f64::MAX;
            for step in 0..=8 {
                let hertz = low + (high - low) * f64::from(step) / 8.0;
                least = least.min(quiet(hertz));
            }
            let amplitude = 10f64.powf((least - 96.0) / 20.0);
            let width = (bark(high) - bark(low)).max(1.0);
            (f64::from(GRANULE_ENERGY) * amplitude * amplitude / 2.0 * width) as f32
        };
        let mut quiet_long = [0f32; 22];
        for (band, value) in quiet_long.iter_mut().enumerate() {
            *value = quiet_of(&LONG_BANDS[table], 576.0, band);
        }
        let mut quiet_short = [0f32; 13];
        for (band, value) in quiet_short.iter_mut().enumerate() {
            // A short window holds a third of the granule's energy.
            *value = quiet_of(&SHORT_BANDS[table], 192.0, band) / 3.0;
        }
        Model {
            long,
            short,
            quiet_long,
            quiet_short,
        }
    }

    pub fn quiet_long(&self) -> &[f32; 22] {
        &self.quiet_long
    }

    pub fn quiet_short(&self) -> &[f32; 13] {
        &self.quiet_short
    }

    /// Takes the spectra of one channel under one block. `samples`
    /// starts 576 samples before the long transform's first: the
    /// transform before it is taken there. `short` says whether the
    /// short transforms are wanted, and `shorts` where each starts.
    pub fn hear(&self, samples: &[f32], short: bool, shorts: [usize; 3], heard: &mut Heard) {
        self.long.spectrum(&samples[..LONG_SIZE], &mut heard.before);
        self.long
            .spectrum(&samples[576..576 + LONG_SIZE], &mut heard.long);
        if short {
            for (spectrum, start) in heard.short.iter_mut().zip(shorts) {
                self.short
                    .spectrum(&samples[start..start + SHORT_SIZE], spectrum);
            }
        }
    }

    /// The spectra of the mid and the side of two channels.
    pub fn mid_side(left: &Heard, right: &Heard, mid: &mut Heard, side: &mut Heard) {
        Spectrum::mid_side(&left.long, &right.long, &mut mid.long, &mut side.long);
        Spectrum::mid_side(
            &left.before,
            &right.before,
            &mut mid.before,
            &mut side.before,
        );
        for window in 0..3 {
            let (ones, others) = (&left.short[window], &right.short[window]);
            Spectrum::mid_side(
                ones,
                others,
                &mut mid.short[window],
                &mut side.short[window],
            );
        }
    }

    /// The ratios for what was heard. `offset` (decibels) asks for more
    /// signal over noise when positive, less when negative.
    pub fn ratios(&self, heard: &Heard, short: bool, offset: f32, scratch: &mut Scratch) -> Ratios {
        let mut ratios = Ratios::default();
        heard.before.energy(&mut scratch.energy);
        self.long.mask(&scratch.energy, offset, &mut scratch.before);
        heard.long.energy(&mut scratch.energy);
        self.long.mask(&scratch.energy, offset, &mut scratch.masked);
        let earlier = &scratch.before.threshold;
        for (threshold, before) in scratch.masked.threshold.iter_mut().zip(earlier) {
            *threshold = threshold.min(RISE * before);
        }
        self.long.ratios(&scratch.masked, &mut ratios.long);
        if short {
            for window in 0..3 {
                heard.short[window].energy(&mut scratch.energy);
                self.short
                    .mask(&scratch.energy, offset, &mut scratch.masked);
                self.short
                    .ratios(&scratch.masked, &mut ratios.short[window]);
            }
        }
        ratios
    }
}

/// Buffers `Model::ratios` works in.
#[derive(Default)]
pub struct Scratch {
    energy: Vec<f32>,
    masked: Masked,
    before: Masked,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transform_finds_a_tone() {
        let fourier = Fourier::new(64);
        let mut real: Vec<f32> = (0..64)
            .map(|at| (2.0 * PI * 5.0 * at as f64 / 64.0).cos() as f32)
            .collect();
        let mut imaginary = vec![0f32; 64];
        fourier.run(&mut real, &mut imaginary);
        for bin in 0..32 {
            let size = (real[bin] * real[bin] + imaginary[bin] * imaginary[bin]).sqrt();
            let expected = if bin == 5 { 32.0 } else { 0.0 };
            assert!((size - expected).abs() < 1e-3, "bin {bin}: {size}");
        }
    }

    #[test]
    fn a_tone_masks_less_than_noise() {
        let model = Model::new(44100, 0);
        let mut state = 0x1234_5678u32;
        let noise: Vec<f32> = (0..1600)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as f32 / u32::MAX as f32 - 0.5
            })
            .collect();
        let tone: Vec<f32> = (0..1600)
            .map(|at| (2.0 * PI * 3000.0 * at as f64 / 44100.0).sin() as f32)
            .collect();
        let mut scratch = Scratch::default();
        let mut heard = Heard::default();
        model.hear(&noise, false, [0; 3], &mut heard);
        let of_noise = model.ratios(&heard, false, 0.0, &mut scratch);
        model.hear(&tone, false, [0; 3], &mut heard);
        let of_tone = model.ratios(&heard, false, 0.0, &mut scratch);
        // The band at 3 kHz: 3000 / 22050 * 576 = line 78, band 12.
        assert!(of_tone.long[12] < of_noise.long[12] / 4.0);
        assert!(of_noise.long[12] > 0.1 && of_noise.long[12] < 0.5);
    }
}
