//! The CELT layer of Opus (RFC 6716, section 4.3): a lapped transform
//! whose spectrum is coded as the energy of 21 bands and, for each
//! band, a shape of unit length. Used alone for music, and above 8 kHz
//! beside SILK in a hybrid frame.
//!
//! The arithmetic is floating point. Everything that decides how the
//! bits are read (the allocation, the angles between halves of a band)
//! is the specification's integer arithmetic, so the same bits are read
//! as by any other decoder; the samples differ from the reference
//! decoder's by rounding only.

mod bands;
mod mdct;
mod rate;

use self::bands::{Folding, Frame, SPREAD_NORMAL, next_random, read_shapes, renormalise};
use self::mdct::{Mdct, OVERLAP};
use self::rate::{Allocation, BIT_RESOLUTION, MAX_FINE_BITS, Request, allocate};
use super::range::RangeDecoder;
use super::tables::{
    CELT_BAND_EDGES, CELT_CACHE_CAPS, CELT_ENERGY_MEANS, CELT_ENERGY_MODEL, CELT_WINDOW,
};

/// The bands of the spectrum.
pub const BANDS: usize = 21;

/// Where each band starts, in coefficients of the shortest block (2.5
/// ms, 200 Hz a coefficient).
pub const BAND_EDGES: [i16; BANDS + 1] = CELT_BAND_EDGES;

/// The samples of the shortest block.
const SHORT_BLOCK: usize = 120;
/// The most samples of a frame: 20 ms.
pub const MAX_FRAME: usize = 960;
/// The samples kept before the newest: the pitch filter reaches back
/// 1024 and two more.
const HISTORY: usize = 2048;
/// The shortest period of the pitch filter.
const MIN_PERIOD: usize = 15;

/// How much of the last frame's energy predicts this one's, by frame
/// size.
const PREDICTION: [f32; 4] = [
    29440.0 / 32768.0,
    26112.0 / 32768.0,
    21248.0 / 32768.0,
    16384.0 / 32768.0,
];
/// How much of the band below predicts a band, by frame size.
const BETA: [f32; 4] = [
    30147.0 / 32768.0,
    22282.0 / 32768.0,
    12124.0 / 32768.0,
    6554.0 / 32768.0,
];
const BETA_INTRA: f32 = 4915.0 / 32768.0;

const SMALL_ENERGY_ICDF: [u8; 3] = [2, 1, 0];
const TRIM_ICDF: [u8; 11] = [126, 124, 119, 109, 87, 41, 19, 9, 4, 2, 0];
const SPREAD_ICDF: [u8; 4] = [25, 23, 2, 0];
const TAPSET_ICDF: [u8; 3] = [2, 1, 0];

/// How a band's time resolution changes, by frame size, then by
/// transient, the frame's choice and the band's bit.
const TIME_CHANGE: [[i8; 8]; 4] = [
    [0, -1, 0, -1, 0, -1, 0, -1],
    [0, -1, 0, -2, 1, 0, 1, -1],
    [0, -2, 0, -3, 2, 0, 1, -1],
    [0, -2, 0, -3, 3, 0, 1, -1],
];

/// The taps of the pitch filter's three shapes.
const TAPSETS: [[f32; 3]; 3] = [
    [0.306_640_62, 0.217_041_02, 0.129_638_67],
    [0.463_867_2, 0.268_066_4, 0.0],
    [0.799_804_7, 0.100_097_656, 0.0],
];

/// The filter that takes the pre-emphasis off.
const DEEMPHASIS: f32 = 0.850_006_1;

/// The energy a band is taken to have had before the first frame, and
/// after silence.
const SILENT_ENERGY: f32 = -28.0;

/// One frame's place in the stream.
#[derive(Clone, Copy)]
pub struct Shape {
    /// The frame is `120 << size_shift` samples.
    pub size_shift: usize,
    /// The channels the frame codes: the decoder's own count may
    /// differ, and one is then made of two or two of one.
    pub stream_channels: usize,
    /// The first band coded: 17 in a hybrid frame.
    pub start: usize,
    /// One past the last band coded: the audio bandwidth.
    pub end: usize,
}

#[derive(Clone, Copy, Default)]
struct Postfilter {
    period: usize,
    gain: f32,
    tapset: usize,
}

pub struct Celt {
    channels: usize,
    /// Each channel's newest samples before de-emphasis, and after them
    /// the half-windowed start of the next frame.
    history: [Vec<f32>; 2],
    /// Each band's log energy in the last frame, a channel after the
    /// other; then in the two frames before, for anti-collapse.
    energy: [f32; 2 * BANDS],
    energy_before: [f32; 2 * BANDS],
    energy_before_that: [f32; 2 * BANDS],
    deemphasis: [f32; 2],
    postfilter: Postfilter,
    postfilter_before: Postfilter,
    seed: u32,
    mdct: Mdct,
    folding: Box<Folding>,
    /// The normalized spectrum of each channel.
    shapes: [Vec<f32>; 2],
    /// The spectrum of each channel.
    spectrum: [Vec<f32>; 2],
}

impl Celt {
    pub fn new(channels: usize) -> Celt {
        Celt {
            channels: channels.clamp(1, 2),
            history: [vec![0.0; HISTORY + OVERLAP], vec![0.0; HISTORY + OVERLAP]],
            energy: [0.0; 2 * BANDS],
            energy_before: [SILENT_ENERGY; 2 * BANDS],
            energy_before_that: [SILENT_ENERGY; 2 * BANDS],
            deemphasis: [0.0; 2],
            postfilter: Postfilter::default(),
            postfilter_before: Postfilter::default(),
            seed: 0,
            mdct: Mdct::new(),
            folding: Box::default(),
            shapes: [vec![0.0; MAX_FRAME], vec![0.0; MAX_FRAME]],
            spectrum: [vec![0.0; MAX_FRAME], vec![0.0; MAX_FRAME]],
        }
    }

    /// Forgets everything but the channel count: as before the first
    /// frame.
    pub fn reset(&mut self) {
        for channel in &mut self.history {
            channel.fill(0.0);
        }
        self.energy = [0.0; 2 * BANDS];
        self.energy_before = [SILENT_ENERGY; 2 * BANDS];
        self.energy_before_that = [SILENT_ENERGY; 2 * BANDS];
        self.deemphasis = [0.0; 2];
        self.postfilter = Postfilter::default();
        self.postfilter_before = Postfilter::default();
        self.seed = 0;
    }

    /// The range coder's state after the last frame.
    pub fn final_range(&self) -> u32 {
        self.seed
    }

    /// Decodes one frame of `120 << shape.size_shift` samples from
    /// `range` into `output`, interleaved by the decoder's channels and
    /// at full scale 1.0.
    pub fn decode(&mut self, range: &mut RangeDecoder<'_>, shape: Shape, output: &mut [f32]) {
        let size_shift = shape.size_shift.min(3);
        let blocks = 1usize << size_shift;
        let samples = SHORT_BLOCK << size_shift;
        let coded = shape.stream_channels.clamp(1, 2);
        let end = shape.end.clamp(1, BANDS);
        let start = shape.start.min(end - 1);
        let length = range.storage() as i32;
        let mut total_bits = length * 8;
        if coded == 1 {
            for band in 0..BANDS {
                self.energy[band] = self.energy[band].max(self.energy[BANDS + band]);
            }
        }
        let mut told = range.tell();
        let silence = if told >= total_bits {
            true
        } else if told == 1 {
            range.bit_logp(15)
        } else {
            false
        };
        if silence {
            // As if every bit had been read.
            told = total_bits;
            range.skip_bits(told - range.tell());
        }
        let mut postfilter = Postfilter::default();
        if start == 0 && told + 16 <= total_bits {
            if range.bit_logp(1) {
                let octave = range.uint(6);
                let period = (16u32 << octave) + range.bits(4 + octave) - 1;
                let gain_index = range.bits(3);
                let mut tapset = 0;
                if range.tell() + 2 <= total_bits {
                    tapset = range.icdf(&TAPSET_ICDF, 2);
                }
                postfilter = Postfilter {
                    period: period as usize,
                    gain: 0.09375 * (gain_index + 1) as f32,
                    tapset,
                };
            }
            told = range.tell();
        }
        let mut transient = false;
        if size_shift > 0 && told + 3 <= total_bits {
            transient = range.bit_logp(3);
            told = range.tell();
        }
        let intra = told + 3 <= total_bits && range.bit_logp(3);
        self.coarse_energy(range, start, end, intra, coded, size_shift);
        let time_changes = time_changes(range, start, end, transient, size_shift);
        told = range.tell();
        let mut spread = SPREAD_NORMAL;
        if told + 4 <= total_bits {
            spread = range.icdf(&SPREAD_ICDF, 5) as i32;
        }
        let mut caps = [0i32; BANDS];
        for (band, cap) in caps.iter_mut().enumerate() {
            let width =
                (i32::from(BAND_EDGES[band + 1]) - i32::from(BAND_EDGES[band])) << size_shift;
            let row = BANDS * (2 * size_shift + coded - 1) + band;
            *cap = ((i32::from(CELT_CACHE_CAPS[row]) + 64) * coded as i32 * width) >> 2;
        }
        // Bands boosted beyond their share.
        let mut offsets = [0i32; BANDS];
        let mut boost_logp = 6;
        total_bits <<= BIT_RESOLUTION;
        let mut told_frac = range.tell_frac();
        for band in start..end {
            let width = (coded as i32
                * (i32::from(BAND_EDGES[band + 1]) - i32::from(BAND_EDGES[band])))
                << size_shift;
            // Six bits, but at most a bit a sample and at least an
            // eighth.
            let quanta = (width << BIT_RESOLUTION).min((6 << BIT_RESOLUTION).max(width));
            let mut loop_logp = boost_logp;
            let mut boost = 0;
            while told_frac + (loop_logp << BIT_RESOLUTION) < total_bits && boost < caps[band] {
                let more = range.bit_logp(loop_logp as u32);
                told_frac = range.tell_frac();
                if !more {
                    break;
                }
                boost += quanta;
                total_bits -= quanta;
                loop_logp = 1;
            }
            offsets[band] = boost;
            if boost > 0 {
                boost_logp = (boost_logp - 1).max(2);
            }
        }
        let trim = if told_frac + (6 << BIT_RESOLUTION) <= total_bits {
            range.icdf(&TRIM_ICDF, 7) as i32
        } else {
            5
        };
        let mut bits = ((length * 8) << BIT_RESOLUTION) - range.tell_frac() - 1;
        let anti_collapse_reserve = if transient
            && size_shift >= 2
            && bits >= ((size_shift as i32 + 2) << BIT_RESOLUTION)
        {
            1 << BIT_RESOLUTION
        } else {
            0
        };
        bits -= anti_collapse_reserve;
        let request = Request {
            start,
            end,
            offsets: &offsets,
            caps: &caps,
            trim,
            total: bits,
            channels: coded,
            size_shift: size_shift as i32,
        };
        let allocation = allocate(&request, range);
        self.fine_energy(range, start, end, &allocation, coded);
        // The shapes.
        let mut collapse_masks = [0u8; 2 * BANDS];
        let band_start = blocks * usize::from(BAND_EDGES[start] as u16);
        let band_end = blocks * usize::from(BAND_EDGES[end] as u16);
        for shape in &mut self.shapes {
            shape[..band_start].fill(0.0);
            shape[band_end..samples].fill(0.0);
        }
        let frame = Frame {
            start,
            end,
            pulses: &allocation.pulses,
            short_blocks: transient,
            spread,
            dual_stereo: allocation.dual_stereo,
            intensity: allocation.intensity,
            time_changes: &time_changes,
            total_bits: length * (8 << BIT_RESOLUTION) - anti_collapse_reserve,
            balance: allocation.balance,
            size_shift: size_shift as i32,
            coded_bands: allocation.coded_bands,
            disable_inversion: self.channels == 1,
        };
        let (first, second) = self.shapes.split_at_mut(1);
        let x = &mut first[0][..samples];
        let y = if coded == 2 {
            Some(&mut second[0][..samples])
        } else {
            None
        };
        read_shapes(
            &frame,
            x,
            y,
            &mut collapse_masks,
            &mut self.folding,
            range,
            &mut self.seed,
        );
        let mut anti_collapse = false;
        if anti_collapse_reserve > 0 {
            anti_collapse = range.bits(1) != 0;
        }
        let left = length * 8 - range.tell();
        self.final_energy(range, start, end, &allocation, left, coded);
        if anti_collapse {
            self.anti_collapse(&collapse_masks, size_shift, coded, start, end, &allocation);
        }
        if silence {
            self.energy = [SILENT_ENERGY; 2 * BANDS];
        }
        // From shapes and energies to a spectrum.
        for channel in 0..coded {
            let spectrum = &mut self.spectrum[channel];
            spectrum[..samples].fill(0.0);
            if silence {
                continue;
            }
            for band in start..end {
                let log_energy =
                    (self.energy[channel * BANDS + band] + CELT_ENERGY_MEANS[band]).min(32.0);
                let gain = log_energy.exp2();
                let from = blocks * usize::from(BAND_EDGES[band] as u16);
                let to = blocks * usize::from(BAND_EDGES[band + 1] as u16);
                let shape = &self.shapes[channel][from..to];
                for (value, unit) in spectrum[from..to].iter_mut().zip(shape) {
                    *value = unit * gain;
                }
            }
        }
        if self.channels == 2 && coded == 1 {
            let (first, second) = self.spectrum.split_at_mut(1);
            second[0][..samples].copy_from_slice(&first[0][..samples]);
        }
        if self.channels == 1 && coded == 2 {
            let (first, second) = self.spectrum.split_at_mut(1);
            for (value, other) in first[0][..samples].iter_mut().zip(&second[0][..samples]) {
                *value = 0.5 * (*value + *other);
            }
        }
        self.synthesize(samples, size_shift, transient, postfilter);
        if coded == 1 {
            let (first, second) = self.energy.split_at_mut(BANDS);
            second.copy_from_slice(first);
        }
        if !transient {
            self.energy_before_that = self.energy_before;
            self.energy_before = self.energy;
        } else {
            for (before, now) in self.energy_before.iter_mut().zip(self.energy.iter()) {
                *before = before.min(*now);
            }
        }
        for channel in 0..2 {
            for band in (0..start).chain(end..BANDS) {
                let at = channel * BANDS + band;
                self.energy[at] = 0.0;
                self.energy_before[at] = SILENT_ENERGY;
                self.energy_before_that[at] = SILENT_ENERGY;
            }
        }
        self.seed = range.range();
        self.emit(samples, output);
    }

    fn coarse_energy(
        &mut self,
        range: &mut RangeDecoder<'_>,
        start: usize,
        end: usize,
        intra: bool,
        coded: usize,
        size_shift: usize,
    ) {
        let model = &CELT_ENERGY_MODEL[(size_shift * 2 + usize::from(intra)) * 42..];
        let (coefficient, beta) = if intra {
            (0.0, BETA_INTRA)
        } else {
            (PREDICTION[size_shift], BETA[size_shift])
        };
        let budget = range.storage() as i32 * 8;
        let mut previous = [0f32; 2];
        for band in start..end {
            for (channel, carried) in previous.iter_mut().enumerate().take(coded) {
                let left = budget - range.tell();
                let step = if left >= 15 {
                    let at = 2 * band.min(20);
                    let zero = u32::from(model[at]) << 7;
                    let decay = u32::from(model[at + 1]) << 6;
                    laplace(range, zero, decay)
                } else if left >= 2 {
                    let symbol = range.icdf(&SMALL_ENERGY_ICDF, 2) as i32;
                    (symbol >> 1) ^ -(symbol & 1)
                } else if left >= 1 {
                    -i32::from(range.bit_logp(1))
                } else {
                    -1
                };
                let step = step as f32;
                let at = channel * BANDS + band;
                let old = self.energy[at].max(-9.0);
                self.energy[at] = coefficient * old + *carried + step;
                *carried += step - beta * step;
            }
        }
    }

    fn fine_energy(
        &mut self,
        range: &mut RangeDecoder<'_>,
        start: usize,
        end: usize,
        allocation: &Allocation,
        coded: usize,
    ) {
        for band in start..end {
            let bits = allocation.fine_bits[band];
            if bits <= 0 {
                continue;
            }
            for channel in 0..coded {
                let step = range.bits(bits as u32) as f32;
                let scale = (1 << (14 - bits)) as f32 / 16384.0;
                self.energy[channel * BANDS + band] += (step + 0.5) * scale - 0.5;
            }
        }
    }

    /// Spends the bits left at the end of the frame on one more bit of
    /// energy for the bands that want it most.
    fn final_energy(
        &mut self,
        range: &mut RangeDecoder<'_>,
        start: usize,
        end: usize,
        allocation: &Allocation,
        mut left: i32,
        coded: usize,
    ) {
        for priority in 0..2 {
            for band in start..end {
                if left < coded as i32 {
                    break;
                }
                let bits = allocation.fine_bits[band];
                if bits >= MAX_FINE_BITS || allocation.fine_priority[band] != priority {
                    continue;
                }
                for channel in 0..coded {
                    let step = range.bits(1) as f32;
                    let scale = (1 << (14 - bits - 1)) as f32 / 16384.0;
                    self.energy[channel * BANDS + band] += (step - 0.5) * scale;
                    left -= 1;
                }
            }
        }
    }

    /// Fills the blocks of a transient frame that got no pulse with
    /// noise at the level of the frames before, so a band does not fall
    /// silent for a block.
    fn anti_collapse(
        &mut self,
        collapse_masks: &[u8; 2 * BANDS],
        size_shift: usize,
        coded: usize,
        start: usize,
        end: usize,
        allocation: &Allocation,
    ) {
        let blocks = 1usize << size_shift;
        let mut seed = self.seed;
        for band in start..end {
            let width = usize::from((BAND_EDGES[band + 1] - BAND_EDGES[band]) as u16);
            let samples = width << size_shift;
            // In eighths of a bit a sample.
            let depth = (1 + allocation.pulses[band]) / samples as i32;
            let threshold = 0.5 * (-0.125 * depth as f32).exp2();
            let root = 1.0 / (samples as f32).sqrt();
            for channel in 0..coded {
                let at = channel * BANDS + band;
                let mut before = self.energy_before[at];
                let mut before_that = self.energy_before_that[at];
                if coded == 1 {
                    before = before.max(self.energy_before[BANDS + band]);
                    before_that = before_that.max(self.energy_before_that[BANDS + band]);
                }
                let fallen = (self.energy[at] - before.min(before_that)).max(0.0);
                // Short blocks hold less energy than a long one.
                let mut level = 2.0 * (-fallen).exp2();
                if size_shift == 3 {
                    level *= std::f32::consts::SQRT_2;
                }
                level = level.min(threshold) * root;
                let from = usize::from(BAND_EDGES[band] as u16) << size_shift;
                let shape = &mut self.shapes[channel][from..from + samples];
                let mut filled = false;
                for block in 0..blocks {
                    if collapse_masks[band * coded + channel] & (1 << block) != 0 {
                        continue;
                    }
                    for index in 0..width {
                        seed = next_random(seed);
                        let noise = if seed & 0x8000 != 0 { level } else { -level };
                        shape[(index << size_shift) + block] = noise;
                    }
                    filled = true;
                }
                if filled {
                    renormalise(shape, 1.0);
                }
            }
        }
    }

    /// From each channel's spectrum to its samples: the inverse
    /// transform, overlapped with the frame before, then the pitch
    /// filter.
    fn synthesize(
        &mut self,
        samples: usize,
        size_shift: usize,
        transient: bool,
        postfilter: Postfilter,
    ) {
        let (block_shift, block_count) = if transient {
            (0, 1usize << size_shift)
        } else {
            (size_shift, 1)
        };
        let block = SHORT_BLOCK << block_shift;
        let newest = HISTORY - samples;
        self.postfilter.period = self.postfilter.period.max(MIN_PERIOD);
        self.postfilter_before.period = self.postfilter_before.period.max(MIN_PERIOD);
        for channel in 0..self.channels {
            let history = &mut self.history[channel];
            history.copy_within(samples..HISTORY, 0);
            // What the last frame left of itself starts this one.
            history.copy_within(HISTORY..HISTORY + OVERLAP, newest);
            history[newest + OVERLAP..].fill(0.0);
            for index in 0..block_count {
                let target = &mut history[newest + block * index..];
                self.mdct.backward(
                    block_shift,
                    &self.spectrum[channel],
                    index,
                    block_count,
                    target,
                );
            }
            comb_filter(
                history,
                newest,
                SHORT_BLOCK,
                self.postfilter_before,
                self.postfilter,
            );
            if size_shift != 0 {
                comb_filter(
                    history,
                    newest + SHORT_BLOCK,
                    samples - SHORT_BLOCK,
                    self.postfilter,
                    postfilter,
                );
            }
        }
        self.postfilter_before = self.postfilter;
        self.postfilter = postfilter;
        if size_shift != 0 {
            self.postfilter_before = self.postfilter;
        }
    }

    /// The newest `samples` of each channel, de-emphasized, into
    /// `output`.
    fn emit(&mut self, samples: usize, output: &mut [f32]) {
        let newest = HISTORY - samples;
        if self.channels == 2 {
            // Both channels in one pass: each filter is a chain of a
            // multiplication and an addition a sample, and two chains
            // run side by side.
            let [mut left_memory, mut right_memory] = self.deemphasis;
            let left = &self.history[0][newest..HISTORY];
            let right = &self.history[1][newest..HISTORY];
            let frames = output.chunks_exact_mut(2);
            for ((left_sample, right_sample), frame) in left.iter().zip(right).zip(frames) {
                let left_value = left_sample + left_memory;
                let right_value = right_sample + right_memory;
                left_memory = DEEMPHASIS * left_value;
                right_memory = DEEMPHASIS * right_value;
                frame[0] = left_value * (1.0 / 32768.0);
                frame[1] = right_value * (1.0 / 32768.0);
            }
            self.deemphasis = [left_memory, right_memory];
            return;
        }
        let mut memory = self.deemphasis[0];
        let source = &self.history[0][newest..HISTORY];
        for (sample, target) in source.iter().zip(output.iter_mut()) {
            let value = sample + memory;
            memory = DEEMPHASIS * value;
            *target = value * (1.0 / 32768.0);
        }
        self.deemphasis[0] = memory;
    }
}

/// Each band's change of time resolution: a bit a band, coded against
/// the band below, and one choice for the frame.
fn time_changes(
    range: &mut RangeDecoder<'_>,
    start: usize,
    end: usize,
    transient: bool,
    size_shift: usize,
) -> [i32; BANDS] {
    let mut budget = range.storage() as i32 * 8;
    let mut told = range.tell();
    let mut logp = if transient { 2 } else { 4 };
    let select_reserved = size_shift > 0 && told + logp < budget;
    budget -= i32::from(select_reserved);
    let mut changed = false;
    let mut current = false;
    let mut bits = [false; BANDS];
    for bit in bits.iter_mut().take(end).skip(start) {
        if told + logp <= budget {
            current ^= range.bit_logp(logp as u32);
            told = range.tell();
            changed |= current;
        }
        *bit = current;
        logp = if transient { 4 } else { 5 };
    }
    let row = &TIME_CHANGE[size_shift];
    let base = 4 * usize::from(transient);
    let mut select = false;
    if select_reserved && row[base + usize::from(changed)] != row[base + 2 + usize::from(changed)] {
        select = range.bit_logp(1);
    }
    let mut changes = [0i32; BANDS];
    for band in start..end {
        let at = base + 2 * usize::from(select) + usize::from(bits[band]);
        changes[band] = i32::from(row[at]);
    }
    changes
}

/// A value from a Laplace distribution whose zero has probability
/// `zero / 32768` and whose tail decays by `decay / 16384` a step.
fn laplace(range: &mut RangeDecoder<'_>, zero: u32, decay: u32) -> i32 {
    const MIN_PROBABILITY: u32 = 1;
    const TAIL_VALUES: u32 = 16;
    let found = range.decode_bin(15);
    let mut value = 0i32;
    let mut low = 0u32;
    let mut size = zero;
    if found >= size {
        value += 1;
        low = size;
        let tail_room = 32768 - MIN_PROBABILITY * (2 * TAIL_VALUES) - size;
        size = ((tail_room * (16384 - decay)) >> 15) + MIN_PROBABILITY;
        // The decaying part.
        while size > MIN_PROBABILITY && found >= low + 2 * size {
            size *= 2;
            low += size;
            size = ((size - 2 * MIN_PROBABILITY) * decay) >> 15;
            size += MIN_PROBABILITY;
            value += 1;
        }
        // Beyond it every value is as unlikely as can be.
        if size <= MIN_PROBABILITY {
            let steps = (found - low) >> 1;
            value += steps as i32;
            low += 2 * steps * MIN_PROBABILITY;
        }
        if found < low + size {
            value = -value;
        } else {
            low += size;
        }
    }
    range.update(low, (low + size).min(32768), 32768);
    value
}

/// The pitch filter over `count` samples of `history` from `at`: three
/// taps a side around a period back, crossing from the filter of the
/// frame before to this one's over the first 120 samples. In place: the
/// taps read what the filter already wrote.
fn comb_filter(history: &mut [f32], at: usize, count: usize, before: Postfilter, now: Postfilter) {
    if before.gain == 0.0 && now.gain == 0.0 {
        return;
    }
    let old_period = before.period.max(MIN_PERIOD);
    let new_period = now.period.max(MIN_PERIOD);
    if at < old_period.max(new_period) + 2 || at + count > history.len() {
        return;
    }
    let old_taps = TAPSETS[before.tapset.min(2)].map(|tap| tap * before.gain);
    let new_taps = TAPSETS[now.tapset.min(2)].map(|tap| tap * now.gain);
    let filter = |history: &[f32], index: usize, period: usize, taps: &[f32; 3]| -> f32 {
        let centre = index - period;
        taps[0] * history[centre]
            + taps[1] * (history[centre - 1] + history[centre + 1])
            + taps[2] * (history[centre - 2] + history[centre + 2])
    };
    let crossing = OVERLAP.min(count);
    for (offset, window) in CELT_WINDOW.iter().enumerate().take(crossing) {
        let index = at + offset;
        let fade = window * window;
        let old = filter(history, index, old_period, &old_taps);
        let new = filter(history, index, new_period, &new_taps);
        history[index] += (1.0 - fade) * old + fade * new;
    }
    if now.gain == 0.0 {
        return;
    }
    for offset in crossing..count {
        let index = at + offset;
        history[index] += filter(history, index, new_period, &new_taps);
    }
}
