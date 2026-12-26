//! The encoder: samples in, raw data blocks (one access unit of 1024
//! samples a channel each) out.
//!
//! A block's transform reaches over two frames of samples, so the
//! stream starts with a frame of silence before the first sample: what
//! a decoder gives first is that silence (`PRIMING`), and a container
//! says to cut it (an MP4 edit list).
//!
//! For each block, in order:
//!
//! 1. Block switching. Each channel's samples, high-passed, are cut
//!    into stretches of 128; a stretch with six times the energy of the
//!    three before it is an attack, and a block with an attack is coded
//!    as eight short windows, as is the block before it when that one's
//!    window has yet to fall away where the attack is. The decision is
//!    made a block ahead, since the long block before a short one must
//!    end in a short slope (a start block).
//! 2. The transform, and the psychoacoustic model (`psycho`) on its
//!    lines: each band's energy and the noise it masks. The short
//!    windows are then grouped (a group shares its scale factors) the
//!    way that takes fewest bits at those thresholds: a quiet window
//!    beside a loud one is worth scale factors of its own.
//! 3. Mid and side. In a channel pair each band is coded as left and
//!    right or as their half sum and half difference, whichever the
//!    perceptual entropy says needs fewer bits (the mid and side are
//!    each allowed the noise the quieter of left and right is), and all
//!    bands one way when the mask's bit a band costs more than it saves.
//! 4. Rate control. Every band's allowed noise is raised or lowered by
//!    one level (in decibels) for the whole frame. A band's scale factor
//!    is first estimated from its allowed noise (and how far off that
//!    was last time), then moved a step at a time until the noise is
//!    within it; the factors are smoothed where their differences cost
//!    more bits than finer lines (`smooth_factors`); the lines are
//!    quantised and Huffman coded with the codebooks and sections that
//!    cost fewest bits (`huffman::choose_books`). At a variable rate the
//!    level is the quality's; at a constant one it is searched for: the
//!    lowest whose frame fits the bits it is given, probing where the
//!    line through the last two probes says the bits are right. Where a
//!    short block is loudest the level does not take a band out: that is
//!    the attack.
//! 5. The bit reservoir (constant rate). A frame is given the mean
//!    bits, more when its perceptual entropy is above the running mean,
//!    less when below, from the bits earlier frames left; what the
//!    reservoir cannot hold is written as fill.

// The loops here run one position over several tables at once.
#![allow(clippy::needless_range_loop)]

use super::huffman::{
    BOOK_ZERO, MAX_STEP, UNUSABLE, band_costs, choose_books, step_bits, write_band, write_sections,
    write_step,
};
use super::math;
use super::mdct::{Mdct, sine_window};
use super::psycho::{self, Bands, Masking};
use super::quantize::{UNIT, estimate_factor, lowest_factor, noise_at, quantise};
use crate::format::Effort;
use crate::io::aac::SAMPLE_RATES;
use crate::io::aac::tables::{SWB_OFFSET_128, SWB_OFFSET_1024};
use crate::io::mp3::bits::BitWriter;

/// Samples a channel in a frame.
pub const FRAME: usize = 1024;
const SHORT: usize = 128;
/// The samples of silence a decoder gives before the first.
pub const PRIMING: u64 = FRAME as u64;
/// The most bits a channel's frame may take (the decoder's buffer).
const CHANNEL_BITS: usize = 6144;

/// How many times the energy before it a stretch must hold to be an
/// attack, and the least energy (of the high-passed samples, a
/// stretch's mean square) that can be one.
const ATTACK: f32 = 6.0;
const ATTACK_FLOOR: f32 = 1.0e3;

/// The share of its loudest window's energy a group's windows must hold
/// in a band to be the loud part of the block there; the most noise such
/// a band is allowed, as a share of its energy; and the gain past which
/// even that rises.
const LOUD: f32 = 0.25;
const HELD: f32 = 0.06;
const HELD_GAIN: f32 = 100.0;

/// The bits a group's scale factors and sections take, a band.
const GROUP_BAND_BITS: f32 = 14.0;

/// What a step finer costs a band in bits, for each line that holds
/// something: a little under the 3/16 of a bit the larger values take.
const FINER_LINE_BITS: f32 = 0.06;

/// How fast a frame's bits fall as the level rises: their logarithm
/// by about this much a decibel.
const SLOPE: f32 = 0.07;

/// The share of its bits a frame's best probe must fill for the search
/// to end at the effort's probes, and the most probes it goes on for.
const STARVED: f32 = 0.8;
const MOST_PROBES: usize = 16;

/// How a stream's bitrate is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rate {
    /// Variable: whatever each frame needs for its noise to be masked,
    /// at a quality from 1 (smallest) to 100 (best).
    Variable(u8),
    /// Constant (on average, through the bit reservoir), in kilobits a
    /// second.
    Constant(u32),
}

/// The quality AAC is written at when none is asked for.
pub const QUALITY: u8 = 80;

/// The encoder's options from a quality, a bitrate (kilobits a second,
/// which wins) and an effort, as a conversion reads them.
pub fn settings(quality: Option<u8>, bitrate: Option<u32>, effort: Option<Effort>) -> Options {
    let rate = match bitrate {
        Some(kilobits) => Rate::Constant(kilobits),
        None => Rate::Variable(quality.unwrap_or(QUALITY)),
    };
    Options {
        rate,
        effort: effort.unwrap_or_default(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    pub rate: Rate,
    pub effort: Effort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sequence {
    OnlyLong,
    LongStart,
    EightShort,
    LongStop,
}

impl Sequence {
    fn code(self) -> u32 {
        match self {
            Sequence::OnlyLong => 0,
            Sequence::LongStart => 1,
            Sequence::EightShort => 2,
            Sequence::LongStop => 3,
        }
    }
}

/// One syntactic element and the input channels it codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Element {
    Single(usize),
    Pair(usize, usize),
    Lfe(usize),
}

/// The elements of each channel count with a standard arrangement,
/// from channels in WAV's order (front left, front right, centre, LFE,
/// back left, back right, side left, side right), and the arrangement's
/// number.
fn arrangement(channels: usize) -> Option<(u8, Vec<Element>)> {
    use Element::{Lfe, Pair, Single};
    Some(match channels {
        1 => (1, vec![Single(0)]),
        2 => (2, vec![Pair(0, 1)]),
        3 => (3, vec![Single(2), Pair(0, 1)]),
        5 => (5, vec![Single(2), Pair(0, 1), Pair(3, 4)]),
        6 => (6, vec![Single(2), Pair(0, 1), Pair(4, 5), Lfe(3)]),
        _ => return None,
    })
}

/// Where the sound is cut off, by kilobits a second for each channel at
/// 44.1 kHz.
const CUTOFF_OF_RATE: [(f32, f32); 10] = [
    (16.0, 5500.0),
    (24.0, 8000.0),
    (32.0, 11000.0),
    (40.0, 13000.0),
    (48.0, 14500.0),
    (56.0, 15500.0),
    (64.0, 16500.0),
    (80.0, 18000.0),
    (96.0, 19500.0),
    (128.0, 20000.0),
];

/// The threshold level and cutoff of each quality: the level is in
/// decibels over what the model allows.
const LEVEL_OF_QUALITY: [(f32, f32); 11] = [
    (1.0, 9.5),
    (10.0, 6.6),
    (20.0, 4.0),
    (30.0, 2.0),
    (40.0, 0.0),
    (50.0, -2.2),
    (60.0, -3.6),
    (70.0, -5.5),
    (80.0, -9.0),
    (90.0, -12.3),
    (100.0, -18.0),
];
const CUTOFF_OF_QUALITY: [(f32, f32); 11] = [
    (1.0, 6000.0),
    (10.0, 8000.0),
    (20.0, 10000.0),
    (30.0, 12000.0),
    (40.0, 14000.0),
    (50.0, 15000.0),
    (60.0, 16000.0),
    (70.0, 17000.0),
    (80.0, 19000.0),
    (90.0, 19500.0),
    (100.0, 20000.0),
];

/// `table` (ascending in its first column) read at `at`, between rows
/// in a straight line.
fn between(table: &[(f32, f32)], at: f32) -> f32 {
    let Some(first) = table.first() else {
        return 0.0;
    };
    if at <= first.0 {
        return first.1;
    }
    for pair in table.windows(2) {
        let (low, high) = (pair[0], pair[1]);
        if at <= high.0 {
            let share = (at - low.0) / (high.0 - low.0);
            return low.1 + share * (high.1 - low.1);
        }
    }
    table[table.len() - 1].1
}

enum Mode {
    Variable { level: f32 },
    Constant { mean: f64 },
}

/// The windows' rising halves, long and short: sine windows (the
/// Kaiser-Bessel shape is never chosen, so `shape` is always 0).
struct Windows {
    long: [Vec<f32>; 1],
    short: [Vec<f32>; 1],
}

/// What does not change from frame to frame.
struct Setup {
    channels: usize,
    rate_index: usize,
    arrangement: u8,
    elements: Vec<Element>,
    long_bands: Bands,
    short_bands: Bands,
    /// The bands coded: below the cutoff.
    long_limit: usize,
    short_limit: usize,
    mode: Mode,
    effort: Effort,
    windows: Windows,
}

/// A channel's state between blocks.
struct Channel {
    /// Samples from the start of the current block.
    pending: Vec<f32>,
    sequence: Sequence,
    /// The shape the last block ended with: 0 sine, 1 Kaiser.
    shape: usize,
    /// Whether the current block and the next have an attack.
    attack_now: bool,
    attack_next: bool,
    /// The energies of the last three stretches before the next block's.
    recent: [f32; 3],
    started: bool,
    /// The last long block's thresholds.
    previous: Vec<f32>,
    has_previous: bool,
}

/// One channel of one block, analysed.
struct Analysed {
    /// The lines in the order they are coded: by group, band, window.
    lines: Vec<f32>,
    /// The lines' magnitudes to the power 3/4.
    compressed: Vec<f32>,
    /// For each coded band (by group then band): where its lines are,
    /// their energy, the noise allowed, the sum of the square roots of
    /// the magnitudes, and the largest compressed magnitude.
    starts: Vec<usize>,
    energy: Vec<f32>,
    threshold: Vec<f32>,
    form: Vec<f32>,
    peak: Vec<f32>,
    /// Whether the band is where a short block is loudest: the level
    /// does not take it out (`allowed_noise`).
    loud: Vec<bool>,
    /// The perceptual entropy of the frame, in bits.
    entropy: f32,
}

/// The window decision a block's channels share (a pair codes with a
/// common window).
#[derive(Clone, Copy)]
struct Shape {
    sequence: Sequence,
    shape: usize,
    /// The window each short group starts at, and how many groups.
    group_lengths: [u8; 8],
    groups: usize,
    max_sfb: usize,
}

impl Shape {
    fn short(&self) -> bool {
        self.sequence == Sequence::EightShort
    }

    fn bands(&self) -> usize {
        self.groups * self.max_sfb
    }

    /// The `scale_factor_grouping` bits.
    fn grouping(&self) -> u32 {
        let mut bits = 0u32;
        let mut window = 0usize;
        for group in 0..self.groups {
            for member in 0..usize::from(self.group_lengths[group]) {
                if window > 0 {
                    bits <<= 1;
                    if member > 0 {
                        bits |= 1;
                    }
                }
                window += 1;
            }
        }
        bits
    }
}

/// A channel's coded block.
#[derive(Clone)]
struct Coded {
    factors: Vec<i32>,
    books: Vec<u8>,
    values: Vec<i16>,
    /// The channel stream's bits, without the element's header.
    bits: u32,
    /// For each band, how far its factor was from the estimate the last
    /// time it was coded: where the next search starts.
    correction: Vec<i8>,
}

impl Coded {
    fn new() -> Coded {
        Coded {
            factors: vec![0; 8 * 16],
            books: vec![0; 8 * 64],
            values: vec![0; FRAME],
            bits: 0,
            correction: vec![0; 8 * 64],
        }
    }
}

/// One channel's eight short windows: their lines, and what the model
/// says of each.
struct ShortWindows {
    lines: [[f32; SHORT]; 8],
    maskings: Vec<Masking>,
}

pub struct Encoder {
    setup: Setup,
    channels: Vec<Channel>,
    long: Mdct,
    short: Mdct,
    /// Scratch: a windowed block and a window's lines.
    windowed: Vec<f32>,
    transformed: Vec<f32>,
    shorts: Vec<ShortWindows>,
    analysed: Vec<Analysed>,
    coded: Vec<Coded>,
    /// Bits the constant rate has saved, the fraction of a bit the mean
    /// left over, and the mean perceptual entropy.
    reservoir: f64,
    entropy_mean: f32,
    /// The level the last frame was coded at.
    last_level: f32,
    blocks: u64,
    finished: bool,
}

impl Encoder {
    /// An encoder of `channels` at `sample_rate`; an error names what
    /// it cannot code.
    pub fn new(sample_rate: u32, channels: usize, options: &Options) -> Result<Encoder, String> {
        let Some(rate_index) = SAMPLE_RATES.iter().position(|rate| *rate == sample_rate) else {
            return Err(format!(
                "AAC holds audio at 8 to 96 kHz in the standard's steps (8, 11.025, 12, 16, 22.05, 24, 32, 44.1, 48, 64, 88.2 or 96 kHz), not {sample_rate} Hz, and audio is not resampled yet"
            ));
        };
        let Some((number, elements)) = arrangement(channels) else {
            return Err(format!(
                "AAC is written with 1, 2, 3, 5 or 6 (5.1) channels, not {channels}, and channels are not mixed yet"
            ));
        };
        let long_offsets = SWB_OFFSET_1024[rate_index];
        let short_offsets = SWB_OFFSET_128[rate_index];
        let nyquist = sample_rate as f32 / 2.0;
        // The bits each channel has, as they would be at 44.1 kHz.
        let (mode, cutoff) = match options.rate {
            Rate::Variable(quality) => {
                let quality = f32::from(quality.clamp(1, 100));
                let level = between(&LEVEL_OF_QUALITY, quality);
                (
                    Mode::Variable { level },
                    between(&CUTOFF_OF_QUALITY, quality),
                )
            }
            Rate::Constant(kilobits) => {
                let lowest = 8 * channels as u32;
                let highest =
                    (CHANNEL_BITS * channels) as u64 * u64::from(sample_rate) / FRAME as u64 / 1000;
                if u64::from(kilobits) < u64::from(lowest) || u64::from(kilobits) > highest {
                    return Err(format!(
                        "AAC at {sample_rate} Hz with {channels} channels is written at {lowest} to {highest} kbps, not {kilobits}"
                    ));
                }
                let mean = f64::from(kilobits) * 1000.0 * FRAME as f64 / f64::from(sample_rate);
                let scaled = kilobits as f32 / channels as f32 * 44100.0 / sample_rate as f32;
                (Mode::Constant { mean }, between(&CUTOFF_OF_RATE, scaled))
            }
        };
        let cutoff = cutoff.min(nyquist);
        let limit = |offsets: &[u16], lines: usize| {
            let line = (cutoff / nyquist * lines as f32) as usize;
            offsets
                .iter()
                .skip(1)
                .position(|edge| usize::from(*edge) >= line)
                .map_or(offsets.len() - 1, |band| band + 1)
        };
        let long_limit = limit(long_offsets, FRAME);
        let short_limit = limit(short_offsets, SHORT);
        let setup = Setup {
            channels,
            rate_index,
            arrangement: number,
            elements,
            long_bands: Bands::new(long_offsets, sample_rate, FRAME),
            short_bands: Bands::new(short_offsets, sample_rate, SHORT),
            long_limit,
            short_limit,
            mode,
            effort: options.effort,
            windows: Windows {
                long: [sine_window(2 * FRAME)],
                short: [sine_window(2 * SHORT)],
            },
        };
        let channel_states = (0..channels)
            .map(|_| Channel {
                // The first frame is silence: the priming.
                pending: vec![0.0; FRAME],
                sequence: Sequence::OnlyLong,
                shape: 0,
                attack_now: false,
                attack_next: false,
                recent: [0.0; 3],
                started: false,
                previous: vec![0.0; long_offsets.len()],
                has_previous: false,
            })
            .collect();
        let analysed = (0..channels)
            .map(|_| Analysed {
                lines: vec![0.0; FRAME],
                compressed: vec![0.0; FRAME],
                starts: Vec::with_capacity(8 * 16 + 1),
                energy: Vec::with_capacity(8 * 16),
                threshold: Vec::with_capacity(8 * 16),
                form: Vec::with_capacity(8 * 16),
                peak: Vec::with_capacity(8 * 16),
                loud: Vec::with_capacity(8 * 16),
                entropy: 0.0,
            })
            .collect();
        let shorts = (0..channels)
            .map(|_| ShortWindows {
                lines: [[0.0; SHORT]; 8],
                maskings: vec![Masking::new(setup.short_bands.count()); 8],
            })
            .collect();
        Ok(Encoder {
            setup,
            channels: channel_states,
            long: Mdct::new(2 * FRAME),
            short: Mdct::new(2 * SHORT),
            windowed: vec![0.0; 2 * FRAME],
            transformed: vec![0.0; FRAME],
            shorts,
            analysed,
            coded: (0..channels).map(|_| Coded::new()).collect(),
            reservoir: 0.0,
            entropy_mean: 0.0,
            last_level: 0.0,
            blocks: 0,
            finished: false,
        })
    }

    /// The AudioSpecificConfig: AAC-LC, the rate's index, the
    /// arrangement, frames of 1024.
    pub fn config(&self) -> [u8; 2] {
        let object = 2u16;
        let index = self.setup.rate_index as u16;
        let arrangement = u16::from(self.setup.arrangement);
        let bits = (object << 11) | (index << 7) | (arrangement << 3);
        bits.to_be_bytes()
    }

    pub fn rate_index(&self) -> usize {
        self.setup.rate_index
    }

    pub fn arrangement(&self) -> u8 {
        self.setup.arrangement
    }

    pub fn channels(&self) -> usize {
        self.setup.channels
    }

    /// Blocks written so far.
    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    /// Takes samples of one channel (full scale at one).
    pub fn push(&mut self, channel: usize, samples: impl Iterator<Item = f32>) {
        if let Some(state) = self.channels.get_mut(channel) {
            state.pending.extend(samples.map(|sample| sample * 32768.0));
        }
    }

    /// Codes every block the samples taken allow, each as one access
    /// unit handed to `emit`.
    pub fn blocks_ready(&mut self, emit: &mut dyn FnMut(&[u8])) {
        let mut bytes = Vec::new();
        while self
            .channels
            .iter()
            .all(|channel| channel.pending.len() >= 3 * FRAME)
        {
            bytes.clear();
            self.block(&mut bytes);
            emit(&bytes);
            for channel in &mut self.channels {
                channel.pending.drain(..FRAME);
            }
        }
    }

    /// Codes what is left: silence after the last sample until a
    /// decoder has given it back. `samples` is how many (of a channel)
    /// were taken in all.
    pub fn finish(&mut self, samples: u64, emit: &mut dyn FnMut(&[u8])) {
        if self.finished {
            return;
        }
        self.finished = true;
        let needed = (samples + PRIMING).div_ceil(FRAME as u64);
        while self.blocks < needed {
            for channel in &mut self.channels {
                let wanted = 3 * FRAME;
                if channel.pending.len() < wanted {
                    channel.pending.resize(wanted, 0.0);
                }
            }
            self.blocks_ready(emit);
        }
    }

    /// Codes the block at the start of the channels' samples.
    fn block(&mut self, bytes: &mut Vec<u8>) {
        let setup = &self.setup;
        // Attacks: the current block's were found last time; the next
        // block's now.
        for channel in &mut self.channels {
            if !channel.started {
                channel.started = true;
                channel.attack_next = find_attack(channel, 0);
            }
            channel.attack_now = channel.attack_next;
            channel.attack_next = find_attack(channel, FRAME);
        }
        // Each element's window, shared by a pair.
        let mut shapes: Vec<Shape> = Vec::with_capacity(setup.elements.len());
        for element in &setup.elements {
            let members: &[usize] = match element {
                Element::Single(channel) | Element::Lfe(channel) => &[*channel][..],
                Element::Pair(left, right) => &[*left, *right][..],
            };
            let lfe = matches!(element, Element::Lfe(_));
            let shape = decide_shape(setup, &self.channels, members, lfe);
            shapes.push(shape);
        }
        // Transform and model each channel.
        for (element, shape) in setup.elements.iter().zip(&mut shapes) {
            let members: &[usize] = match element {
                Element::Single(channel) | Element::Lfe(channel) => &[*channel][..],
                Element::Pair(left, right) => &[*left, *right][..],
            };
            if shape.short() {
                for &channel in members {
                    transform_short(
                        setup,
                        &self.channels[channel],
                        shape,
                        &mut self.short,
                        &mut self.windowed,
                        &mut self.shorts[channel],
                    );
                }
                group_windows(shape, &self.shorts, members, &setup.short_bands);
            }
            for &channel in members {
                let state = &mut self.channels[channel];
                if shape.short() {
                    gather_short(
                        setup,
                        state,
                        shape,
                        &self.shorts[channel],
                        &mut self.analysed[channel],
                    );
                } else {
                    analyse_long(
                        setup,
                        state,
                        shape,
                        &mut self.long,
                        &mut self.windowed,
                        &mut self.transformed,
                        &mut self.analysed[channel],
                    );
                }
                state.sequence = shape.sequence;
                state.shape = shape.shape;
            }
        }
        // Mid and side.
        let mut masks: Vec<Vec<bool>> = Vec::with_capacity(setup.elements.len());
        for (element, shape) in setup.elements.iter().zip(&shapes) {
            let mut mask = vec![false; shape.bands()];
            if let Element::Pair(left, right) = element {
                let (first, second) = pair_mut(&mut self.analysed, *left, *right);
                decide_mid_side(first, second, &mut mask);
            }
            masks.push(mask);
        }
        let entropy: f32 = self.analysed.iter().map(|analysed| analysed.entropy).sum();
        // The frame's level: the quality's (coarser while the frame
        // passes the decoder's buffer), or the one its bits allow.
        let overhead = frame_overhead(setup, &shapes, &masks);
        let channels = setup.channels;
        let mode = match setup.mode {
            Mode::Variable { level } => Mode::Variable { level },
            Mode::Constant { mean } => Mode::Constant { mean },
        };
        match mode {
            Mode::Variable { level } => {
                let most = (CHANNEL_BITS * channels) as u32;
                let mut level = level;
                loop {
                    let bits = self.code_all(&shapes, level, true);
                    if bits + overhead <= most || level > 60.0 {
                        break;
                    }
                    level += 1.5;
                }
            }
            Mode::Constant { mean } => {
                let budget = self.budget(mean, entropy);
                let available = (budget as u32).saturating_sub(overhead);
                self.search(&shapes, available);
            }
        }
        // The final coding sits in `coded`.
        let setup = &self.setup;
        let mut writer = BitWriter::new();
        write_block(
            setup,
            &shapes,
            &masks,
            &self.coded,
            &self.analysed,
            &mut writer,
        );
        let used = writer.position() as f64;
        if let Mode::Constant { mean } = setup.mode {
            self.reservoir += mean - used;
            let capacity = (CHANNEL_BITS * setup.channels) as f64 - mean;
            if self.reservoir > capacity {
                // Fill, so that the rate stays what it was set to.
                let spare = ((self.reservoir - capacity) / 8.0).floor() as usize;
                write_fill(&mut writer, spare);
                self.reservoir -= (spare * 8) as f64;
            }
        }
        writer.write(7, 3);
        let block_bytes = writer.finish();
        bytes.extend_from_slice(&block_bytes);
        self.entropy_mean = if self.blocks == 0 {
            entropy
        } else {
            0.95 * self.entropy_mean + 0.05 * entropy
        };
        self.blocks += 1;
    }

    /// The bits a constant-rate frame of perceptual entropy `entropy` is
    /// given.
    fn budget(&self, mean: f64, entropy: f32) -> f64 {
        let most = (CHANNEL_BITS * self.setup.channels) as f64;
        let capacity = most - mean;
        let ratio = if self.entropy_mean > 0.0 {
            f64::from(entropy / self.entropy_mean)
        } else {
            1.0
        };
        // More for more entropy, and a tenth of what the reservoir holds
        // over half its capacity (less when under).
        let wanted =
            mean * math::pow(ratio.clamp(0.5, 2.5), 0.6) + 0.1 * (self.reservoir - capacity / 2.0);
        let floor = (mean * 0.5).max(mean + self.reservoir - capacity * 0.9);
        wanted
            .max(floor)
            .min(mean + self.reservoir.max(0.0))
            .min(most)
    }

    /// Codes the frame into `coded` at the lowest level at which its
    /// channels fit `available` bits.
    fn search(&mut self, shapes: &[Shape], available: u32) {
        let (probes, close) = match self.setup.effort {
            Effort::Fast => (3, 0.95),
            Effort::Balanced => (5, 0.97),
            Effort::Max => (9, 0.99),
        };
        let available = available.max(1);
        let thorough = self.setup.effort != Effort::Fast;
        // Silence takes the same bits at any level, and says nothing of
        // the level the sound after it wants.
        let silent = |analysed: &Analysed| analysed.energy.iter().all(|energy| *energy <= 0.0);
        if self.analysed.iter().all(silent) {
            self.code_all(shapes, self.last_level, thorough);
            return;
        }
        // Probes cost the two smallest codebooks a band can use; the
        // coding kept tries every one, which is never more bits. The
        // bits fall about exponentially as the level rises: each probe
        // goes where the line through the last two (or the usual slope)
        // says the bits are what is available, inside the bracket.
        let mut level = self.last_level;
        let mut fits: Option<(f32, u32)> = None;
        let mut over: Option<(f32, u32)> = None;
        let mut settled = false;
        for probe in 0..MOST_PROBES {
            // A frame unlike the one before it (a click after a pause)
            // starts far from its level: it is not left with a fraction
            // of its bits because the usual probes ran out.
            let starved = fits.is_none_or(|(_, best)| (best as f32) < STARVED * available as f32);
            if probe >= probes && !starved {
                break;
            }
            let bits = self.code_all(shapes, level, false);
            if bits <= available {
                if fits.is_none_or(|(_, best)| bits > best) {
                    fits = Some((level, bits));
                }
                if bits as f32 >= close * available as f32 {
                    settled = true;
                    break;
                }
            } else if over.is_none_or(|(_, least)| bits < least) {
                over = Some((level, bits));
            }
            let log_of = |bits: u32| math::ln(f64::from(bits.max(1))) as f32;
            let target = log_of(available) + (math::ln(f64::from(close)) / 2.0) as f32;
            let next = match (fits, over) {
                (Some((low_level, low_bits)), Some((high_level, high_bits))) => {
                    // Between a level that fits (more noise, fewer bits)
                    // and one that does not.
                    let span = log_of(high_bits) - log_of(low_bits);
                    let share = if span > 0.0 {
                        ((target - log_of(low_bits)) / span).clamp(0.1, 0.9)
                    } else {
                        0.5
                    };
                    low_level + share * (high_level - low_level)
                }
                _ => {
                    let step = (log_of(bits) - target) / SLOPE;
                    let step = if step.abs() < 0.25 {
                        0.25 * step.signum()
                    } else {
                        step.clamp(-24.0, 24.0)
                    };
                    (level + step).clamp(-100.0, 100.0)
                }
            };
            if next == level {
                // Nothing finer, or nothing coarser, to try.
                break;
            }
            level = next;
        }
        // Coarser until something fits.
        let mut chosen = match fits {
            Some((level, _)) => level,
            None => {
                let mut level = over.map_or(self.last_level, |(level, _)| level);
                loop {
                    level += 3.0;
                    let bits = self.code_all(shapes, level, false);
                    if bits <= available || level > 100.0 {
                        break level;
                    }
                }
            }
        };
        let bits = self.code_all(shapes, chosen, thorough);
        if bits > available {
            // Never so, but a frame must fit.
            while chosen < 100.0 && self.code_all(shapes, chosen, thorough) > available {
                chosen += 1.0;
            }
        }
        // The next frame starts where this one ended, or, when the
        // probes ran out before the bits came close, where the next probe
        // would have gone.
        self.last_level = if settled { chosen } else { level };
    }

    /// Codes every channel at `level` into `coded`, and gives their bits.
    fn code_all(&mut self, shapes: &[Shape], level: f32, thorough: bool) -> u32 {
        let setup = &self.setup;
        let gain = math::pow(10.0, f64::from(level) / 10.0) as f32;
        let smooth = setup.effort != Effort::Fast;
        let mut bits = 0u32;
        for (element, shape) in setup.elements.iter().zip(shapes) {
            let members: &[usize] = match element {
                Element::Single(channel) | Element::Lfe(channel) => &[*channel][..],
                Element::Pair(left, right) => &[*left, *right][..],
            };
            for &channel in members {
                bits += code_channel(
                    &self.analysed[channel],
                    shape,
                    gain,
                    thorough,
                    smooth,
                    &mut self.coded[channel],
                );
            }
        }
        bits
    }
}

/// Two channels' analyses at once.
fn pair_mut(
    analysed: &mut [Analysed],
    left: usize,
    right: usize,
) -> (&mut Analysed, &mut Analysed) {
    if left < right {
        let (low, high) = analysed.split_at_mut(right);
        (&mut low[left], &mut high[0])
    } else {
        let (low, high) = analysed.split_at_mut(left);
        (&mut high[0], &mut low[right])
    }
}

/// Whether the block starting `offset` samples into the channel's
/// samples must be coded short: whether one of its eight stretches
/// (stretch `j` is its samples 512 + 128 j to 640 + 128 j, what short
/// window `j` centres on) is an attack, or the first half of the stretch
/// after them is. That one is the next block's, but this block's window
/// falls away over its first half: a long one would take the attack in
/// and spread its noise over all that is before it.
fn find_attack(channel: &mut Channel, offset: usize) -> bool {
    let start = offset + 512;
    let Some(samples) = channel.pending.get(start..start + 9 * SHORT) else {
        return false;
    };
    let mut last = channel.pending.get(start - 1).copied().unwrap_or(0.0);
    let mut attack = false;
    for (stretch, part) in samples.chunks_exact(SHORT).enumerate() {
        let mut halves = [0.0f32; 2];
        for (half, samples) in halves.iter_mut().zip(part.chunks_exact(SHORT / 2)) {
            for sample in samples {
                let high = sample - last;
                last = *sample;
                *half += high * high;
            }
        }
        let energy = (halves[0] + halves[1]) / SHORT as f32;
        let before = channel.recent[0]
            .max(channel.recent[1])
            .max(channel.recent[2]);
        let found = energy > ATTACK * before && energy > ATTACK_FLOOR;
        if stretch == 8 {
            // The next block's own look at it is still to come.
            let early = halves[0] / (SHORT / 2) as f32 > ATTACK * before;
            return attack || (found && early);
        }
        attack |= found;
        channel.recent = [energy, channel.recent[0], channel.recent[1]];
    }
    attack
}

/// The window sequence of an element's block.
fn decide_shape(setup: &Setup, channels: &[Channel], members: &[usize], lfe: bool) -> Shape {
    let now = members.iter().any(|member| channels[*member].attack_now);
    let next = members.iter().any(|member| channels[*member].attack_next);
    let previous = channels[members[0]].sequence;
    let short_now = now && !lfe;
    let next = next && !lfe;
    let after_short = matches!(previous, Sequence::LongStart | Sequence::EightShort);
    let sequence = if short_now || (after_short && next) {
        Sequence::EightShort
    } else if after_short {
        Sequence::LongStop
    } else if next {
        Sequence::LongStart
    } else {
        Sequence::OnlyLong
    };
    let max_sfb = if lfe {
        // The low-frequency channel: up to about 240 Hz.
        let offsets = setup.long_bands.offsets;
        let rate = SAMPLE_RATES[setup.rate_index] as f32;
        let line = (240.0 / (rate / 2.0) * FRAME as f32) as usize;
        offsets
            .iter()
            .skip(1)
            .position(|edge| usize::from(*edge) >= line)
            .map_or(1, |band| band + 1)
            .min(setup.long_limit)
    } else if sequence == Sequence::EightShort {
        setup.short_limit
    } else {
        setup.long_limit
    };
    Shape {
        sequence,
        shape: 0,
        // A short block's groups are chosen by its windows' spectra
        // (`group_windows`).
        group_lengths: [1, 0, 0, 0, 0, 0, 0, 0],
        groups: 1,
        max_sfb,
    }
}

/// Windows, transforms and models one channel's eight short windows.
fn transform_short(
    setup: &Setup,
    state: &Channel,
    shape: &Shape,
    short: &mut Mdct,
    windowed: &mut [f32],
    windows: &mut ShortWindows,
) {
    let samples = &state.pending[..2 * FRAME];
    let bands = &setup.short_bands;
    let falling = &setup.windows.short[shape.shape];
    let each = windows.lines.iter_mut().zip(&mut windows.maskings);
    for (window, (lines, masking)) in each.enumerate() {
        let start = 448 + window * SHORT;
        let rising_shape = if window == 0 {
            state.shape
        } else {
            shape.shape
        };
        let rising = &setup.windows.short[rising_shape];
        for index in 0..SHORT {
            windowed[index] = samples[start + index] * rising[index];
            windowed[SHORT + index] = samples[start + SHORT + index] * falling[SHORT - 1 - index];
        }
        short.forward(&windowed[..2 * SHORT], lines);
        psycho::analyse(bands, lines, shape.max_sfb, false, None, masking);
    }
}

/// Groups a short block's windows the way that takes fewest bits, over
/// all the `members` (they share their groups).
///
/// A group shares its scale factors, so all of it is coded as finely as
/// its quietest window asks. The windows overlap: a sound that starts
/// near the edge of its stretch is also in the window next to it, and
/// that one, grouped with the silence beyond, is coded to the silence's
/// threshold. Such a group takes the frame's bits, and the level at
/// which it fits leaves nothing of the attack itself. So a run of
/// windows costs what its lines need at the least threshold in it, and
/// each group what its scale factors and sections take.
fn group_windows(shape: &mut Shape, shorts: &[ShortWindows], members: &[usize], bands: &Bands) {
    // The least cost of the windows before each, and the start of the
    // last group in it.
    let mut least_cost = [f32::MAX; 9];
    let mut group_start = [0usize; 9];
    least_cost[0] = 0.0;
    let side = GROUP_BAND_BITS * (shape.max_sfb * members.len()) as f32;
    for start in 0..8 {
        let mut thresholds = [[f32::MAX; 16]; 2];
        for end in start + 1..=8 {
            let mut cost = least_cost[start] + side;
            for (&member, thresholds) in members.iter().zip(&mut thresholds) {
                let maskings = &shorts[member].maskings;
                for band in 0..shape.max_sfb {
                    thresholds[band] = thresholds[band].min(maskings[end - 1].threshold[band]);
                    let lines = usize::from(bands.offsets[band + 1] - bands.offsets[band]);
                    for masking in &maskings[start..end] {
                        cost += band_entropy(masking.energy[band], thresholds[band], lines);
                    }
                }
            }
            if cost < least_cost[end] {
                least_cost[end] = cost;
                group_start[end] = start;
            }
        }
    }
    let mut lengths = [0u8; 8];
    let mut groups = 0usize;
    let mut end = 8usize;
    while end > 0 {
        let start = group_start[end];
        lengths[groups] = (end - start) as u8;
        groups += 1;
        end = start;
    }
    lengths[..groups].reverse();
    shape.group_lengths = lengths;
    shape.groups = groups;
}

/// Puts one channel's short windows in coding order: by group, band,
/// window.
fn gather_short(
    setup: &Setup,
    state: &mut Channel,
    shape: &Shape,
    windows: &ShortWindows,
    analysed: &mut Analysed,
) {
    let bands = &setup.short_bands;
    analysed.starts.clear();
    analysed.energy.clear();
    analysed.threshold.clear();
    analysed.loud.clear();
    let mut place = 0usize;
    let mut first_window = 0usize;
    for group in 0..shape.groups {
        let length = usize::from(shape.group_lengths[group]);
        for band in 0..shape.max_sfb {
            let start = usize::from(bands.offsets[band]);
            let end = usize::from(bands.offsets[band + 1]);
            analysed.starts.push(place);
            let mut energy = 0.0f32;
            let mut least = f32::MAX;
            for window in first_window..first_window + length {
                let lines = &windows.lines[window][start..end];
                analysed.lines[place..place + lines.len()].copy_from_slice(lines);
                place += lines.len();
                energy += windows.maskings[window].energy[band];
                least = least.min(windows.maskings[window].threshold[band]);
            }
            analysed.energy.push(energy);
            analysed.threshold.push(least * length as f32);
            let loudest = windows
                .maskings
                .iter()
                .map(|masking| masking.energy[band])
                .fold(0.0, f32::max);
            analysed.loud.push(energy >= LOUD * loudest * length as f32);
        }
        first_window += length;
    }
    analysed.starts.push(place);
    analysed.lines[place..].fill(0.0);
    state.has_previous = false;
    finish_analysis(analysed);
}

/// Windows, transforms and models one channel's long block.
fn analyse_long(
    setup: &Setup,
    state: &mut Channel,
    shape: &Shape,
    long: &mut Mdct,
    windowed: &mut [f32],
    transformed: &mut [f32],
    analysed: &mut Analysed,
) {
    let samples = &state.pending[..2 * FRAME];
    let windows = &setup.windows;
    let left_shape = state.shape;
    let right_shape = shape.shape;
    analysed.starts.clear();
    analysed.energy.clear();
    analysed.threshold.clear();
    analysed.loud.clear();
    let bands_count = shape.max_sfb;
    let long_rising = &windows.long;
    let short_window = &windows.short;
    let rising = &long_rising[left_shape];
    let falling = &long_rising[right_shape];
    match shape.sequence {
        Sequence::LongStop => {
            windowed[..448].fill(0.0);
            let short_rising = &short_window[left_shape];
            for index in 0..SHORT {
                windowed[448 + index] = samples[448 + index] * short_rising[index];
            }
            windowed[576..FRAME].copy_from_slice(&samples[576..FRAME]);
        }
        _ => {
            for index in 0..FRAME {
                windowed[index] = samples[index] * rising[index];
            }
        }
    }
    match shape.sequence {
        Sequence::LongStart => {
            windowed[FRAME..FRAME + 448].copy_from_slice(&samples[FRAME..FRAME + 448]);
            let short_falling = &short_window[right_shape];
            for index in 0..SHORT {
                windowed[FRAME + 448 + index] =
                    samples[FRAME + 448 + index] * short_falling[SHORT - 1 - index];
            }
            windowed[FRAME + 576..].fill(0.0);
        }
        _ => {
            for index in 0..FRAME {
                windowed[FRAME + index] = samples[FRAME + index] * falling[FRAME - 1 - index];
            }
        }
    }
    long.forward(&windowed[..2 * FRAME], transformed);
    analysed.lines.copy_from_slice(transformed);
    let bands = &setup.long_bands;
    let mut masking = Masking::new(bands.count());
    let previous = state.has_previous.then_some(&state.previous[..]);
    psycho::analyse(
        bands,
        transformed,
        bands_count,
        true,
        previous,
        &mut masking,
    );
    for band in 0..bands_count {
        analysed.starts.push(usize::from(bands.offsets[band]));
        analysed.energy.push(masking.energy[band]);
        analysed.threshold.push(masking.threshold[band]);
        analysed.loud.push(false);
    }
    let top = usize::from(bands.offsets[bands_count]);
    analysed.starts.push(top);
    analysed.lines[top..].fill(0.0);
    state.previous[..bands_count].copy_from_slice(&masking.raw[..bands_count]);
    state.has_previous = true;
    finish_analysis(analysed);
}

/// Fills what the coding needs of the lines: their compressed
/// magnitudes, each band's form factor and peak, and the entropy.
fn finish_analysis(analysed: &mut Analysed) {
    let bands = analysed.energy.len();
    analysed.form.clear();
    analysed.peak.clear();
    let mut entropy = 0.0f32;
    for band in 0..bands {
        let start = analysed.starts[band];
        let end = analysed.starts[band + 1];
        let mut form = 0.0f32;
        let mut peak = 0.0f32;
        for index in start..end {
            let magnitude = analysed.lines[index].abs();
            let root = magnitude.sqrt();
            let compressed = root * root.sqrt();
            analysed.compressed[index] = compressed;
            form += root;
            peak = peak.max(compressed);
        }
        analysed.form.push(form);
        analysed.peak.push(peak);
        entropy += band_entropy(analysed.energy[band], analysed.threshold[band], end - start);
    }
    analysed.entropy = entropy;
}

/// The perceptual entropy of a band: about the bits its lines need for
/// their noise to stay under the threshold.
fn band_entropy(energy: f32, threshold: f32, lines: usize) -> f32 {
    if threshold <= 0.0 || energy <= threshold {
        return 0.0;
    }
    0.5 * lines as f32 * math::log2(f64::from(energy / threshold)) as f32
}

/// Codes each band of a pair as mid and side where that needs fewer
/// bits, rewriting the lines and thresholds of those bands.
fn decide_mid_side(left: &mut Analysed, right: &mut Analysed, mask: &mut [bool]) {
    let bands = left.energy.len().min(mask.len());
    // Each band's entropy apart and together, and the energies of mid
    // and side.
    let mut apart_total = 0.0f32;
    let mut together_total = 0.0f32;
    let mut best_total = 0.0f32;
    let mut energies = [(0.0f32, 0.0f32); 8 * 16];
    for band in 0..bands {
        let start = left.starts[band];
        let end = left.starts[band + 1];
        let (mut mid_energy, mut side_energy) = (0.0f32, 0.0f32);
        for index in start..end {
            let mid = (left.lines[index] + right.lines[index]) * 0.5;
            let side = (left.lines[index] - right.lines[index]) * 0.5;
            mid_energy += mid * mid;
            side_energy += side * side;
        }
        energies[band] = (mid_energy, side_energy);
        let lines = end - start;
        let shared = left.threshold[band].min(right.threshold[band]);
        let apart = band_entropy(left.energy[band], left.threshold[band], lines)
            + band_entropy(right.energy[band], right.threshold[band], lines);
        let together =
            band_entropy(mid_energy, shared, lines) + band_entropy(side_energy, shared, lines);
        mask[band] = together < apart;
        apart_total += apart;
        together_total += together;
        best_total += apart.min(together);
    }
    // A mask band by band costs a bit a band: all one way may be cheaper.
    let chosen = best_total + bands as f32;
    if together_total <= chosen && together_total <= apart_total {
        mask[..bands].fill(true);
    } else if apart_total <= chosen {
        mask[..bands].fill(false);
    }
    for band in 0..bands {
        if !mask[band] {
            continue;
        }
        let start = left.starts[band];
        let end = left.starts[band + 1];
        for index in start..end {
            let mid = (left.lines[index] + right.lines[index]) * 0.5;
            let side = (left.lines[index] - right.lines[index]) * 0.5;
            left.lines[index] = mid;
            right.lines[index] = side;
        }
        let shared = left.threshold[band].min(right.threshold[band]);
        left.energy[band] = energies[band].0;
        right.energy[band] = energies[band].1;
        left.threshold[band] = shared;
        right.threshold[band] = shared;
    }
    finish_analysis(left);
    finish_analysis(right);
}

/// The noise a band is allowed at `gain`.
///
/// The threshold of noise is a few decibels under its energy, so a level
/// that high takes a band out whole. Where a short block is loudest that
/// is the attack itself, which nothing masks: its noise is held under
/// the band's energy, and the quieter windows give the bits, up to a
/// gain that only the lowest rates reach.
fn allowed_noise(energy: f32, threshold: f32, gain: f32, loud: bool) -> f32 {
    let allowed = threshold * gain;
    if loud && energy > threshold {
        let held = (energy * HELD).max(threshold) * (gain / HELD_GAIN).max(1.0);
        return allowed.min(held);
    }
    allowed
}

/// Codes one channel's block with every band's allowed noise times
/// `gain`, into `coded`; gives its bits (the channel stream without
/// `ics_info`).
fn code_channel(
    analysed: &Analysed,
    shape: &Shape,
    gain: f32,
    thorough: bool,
    smooth: bool,
    coded: &mut Coded,
) -> u32 {
    let bands = shape.bands();
    for band in 0..bands {
        let start = analysed.starts[band];
        let end = analysed.starts[band + 1];
        let energy = analysed.energy[band];
        let allowed = allowed_noise(energy, analysed.threshold[band], gain, analysed.loud[band]);
        coded.books[band] = BOOK_ZERO;
        coded.factors[band] = 0;
        if energy <= allowed || analysed.peak[band] <= 0.0 {
            coded.values[start..end].fill(0);
            continue;
        }
        let lines = &analysed.lines[start..end];
        let compressed = &analysed.compressed[start..end];
        let lowest = lowest_factor(analysed.peak[band]);
        // The estimate is off by about what it was off by last time in
        // this band (it underestimates the noise of small values).
        let estimate = estimate_factor(allowed, analysed.form[band]).max(lowest);
        let mut factor = (estimate + i32::from(coded.correction[band])).clamp(lowest, 255);
        let (mut noise, _) = noise_at(lines, compressed, factor);
        // Finer until the noise is allowed; coarser while it stays so.
        let mut tries = 0;
        while noise > allowed && factor > lowest && tries < 12 {
            factor -= 1;
            noise = noise_at(lines, compressed, factor).0;
            tries += 1;
        }
        if tries == 0 {
            while tries < 6 && factor < 255 {
                let (coarser, _) = noise_at(lines, compressed, factor + 1);
                if coarser > allowed {
                    break;
                }
                factor += 1;
                tries += 1;
            }
        }
        coded.correction[band] = (factor - estimate).clamp(-60, 60) as i8;
        coded.factors[band] = factor;
        // A provisional book: set when the band holds something.
        coded.books[band] = 1;
    }
    // Scale factors may differ by 60 from one coded band to the next at
    // most: a factor too far under its neighbour is raised (coarser
    // never passes the largest value).
    let mut own = [false; 8 * 16];
    for band in 0..bands {
        own[band] = coded.books[band] != BOOK_ZERO;
    }
    while too_far_under(&own[..bands], &mut coded.factors).is_some() {}
    if smooth {
        smooth_factors(analysed, bands, coded);
    }
    let mut costs = [[UNUSABLE; 12]; 8 * 16];
    for band in 0..bands {
        if own[band] {
            own[band] = quantise_band(analysed, band, coded);
        }
    }
    // A band whose values all came out zero has no factor of its own, so
    // the ones on either side of it may be further apart than a
    // difference can say.
    while let Some(band) = too_far_under(&own[..bands], &mut coded.factors) {
        own[band] = quantise_band(analysed, band, coded);
    }
    for band in 0..bands {
        let range = analysed.starts[band]..analysed.starts[band + 1];
        costs[band] = band_costs(&coded.values[range], thorough);
    }
    // Books and sections, group by group.
    let max_sfb = shape.max_sfb;
    let mut spectral = 0u32;
    for group in 0..shape.groups {
        let range = group * max_sfb..(group + 1) * max_sfb;
        spectral += choose_books(
            &costs[range.clone()],
            2,
            shape.short(),
            &mut coded.books[range],
        );
    }
    // Scale factors: a band coded with values all zero takes the last
    // factor (a difference of nothing), or the first one's.
    let first = (0..bands)
        .find(|band| own[*band] && coded.books[*band] != BOOK_ZERO)
        .map_or(UNIT, |band| coded.factors[band]);
    let mut last = first;
    let mut factor_bits = 0u32;
    for band in 0..bands {
        if coded.books[band] == BOOK_ZERO {
            continue;
        }
        if !own[band] {
            coded.factors[band] = last;
        }
        factor_bits += step_bits(coded.factors[band] - last);
        last = coded.factors[band];
        // The section choice counted 2 bits for each coded band.
        spectral = spectral.saturating_sub(2);
    }
    // Global gain, the three flags.
    let bits = 8 + spectral + factor_bits + 3;
    coded.bits = bits;
    bits
}

/// Quantises a band at its factor, and says whether anything is left.
fn quantise_band(analysed: &Analysed, band: usize, coded: &mut Coded) -> bool {
    let range = analysed.starts[band]..analysed.starts[band + 1];
    let (_, largest) = quantise(
        &analysed.lines[range.clone()],
        &analysed.compressed[range.clone()],
        coded.factors[band],
        &mut coded.values[range],
    );
    largest > 0
}

/// Raises the first factor found more than `MAX_STEP` under the one
/// before or after it, of the bands that hold something (`own`), and
/// gives its band.
fn too_far_under(own: &[bool], factors: &mut [i32]) -> Option<usize> {
    let mut previous: Option<usize> = None;
    for band in (0..own.len()).filter(|band| own[*band]) {
        if let Some(before) = previous {
            let step = factors[band] - factors[before];
            if step > MAX_STEP {
                factors[before] = factors[band] - MAX_STEP;
                return Some(before);
            }
            if step < -MAX_STEP {
                factors[band] = factors[before] - MAX_STEP;
                return Some(band);
            }
        }
        previous = Some(band);
    }
    None
}

/// Lowers some bands' scale factors (finer, so their noise stays
/// allowed) where that saves more in coding the differences between
/// factors than it costs in the lines: the cheapest path through each
/// coded band's factor and the few under it.
fn smooth_factors(analysed: &Analysed, bands: usize, coded: &mut Coded) {
    const CHOICES: usize = 10;
    let per_line = FINER_LINE_BITS;
    let mut path_cost = [[0.0f32; CHOICES]; 8 * 16];
    let mut came_from = [[0u8; CHOICES]; 8 * 16];
    let mut previous: Option<usize> = None;
    let mut first: Option<usize> = None;
    for band in 0..bands {
        if coded.books[band] == BOOK_ZERO {
            continue;
        }
        let top = coded.factors[band];
        let start = analysed.starts[band];
        let end = analysed.starts[band + 1];
        // The lines that quantise to something at the band's factor:
        // each step finer costs each about a fifth of a bit more.
        let inverse = math::exp2(-f64::from(top - UNIT) * 3.0 / 16.0) as f32;
        let floor = 0.5946 / inverse;
        let active = analysed.compressed[start..end]
            .iter()
            .filter(|value| **value >= floor)
            .count() as f32;
        let lowest = lowest_factor(analysed.peak[band]);
        for choice in 0..CHOICES {
            let factor = top - choice as i32;
            let own = if factor < lowest {
                UNUSABLE as f32
            } else {
                per_line * active * choice as f32
            };
            match previous {
                None => {
                    path_cost[band][choice] = own;
                }
                Some(before) => {
                    let mut best = f32::MAX;
                    let mut best_from = 0u8;
                    for from in 0..CHOICES {
                        let other = coded.factors[before] - from as i32;
                        let step = factor - other;
                        if step.abs() > MAX_STEP {
                            continue;
                        }
                        let total = path_cost[before][from] + step_bits(step) as f32;
                        if total < best {
                            best = total;
                            best_from = from as u8;
                        }
                    }
                    path_cost[band][choice] = best + own;
                    came_from[band][choice] = best_from;
                }
            }
        }
        if first.is_none() {
            first = Some(band);
        }
        previous = Some(band);
    }
    let Some(last) = previous else {
        return;
    };
    let mut choice = (0..CHOICES)
        .min_by(|one, other| path_cost[last][*one].total_cmp(&path_cost[last][*other]))
        .unwrap_or(0);
    let mut band = last;
    loop {
        let from = usize::from(came_from[band][choice]);
        coded.factors[band] -= choice as i32;
        if Some(band) == first {
            break;
        }
        // The coded band before.
        let mut before = band;
        while before > 0 {
            before -= 1;
            if coded.books[before] != BOOK_ZERO {
                break;
            }
        }
        band = before;
        choice = from;
    }
}

/// The bits of a frame other than its channels' streams: the elements'
/// headers, the shared `ics_info` and masks, the end.
fn frame_overhead(setup: &Setup, shapes: &[Shape], masks: &[Vec<bool>]) -> u32 {
    let mut bits = 3;
    for ((element, shape), mask) in setup.elements.iter().zip(shapes).zip(masks) {
        let info = if shape.short() { 15 } else { 11 };
        bits += 7;
        match element {
            Element::Single(_) | Element::Lfe(_) => bits += info,
            Element::Pair(..) => {
                bits += 1 + info + 2;
                let any = mask.iter().any(|used| *used);
                let all = mask.iter().all(|used| *used);
                if any && !all {
                    bits += mask.len() as u32;
                }
            }
        }
    }
    // Byte alignment.
    bits + 7
}

/// Writes `ics_info`.
fn write_info(writer: &mut BitWriter, shape: &Shape) {
    writer.write(0, 1);
    writer.write(shape.sequence.code(), 2);
    writer.write(shape.shape as u32, 1);
    if shape.short() {
        writer.write(shape.max_sfb as u32, 4);
        writer.write(shape.grouping(), 7);
    } else {
        writer.write(shape.max_sfb as u32, 6);
        writer.write(0, 1);
    }
}

/// Writes one channel's `individual_channel_stream`.
fn write_channel(
    writer: &mut BitWriter,
    shape: &Shape,
    coded: &Coded,
    starts: &[usize],
    with_info: bool,
) {
    let bands = shape.bands();
    let first = (0..bands)
        .find(|band| coded.books[*band] != BOOK_ZERO)
        .map_or(UNIT, |band| coded.factors[band]);
    writer.write(first.clamp(0, 255) as u32, 8);
    if with_info {
        write_info(writer, shape);
    }
    let max_sfb = shape.max_sfb;
    for group in 0..shape.groups {
        write_sections(
            writer,
            &coded.books[group * max_sfb..(group + 1) * max_sfb],
            shape.short(),
        );
    }
    let mut last = first;
    for band in 0..bands {
        if coded.books[band] == BOOK_ZERO {
            continue;
        }
        write_step(writer, coded.factors[band] - last);
        last = coded.factors[band];
    }
    // No pulses, no noise shaping, no gain control.
    writer.write(0, 3);
    for band in 0..bands {
        let book = coded.books[band];
        if book == BOOK_ZERO {
            continue;
        }
        let (Some(start), Some(end)) = (starts.get(band), starts.get(band + 1)) else {
            continue;
        };
        if let Some(values) = coded.values.get(*start..*end) {
            write_band(writer, book, values);
        }
    }
}

/// Writes a block's elements (not the end marker).
fn write_block(
    setup: &Setup,
    shapes: &[Shape],
    masks: &[Vec<bool>],
    coded: &[Coded],
    analysed: &[Analysed],
    writer: &mut BitWriter,
) {
    let mut tags = [0u32; 3];
    for ((element, shape), mask) in setup.elements.iter().zip(shapes).zip(masks) {
        match *element {
            Element::Single(channel) | Element::Lfe(channel) => {
                let (identifier, kind) = if matches!(element, Element::Lfe(_)) {
                    (3, 2)
                } else {
                    (0, 0)
                };
                writer.write(identifier, 3);
                writer.write(tags[kind], 4);
                tags[kind] += 1;
                write_channel(
                    writer,
                    shape,
                    &coded[channel],
                    &analysed[channel].starts,
                    true,
                );
            }
            Element::Pair(left, right) => {
                writer.write(1, 3);
                writer.write(tags[1], 4);
                tags[1] += 1;
                // A common window.
                writer.write(1, 1);
                write_info(writer, shape);
                let any = mask.iter().any(|used| *used);
                let all = mask.iter().all(|used| *used);
                if !any {
                    writer.write(0, 2);
                } else if all {
                    writer.write(2, 2);
                } else {
                    writer.write(1, 2);
                    for used in mask {
                        writer.write(u32::from(*used), 1);
                    }
                }
                write_channel(writer, shape, &coded[left], &analysed[left].starts, false);
                write_channel(writer, shape, &coded[right], &analysed[right].starts, false);
            }
        }
    }
}

/// Writes fill elements of about `bytes` bytes in all, headers
/// included.
fn write_fill(writer: &mut BitWriter, bytes: usize) {
    let mut left = bytes;
    while left >= 2 {
        // A count of 15 or more takes a byte more to say.
        let count = if left - 1 < 15 {
            left - 1
        } else {
            (left - 2).min(15 + 254)
        };
        writer.write(6, 3);
        if count >= 15 {
            writer.write(15, 4);
            writer.write((count - 15 + 1) as u32, 8);
        } else {
            writer.write(count as u32, 4);
        }
        // EXT_FILL, then the filler byte.
        for index in 0..count {
            writer.write(if index == 0 { 0 } else { 0xA5 }, 8);
        }
        let header = if count >= 15 { 2 } else { 1 };
        left = left.saturating_sub(count + header);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factors_either_side_of_an_empty_band_are_brought_within_a_step() {
        // The middle band holds nothing: 119 and 180 are 61 apart, and
        // 180 and 100 are 80.
        let own = [true, false, true, true];
        let mut factors = [119, 125, 180, 100];
        assert_eq!(too_far_under(&own, &mut factors), Some(0));
        assert_eq!(too_far_under(&own, &mut factors), Some(3));
        assert_eq!(too_far_under(&own, &mut factors), None);
        assert_eq!(factors, [120, 125, 180, 120]);
    }
}
