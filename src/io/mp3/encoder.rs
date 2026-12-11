//! Encoding: from samples to frames, in three steps.
//!
//! The front (`Front`) takes the samples in order, runs the analysis
//! filter, looks for attacks and decides each granule's block type one
//! granule late (a long block before a short one must be a start
//! block), and cuts the stream into frames' worth of work.
//!
//! Each frame's work (`analyse`) depends on nothing but its own samples:
//! the transform, the psychoacoustic model, the choice between left and
//! right or mid and side, and the quantisation of every granule so that
//! its noise is just masked. This is most of the encoder's time, and it
//! is what runs on several threads; the result is the same whichever
//! thread did it.
//!
//! The back (`Back`) takes the frames in order, because each one's main
//! data may begin in the space the ones before it left (the bit
//! reservoir): it chooses the frame's size or rations its bits, writes
//! the side information and the Huffman codes, and gives out every frame
//! whose bytes are final.

// The loops here run one position over several tables at once.
#![allow(clippy::needless_range_loop)]

use std::collections::VecDeque;

use super::bits::BitWriter;
use super::filter::{self, Analysis, BLOCK_NORMAL, BLOCK_SHORT, BLOCK_START, BLOCK_STOP};
use super::header::{BITRATES_MPEG1, BITRATES_MPEG2, Header, MODE_JOINT, MODE_MONO, Version};
use super::huffman;
use super::psycho::{Heard, Model, Ratios, Scratch};
use super::quantize::{self, Coded, MAX_PART_BITS, Target};
use super::tables::{LINBITS, Layout, MAX_BANDS, QUAD_A};
use crate::format::Effort;

/// What the encoder's and a decoder's filters delay the sound by, in
/// all: 528 samples here and 529 there. The first is what the
/// description frame states.
pub const ENCODER_DELAY: u64 = 528;
const DECODER_DELAY: u64 = 529;

/// The samples before the first that the front holds as silence: what
/// the first block's transforms reach back to.
const LEAD: usize = 576 + 737;

/// The noise the mid and the side may hold together, as a multiple of
/// what the quieter of left and right allows: each ear hears half of it.
const MID_SIDE_NOISE: f32 = 3.5;

/// How many times the energy before it a stretch of a granule must
/// hold to count as an attack.
const ATTACK: f32 = 10.0;

/// How a stream's bitrate is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rate {
    /// Variable: whatever each frame needs for its noise to be masked,
    /// at a level from 0 (best) to 10 (smallest), as LAME's `-V`.
    Variable(f32),
    /// Constant, in kilobits a second.
    Constant(u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    pub rate: Rate,
    pub effort: Effort,
}

/// The sample rates a stream may have.
pub const SAMPLE_RATES: [u32; 9] = [44100, 48000, 32000, 22050, 24000, 16000, 11025, 12000, 8000];

/// Everything about a stream that does not change from frame to frame.
pub struct Setup {
    pub version: Version,
    pub rate_index: u8,
    pub sample_rate: u32,
    pub channels: usize,
    pub effort: Effort,
    /// The bitrate index of every frame, when the rate is constant.
    pub constant: Option<u8>,
    /// The level the psychoacoustic model works at.
    pub level: f32,
    /// What is added to the signal-to-noise ratio every masker needs.
    offset: f32,
    /// The first line that is not coded.
    lowpass: usize,
    /// What the threshold in quiet is multiplied by: at the best levels
    /// the listener is taken to have turned the sound up.
    quiet: f32,
    model: Model,
}

/// Where the sound is cut off at each level, in hertz.
const LOWPASS: [f32; 11] = [
    19500.0, 19000.0, 18500.0, 18000.0, 17500.0, 16500.0, 15500.0, 14500.0, 12500.0, 10500.0,
    9000.0,
];

/// The level a constant bitrate's stream is analysed at, by kilobits a
/// second for each channel at 44.1 kHz.
const LEVEL_OF_RATE: [(f32, f32); 8] = [
    (160.0, -1.0),
    (128.0, 0.0),
    (96.0, 2.0),
    (80.0, 3.5),
    (64.0, 5.0),
    (48.0, 7.0),
    (32.0, 9.0),
    (16.0, 10.0),
];

/// What each level adds to the signal-to-noise ratio a masker needs, in
/// decibels, by the level negated: set so that the levels land near the
/// bitrates LAME's do.
const OFFSET_OF_LEVEL: [(f32, f32); 6] = [
    (0.0, 11.3),
    (-2.0, 5.6),
    (-5.0, 0.0),
    (-7.0, -4.0),
    (-9.0, -8.0),
    (-10.0, -10.0),
];

fn between(table: &[(f32, f32)], at: f32) -> f32 {
    let mut before = table[0];
    if at >= before.0 {
        return before.1;
    }
    for entry in &table[1..] {
        if at >= entry.0 {
            let share = (at - entry.0) / (before.0 - entry.0);
            return entry.1 + share * (before.1 - entry.1);
        }
        before = *entry;
    }
    before.1
}

impl Setup {
    /// The setup for a stream; an error names what MP3 cannot hold.
    pub fn new(sample_rate: u32, channels: usize, options: &Options) -> Result<Setup, String> {
        let Some(place) = SAMPLE_RATES.iter().position(|rate| *rate == sample_rate) else {
            return Err(format!(
                "MP3 holds audio at 8, 11.025, 12, 16, 22.05, 24, 32, 44.1 or 48 kHz, not {sample_rate} Hz, and audio is not resampled yet"
            ));
        };
        if channels == 0 || channels > 2 {
            return Err(format!(
                "MP3 holds one or two channels, not {channels}, and channels are not mixed down yet"
            ));
        }
        let version = [Version::Mpeg1, Version::Mpeg2, Version::Mpeg25][place / 3];
        let rate_index = (place % 3) as u8;
        let rates = if version == Version::Mpeg1 {
            &BITRATES_MPEG1
        } else {
            &BITRATES_MPEG2
        };
        let mut constant = None;
        let level = match options.rate {
            Rate::Variable(level) => level.clamp(0.0, 10.0),
            Rate::Constant(kilobits) => {
                let Some(index) = rates
                    .iter()
                    .position(|rate| *rate == kilobits && kilobits > 0)
                else {
                    let list: Vec<String> =
                        rates[1..].iter().map(|rate| rate.to_string()).collect();
                    return Err(format!(
                        "MP3 at {sample_rate} Hz has the bitrates {} kbps, not {kilobits}",
                        list.join(", ")
                    ));
                };
                constant = Some(index as u8);
                // The bits each channel has, as they would be at 44.1 kHz.
                let scaled = kilobits as f32 / channels as f32 * 44100.0 / sample_rate as f32;
                between(&LEVEL_OF_RATE, scaled)
            }
        };
        // A constant rate is analysed three levels above its own and
        // rationed down: the bits then follow the noise more closely.
        let analysed = if constant.is_some() {
            level - 3.0
        } else {
            level
        };
        let offset = between(&OFFSET_OF_LEVEL, -analysed);
        let cut_level = level.clamp(0.0, 10.0);
        let whole = (cut_level as usize).min(9);
        let part = cut_level - whole as f32;
        let cutoff = LOWPASS[whole] + part * (LOWPASS[whole + 1] - LOWPASS[whole]);
        let nyquist = sample_rate as f32 / 2.0;
        let lowpass = ((cutoff / nyquist * 576.0) as usize).clamp(36, 576);
        let table = place;
        Ok(Setup {
            version,
            rate_index,
            sample_rate,
            channels,
            effort: options.effort,
            constant,
            level,
            offset,
            lowpass,
            quiet: 10f32.powf((-14.0 + 2.8 * analysed).min(6.0) / 10.0),
            model: Model::new(sample_rate, table),
        })
    }

    pub fn mpeg1(&self) -> bool {
        self.version == Version::Mpeg1
    }

    /// The granules in a frame.
    pub fn granules(&self) -> usize {
        if self.mpeg1() { 2 } else { 1 }
    }

    /// Samples a channel in a frame.
    pub fn frame_samples(&self) -> usize {
        576 * self.granules()
    }

    fn table(&self) -> usize {
        self.header(1, false, false).band_table()
    }

    /// The cutoff in hertz.
    pub fn lowpass_hertz(&self) -> u32 {
        (self.lowpass as u64 * u64::from(self.sample_rate) / 1152) as u32
    }

    pub fn header(&self, bitrate_index: u8, padding: bool, mid_side: bool) -> Header {
        let mode = if self.channels == 1 {
            MODE_MONO
        } else {
            MODE_JOINT
        };
        Header {
            version: self.version,
            layer: 3,
            checked: false,
            bitrate_index,
            rate_index: self.rate_index,
            padding,
            mode,
            mode_extension: if mid_side { 2 } else { 0 },
            copyright: false,
            original: true,
            emphasis: 0,
        }
    }
}

/// One granule's subband samples: 18 steps of 32.
type Subbands = [[f32; 32]; 18];

/// The work of one frame as the front hands it over.
pub struct FrameInput {
    /// For each channel, the samples the frame's transforms reach:
    /// from 1313 before its first granule.
    samples: [Vec<f32>; 2],
    /// For each channel, the subband samples of the granule before the
    /// frame and of each of its own.
    subbands: [Vec<Subbands>; 2],
    block_types: [usize; 2],
}

/// The sequential first step.
pub struct Front {
    channels: usize,
    granules: usize,
    filters: [Analysis; 2],
    /// Samples not yet let go, the first `LEAD` before the first block
    /// held.
    samples: [Vec<f32>; 2],
    /// The samples of `samples` that have been through the filter.
    filtered: usize,
    /// Subband samples from the granule before the next frame's first.
    subbands: [VecDeque<Subbands>; 2],
    /// Whether each granule held has an attack, as `subbands` (the
    /// first is the granule before the frame's).
    attacks: VecDeque<bool>,
    /// The type of the block before the next to be decided.
    last_type: usize,
    /// The types decided for the next frame's blocks.
    decided: Vec<usize>,
}

impl Front {
    pub fn new(setup: &Setup) -> Front {
        let silent = || {
            let mut held = VecDeque::new();
            held.push_back([[0f32; 32]; 18]);
            held
        };
        let mut attacks = VecDeque::new();
        attacks.push_back(false);
        Front {
            channels: setup.channels,
            granules: setup.granules(),
            filters: [Analysis::default(), Analysis::default()],
            samples: [vec![0.0; LEAD], vec![0.0; LEAD]],
            filtered: LEAD,
            subbands: [silent(), silent()],
            attacks,
            last_type: BLOCK_NORMAL,
            decided: Vec::new(),
        }
    }

    /// Takes samples of one channel; every channel must be given the
    /// same number before `frames` is called.
    pub fn push(&mut self, channel: usize, samples: impl Iterator<Item = f32>) {
        self.samples[channel].extend(samples);
    }

    /// Whether a granule's worth of energy jumps within the granule
    /// just filtered: an attack a long block would smear backwards.
    fn attack(before: &Subbands, now: &Subbands) -> bool {
        let mut groups = [0f32; 6];
        for (group, energy) in groups.iter_mut().enumerate() {
            let steps = if group < 3 {
                &before[group * 6..group * 6 + 6]
            } else {
                &now[(group - 3) * 6..(group - 3) * 6 + 6]
            };
            for step in steps {
                for sample in &step[2..] {
                    *energy += sample * sample;
                }
            }
        }
        let mut heard = groups[0].max(groups[1]).max(groups[2]);
        for group in 3..6 {
            if groups[group] > 1e-6 && groups[group] > ATTACK * heard.max(1e-9) {
                return true;
            }
            heard = heard.max(groups[group]);
        }
        false
    }

    /// Filters every whole granule held and gives the frames that are
    /// ready.
    pub fn frames(&mut self, tables: &filter::Tables, ready: &mut Vec<FrameInput>) {
        while self.samples[0].len() - self.filtered >= 576 {
            let mut attack = false;
            for channel in 0..self.channels {
                let mut granule = [[0f32; 32]; 18];
                let from = self.filtered;
                let filter = &mut self.filters[channel];
                for (step, bands) in granule.iter_mut().enumerate() {
                    let start = from + step * 32;
                    let mut window = [0f32; 32];
                    window.copy_from_slice(&self.samples[channel][start..start + 32]);
                    filter.step(tables, &window, bands);
                }
                let held = &self.subbands[channel];
                if let Some(before) = held.back() {
                    attack |= Front::attack(before, &granule);
                }
                self.subbands[channel].push_back(granule);
            }
            self.filtered += 576;
            self.attacks.push_back(attack);
            // With this granule's attack known, the block before it
            // takes its type.
            let known = self.attacks.len();
            if known >= 3 {
                let here = self.attacks[known - 2];
                let block_type = match (self.last_type, here, attack) {
                    (BLOCK_START, _, _) | (_, true, _) => BLOCK_SHORT,
                    (BLOCK_SHORT, false, true) => BLOCK_SHORT,
                    (BLOCK_SHORT, false, false) => BLOCK_STOP,
                    (_, false, true) => BLOCK_START,
                    (_, false, false) => BLOCK_NORMAL,
                };
                self.last_type = block_type;
                self.decided.push(block_type);
            }
            if self.decided.len() == self.granules {
                ready.push(self.cut());
            }
        }
    }

    /// Cuts the next frame's work loose.
    fn cut(&mut self) -> FrameInput {
        let granules = self.granules;
        let reach = LEAD + 287 + 576 * (granules - 1);
        let mut input = FrameInput {
            samples: [Vec::new(), Vec::new()],
            subbands: [Vec::new(), Vec::new()],
            block_types: [BLOCK_NORMAL; 2],
        };
        for channel in 0..self.channels {
            input.samples[channel].extend_from_slice(&self.samples[channel][..reach]);
            self.samples[channel].drain(..576 * granules);
            let held = &mut self.subbands[channel];
            input.subbands[channel].extend(held.iter().take(granules + 1).copied());
            held.drain(..granules);
        }
        self.filtered -= 576 * granules;
        self.attacks.drain(..granules);
        for (target, block_type) in input.block_types.iter_mut().zip(self.decided.drain(..)) {
            *target = block_type;
        }
        input
    }
}

/// One channel of one granule, analysed and quantised.
pub struct ChannelWork {
    lines: [f32; 576],
    sizes: [f32; 576],
    allowed: [f32; MAX_BANDS],
    pub coded: Coded,
}

pub struct GranuleWork {
    layout: Layout,
    pub channels: Vec<ChannelWork>,
}

/// One frame, analysed and quantised so that its noise is masked.
pub struct FrameWork {
    pub mid_side: bool,
    pub granules: Vec<GranuleWork>,
}

/// The lapped transform of one granule: its lines in the order the
/// bitstream holds them, cut off at the lowpass.
fn transform(
    tables: &filter::Tables,
    before: &Subbands,
    now: &Subbands,
    block_type: usize,
    layout: &Layout,
    lowpass: usize,
    lines: &mut [f32; 576],
) {
    let mut spectrum = [0f32; 576];
    let short = block_type == BLOCK_SHORT;
    let subbands = lowpass.div_ceil(18).min(32);
    for subband in 0..subbands {
        let mut samples = [0f32; 36];
        for step in 0..18 {
            // Every other sample of every other subband is negated.
            let sign = if subband % 2 == 1 && step % 2 == 1 {
                -1.0
            } else {
                1.0
            };
            samples[step] = before[step][subband] * sign;
            samples[step + 18] = now[step][subband] * sign;
        }
        let target = &mut spectrum[subband * 18..subband * 18 + 18];
        if short {
            tables.forward_short(&samples, target);
        } else {
            tables.forward_long(&samples, block_type, target);
        }
    }
    if short {
        // Each window's lines above the cutoff, then band by band,
        // window by window.
        let cut = (lowpass / 3) * 3;
        spectrum[cut.min(576)..].fill(0.0);
        let mut offset = 0;
        for band in (0..layout.bands).step_by(3) {
            let width = usize::from(layout.widths[band]);
            let start = offset / 3;
            for window in 0..3 {
                for index in 0..width {
                    lines[offset + window * width + index] = spectrum[3 * (start + index) + window];
                }
            }
            offset += 3 * width;
        }
        return;
    }
    for subband in 1..subbands {
        let edge = subband * 18;
        for at in 0..8 {
            let lower = spectrum[edge - 1 - at];
            let upper = spectrum[edge + at];
            spectrum[edge - 1 - at] = lower * tables.alias_cs[at] + upper * tables.alias_ca[at];
            spectrum[edge + at] = upper * tables.alias_cs[at] - lower * tables.alias_ca[at];
        }
    }
    spectrum[lowpass.min(576)..].fill(0.0);
    *lines = spectrum;
}

/// The noise each band of a layout may hold: its energy times the
/// model's ratio, and never less than the threshold in quiet. Also the
/// bits the granule would take at that noise, roughly.
fn allowed_noise(
    setup: &Setup,
    lines: &[f32; 576],
    layout: &Layout,
    ratios: &Ratios,
    allowed: &mut [f32; MAX_BANDS],
) {
    let short = layout.long_bands == 0;
    let mut offset = 0;
    for band in 0..layout.bands {
        let width = usize::from(layout.widths[band]);
        let energy: f32 = lines[offset..offset + width]
            .iter()
            .map(|line| line * line)
            .sum();
        offset += width;
        let (ratio, quiet) = if short {
            (
                ratios.short[band % 3][band / 3],
                setup.model.quiet_short()[band / 3],
            )
        } else {
            (ratios.long[band], setup.model.quiet_long()[band])
        };
        allowed[band] = (energy * ratio).max(quiet * setup.quiet);
    }
}

/// The bits a granule needs for its noise to be at what is allowed, as
/// the model reckons them: half a bit a line for every doubling of the
/// signal over the noise.
fn entropy(lines: &[f32; 576], layout: &Layout, allowed: &[f32; MAX_BANDS]) -> f32 {
    let mut offset = 0;
    let mut bits = 0f32;
    for band in 0..layout.bands {
        let width = usize::from(layout.widths[band]);
        let energy: f32 = lines[offset..offset + width]
            .iter()
            .map(|line| line * line)
            .sum();
        offset += width;
        if energy > allowed[band] {
            bits += width as f32 * (energy / allowed[band]).log2();
        }
    }
    bits
}

fn sizes_of(lines: &[f32; 576], sizes: &mut [f32; 576]) {
    for (size, line) in sizes.iter_mut().zip(lines) {
        let whole = line.abs();
        *size = (whole * whole.sqrt()).sqrt();
    }
}

/// Analyses and quantises one frame. Depends on nothing but `input`.
pub fn analyse(setup: &Setup, input: &FrameInput) -> FrameWork {
    let tables = filter::tables();
    let channels = setup.channels;
    let table = setup.table();
    let mut scratch = Scratch::default();
    let mut heard = [Heard::default(), Heard::default()];
    let mut joint = [Heard::default(), Heard::default()];
    let mut work = FrameWork {
        mid_side: false,
        granules: Vec::with_capacity(setup.granules()),
    };
    // Both ways of coding two channels, and what each would cost.
    let mut both: Vec<[Vec<ChannelWork>; 2]> = Vec::new();
    let mut cost = [0f32; 2];
    for granule in 0..setup.granules() {
        let block_type = input.block_types[granule];
        let short = block_type == BLOCK_SHORT;
        let layout = Layout::new(table, short, false);
        let empty = || ChannelWork {
            lines: [0.0; 576],
            sizes: [0.0; 576],
            allowed: [0.0; MAX_BANDS],
            coded: Coded::default(),
        };
        let mut plain: Vec<ChannelWork> = (0..channels).map(|_| empty()).collect();
        for channel in 0..channels {
            let samples = &input.samples[channel][576 * granule..];
            setup
                .model
                .hear(samples, short, [768, 960, 1152], &mut heard[channel]);
            let subbands = &input.subbands[channel];
            let lines = &mut plain[channel].lines;
            transform(
                tables,
                &subbands[granule],
                &subbands[granule + 1],
                block_type,
                &layout,
                setup.lowpass,
                lines,
            );
            let ratios = setup
                .model
                .ratios(&heard[channel], short, setup.offset, &mut scratch);
            let work = &mut plain[channel];
            allowed_noise(setup, &work.lines, &layout, &ratios, &mut work.allowed);
            cost[0] += entropy(&work.lines, &layout, &work.allowed);
        }
        let mut mixed: Vec<ChannelWork> = Vec::new();
        if channels == 2 {
            let [left, right] = &heard;
            let [mid, side] = &mut joint;
            Model::mid_side(left, right, mid, side);
            mixed = vec![empty(), empty()];
            let scale = std::f32::consts::FRAC_1_SQRT_2;
            for at in 0..576 {
                let (one, other) = (plain[0].lines[at], plain[1].lines[at]);
                mixed[0].lines[at] = (one + other) * scale;
                mixed[1].lines[at] = (one - other) * scale;
            }
            for channel in 0..2 {
                let ratios = setup
                    .model
                    .ratios(&joint[channel], short, setup.offset, &mut scratch);
                let work = &mut mixed[channel];
                allowed_noise(setup, &work.lines, &layout, &ratios, &mut work.allowed);
            }
            // Noise in the mid or the side reaches both ears: neither
            // may hold more than the quieter of left and right allows.
            for band in 0..layout.bands {
                let limit = MID_SIDE_NOISE * plain[0].allowed[band].min(plain[1].allowed[band]);
                let together = mixed[0].allowed[band] + mixed[1].allowed[band];
                if together > limit {
                    for work in &mut mixed {
                        work.allowed[band] *= limit / together;
                    }
                }
            }
            for work in &mixed {
                cost[1] += entropy(&work.lines, &layout, &work.allowed);
            }
        }
        both.push([plain, mixed]);
        work.granules.push(GranuleWork {
            layout,
            channels: Vec::new(),
        });
    }
    work.mid_side = channels == 2 && cost[1] < cost[0];
    for (granule, [plain, mixed]) in both.into_iter().enumerate() {
        let mut chosen = if work.mid_side { mixed } else { plain };
        let layout = work.granules[granule].layout;
        for channel in &mut chosen {
            let lines = channel.lines;
            sizes_of(&lines, &mut channel.sizes);
            let target = Target {
                lines: &channel.lines,
                sizes: &channel.sizes,
                layout: &layout,
                block_type: input.block_types[granule],
                allowed: &channel.allowed,
                mpeg1: setup.mpeg1(),
                table,
            };
            channel.coded = quantize::quantise_to_noise(&target, setup.effort);
        }
        work.granules[granule].channels = chosen;
    }
    work
}

/// The check LAME's description carries: CRC-16 with the polynomial
/// 0xA001 (reflected), begun at zero.
fn crc_update(crc: u16, bytes: &[u8]) -> u16 {
    let mut crc = crc;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// The sequential last step: frames into bytes.
pub struct Back {
    /// Frames whose main-data space is not yet full, header first.
    pending: Vec<u8>,
    /// Where each pending frame starts and its main-data space starts
    /// and ends.
    frames: VecDeque<(usize, usize, usize)>,
    /// Where in `pending` the next byte of main data goes.
    cursor: usize,
    /// Bytes of main-data space still free before the next frame.
    reservoir: usize,
    /// What is left over of the constant rate's fractional frame size.
    remainder: u32,
    /// The bits frames have needed of late, for rationing.
    usual: f32,
    pub frames_written: u64,
    pub bytes_written: u64,
    /// The byte each `seek_stride`th frame starts at.
    seek: Vec<u64>,
    seek_stride: u64,
    crc: u16,
}

impl Default for Back {
    fn default() -> Back {
        Back {
            pending: Vec::new(),
            frames: VecDeque::new(),
            cursor: 0,
            reservoir: 0,
            remainder: 0,
            usual: 0.0,
            frames_written: 0,
            bytes_written: 0,
            seek: Vec::new(),
            seek_stride: 1,
            crc: 0,
        }
    }
}

impl Back {
    /// The most bytes the reservoir may hold before a frame of
    /// `frame_bytes`.
    fn reservoir_limit(setup: &Setup, frame_bytes: usize) -> usize {
        let (pointer, buffer) = if setup.mpeg1() {
            (511, 1440)
        } else {
            (255, 720)
        };
        pointer.min(buffer - frame_bytes.min(buffer))
    }

    /// Rations `work`'s granules to `most` bits in all, each in
    /// proportion to what it took.
    fn ration(setup: &Setup, work: &mut FrameWork, most: usize, needed: usize) {
        let table = setup.table();
        for granule in &mut work.granules {
            let layout = granule.layout;
            for channel in &mut granule.channels {
                let share = channel.coded.bits() * most / needed.max(1);
                let finest = if most < needed {
                    channel.coded.global_gain
                } else {
                    // Bits to spare: as fine as they allow, within reason.
                    (channel.coded.global_gain - 24).max(0)
                };
                let target = Target {
                    lines: &channel.lines,
                    sizes: &channel.sizes,
                    layout: &layout,
                    block_type: channel.coded.block_type,
                    allowed: &channel.allowed,
                    mpeg1: setup.mpeg1(),
                    table,
                };
                quantize::fit(
                    &target,
                    &mut channel.coded,
                    share.min(MAX_PART_BITS),
                    finest,
                );
                if setup.effort != Effort::Fast {
                    quantize::divide(&target, &mut channel.coded);
                }
            }
        }
    }

    fn needed(work: &FrameWork) -> usize {
        let granules = work.granules.iter();
        granules
            .flat_map(|granule| granule.channels.iter())
            .map(|channel| channel.coded.bits())
            .sum()
    }

    /// Takes the next frame and adds every frame that is now final to
    /// `out`.
    pub fn frame(&mut self, setup: &Setup, work: &mut FrameWork, out: &mut Vec<u8>) {
        let rates = if setup.mpeg1() {
            &BITRATES_MPEG1
        } else {
            &BITRATES_MPEG2
        };
        let side_bytes = setup.header(1, false, false).main_offset();
        let mut needed = Back::needed(work);
        let (bitrate_index, padding) = match setup.constant {
            Some(index) => {
                let slot: u32 = if setup.mpeg1() { 144_000 } else { 72_000 };
                self.remainder += (slot * rates[usize::from(index)]) % setup.sample_rate;
                let padding = self.remainder >= setup.sample_rate;
                if padding {
                    self.remainder -= setup.sample_rate;
                }
                let header = setup.header(index, padding, false);
                let frame_bytes = header.frame_bytes().unwrap_or(side_bytes);
                let space = frame_bytes - side_bytes;
                let limit = Back::reservoir_limit(setup, frame_bytes);
                let mean = (space * 8) as f32;
                if self.usual == 0.0 {
                    self.usual = mean;
                }
                // A frame that needs more than frames usually do gets
                // more, from the reservoir; what the reservoir cannot
                // keep is spent on the frame at hand.
                let wanted = mean * (needed as f32 / self.usual).clamp(0.5, 3.0);
                self.usual += 0.05 * (needed as f32 - self.usual);
                let most = (space + self.reservoir * 9 / 10) * 8;
                let least = (space + self.reservoir).saturating_sub(limit) * 8;
                let aim = (wanted as usize).clamp(least.min(most), most);
                if needed > aim || (needed as f32) < aim as f32 * 0.97 {
                    Back::ration(setup, work, aim, needed);
                    needed = Back::needed(work);
                }
                (index, padding)
            }
            None => {
                // The smallest frame that holds what is needed.
                let fits = |index: &usize| {
                    let header = setup.header(*index as u8, false, false);
                    let frame_bytes = header.frame_bytes().unwrap_or(0);
                    (frame_bytes.saturating_sub(side_bytes) + self.reservoir) * 8 >= needed
                };
                let lowest = 1;
                let index = match (lowest..15).find(fits) {
                    Some(index) => index,
                    None => {
                        let header = setup.header(14, false, false);
                        let space = header.frame_bytes().unwrap_or(side_bytes) - side_bytes;
                        let most = (space + self.reservoir) * 8;
                        Back::ration(setup, work, most, needed);
                        needed = Back::needed(work);
                        14
                    }
                };
                (index as u8, false)
            }
        };
        let header = setup.header(bitrate_index, padding, work.mid_side);
        let frame_bytes = header.frame_bytes().unwrap_or(side_bytes);
        let space = frame_bytes - side_bytes;
        let limit = Back::reservoir_limit(setup, frame_bytes);
        // The main data, to a whole byte, and filled out with what the
        // reservoir cannot keep.
        let mut writer = BitWriter::new();
        for granule in &work.granules {
            for channel in &granule.channels {
                write_main(&granule.layout, &channel.coded, &mut writer);
            }
        }
        debug_assert_eq!(writer.position(), needed);
        let mut main = writer.finish();
        let have = self.reservoir + space;
        debug_assert!(main.len() <= have);
        main.truncate(have);
        let left = have - main.len();
        if left > limit {
            main.resize(main.len() + left - limit, 0);
        }
        // The frame: header and side information, then its space.
        let start = self.pending.len();
        self.pending.extend_from_slice(&header.to_bytes());
        let side = write_side(setup, work, self.reservoir);
        self.pending.extend_from_slice(&side);
        let space_start = self.pending.len();
        self.pending.resize(space_start + space, 0);
        self.frames
            .push_back((start, space_start, space_start + space));
        if self.reservoir == 0 {
            self.cursor = space_start;
        }
        // The main data goes where the last frame's ended, through
        // every space from there on.
        let mut rest = &main[..];
        for (_, from, to) in &self.frames {
            if self.cursor >= *to || rest.is_empty() {
                continue;
            }
            let at = self.cursor.max(*from);
            let count = (*to - at).min(rest.len());
            self.pending[at..at + count].copy_from_slice(&rest[..count]);
            rest = &rest[count..];
            self.cursor = at + count;
        }
        self.reservoir = have - main.len();
        // Frames before the one the cursor is in are final.
        self.release(false, out);
    }

    /// Gives out every frame that is final; all of them at the end.
    fn release(&mut self, all: bool, out: &mut Vec<u8>) {
        let mut done = 0;
        while let Some((start, _, end)) = self.frames.front().copied() {
            if !all && self.cursor < end {
                break;
            }
            if self.frames_written % self.seek_stride == 0 {
                self.seek.push(self.bytes_written);
                if self.seek.len() > 1024 {
                    // Keep every other entry: the table stays small
                    // however long the stream is.
                    let mut index = 0;
                    self.seek.retain(|_| {
                        index += 1;
                        index % 2 == 1
                    });
                    self.seek_stride *= 2;
                }
            }
            self.frames_written += 1;
            self.bytes_written += (end - start) as u64;
            self.frames.pop_front();
            done = end;
        }
        if done == 0 {
            return;
        }
        self.crc = crc_update(self.crc, &self.pending[..done]);
        out.extend_from_slice(&self.pending[..done]);
        self.pending.drain(..done);
        self.cursor = self.cursor.saturating_sub(done);
        for frame in &mut self.frames {
            *frame = (frame.0 - done, frame.1 - done, frame.2 - done);
        }
    }

    /// The stream is over: gives out what is pending.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        self.release(true, out);
    }

    /// The description frame: a silent frame holding `Xing` (or `Info`
    /// at a constant rate) with the frame and byte counts and a seek
    /// table, and LAME's extension with the delay and the padding.
    /// `samples` is the stream's length when it is over; before that
    /// the frame is written with the counts absent.
    pub fn description(&self, setup: &Setup, samples: Option<u64>) -> Vec<u8> {
        // A frame large enough for the 156 bytes after the side
        // information, at a rate every sample rate of its standard has.
        let wanted = if setup.mpeg1() { 9 } else { 8 };
        let index = setup.constant.map_or(wanted, |index| index.max(wanted));
        let header = setup.header(index, false, false);
        let frame_bytes = header.frame_bytes().unwrap_or(0);
        let mut frame = vec![0u8; frame_bytes];
        frame[..4].copy_from_slice(&header.to_bytes());
        let mut at = header.main_offset();
        let marker: &[u8; 4] = if setup.constant.is_some() {
            b"Info"
        } else {
            b"Xing"
        };
        frame[at..at + 4].copy_from_slice(marker);
        at += 4;
        let total_bytes = self.bytes_written + frame_bytes as u64;
        let mut padding = 0u64;
        if let Some(samples) = samples {
            frame[at..at + 4].copy_from_slice(&0x0Fu32.to_be_bytes());
            let frames = self.frames_written.min(u64::from(u32::MAX)) as u32;
            frame[at + 4..at + 8].copy_from_slice(&frames.to_be_bytes());
            let bytes = total_bytes.min(u64::from(u32::MAX)) as u32;
            frame[at + 8..at + 12].copy_from_slice(&bytes.to_be_bytes());
            for (percent, entry) in frame[at + 12..at + 112].iter_mut().enumerate() {
                let place = percent as u64 * self.frames_written / 100 / self.seek_stride;
                let offset = self.seek.get(place as usize).copied().unwrap_or(0);
                let offset = offset + frame_bytes as u64;
                *entry = (offset * 256 / total_bytes.max(1)).min(255) as u8;
            }
            let quality = (100.0 - setup.level * 10.0).clamp(0.0, 100.0) as u32;
            frame[at + 112..at + 116].copy_from_slice(&quality.to_be_bytes());
            at += 116;
            let coded = self.frames_written * setup.frame_samples() as u64;
            padding = coded.saturating_sub(samples + ENCODER_DELAY).min(4095);
        } else {
            at += 4;
        }
        // LAME's extension. The name starts with the four letters
        // decoders look for before they believe the delays.
        let extension = &mut frame[at..at + 36];
        extension[..9].copy_from_slice(b"LAMESubl1");
        extension[9] = if setup.constant.is_some() { 1 } else { 4 };
        extension[10] = (setup.lowpass_hertz() / 100).min(255) as u8;
        let rates = if setup.mpeg1() {
            &BITRATES_MPEG1
        } else {
            &BITRATES_MPEG2
        };
        extension[20] = setup
            .constant
            .map_or(rates[1], |index| rates[usize::from(index)]) as u8;
        extension[21] = (ENCODER_DELAY >> 4) as u8;
        extension[22] = ((ENCODER_DELAY & 15) << 4) as u8 | (padding >> 8) as u8;
        extension[23] = padding as u8;
        // Stereo mode (joint) and the source's sample rate.
        let mode = if setup.channels == 1 { 0 } else { 3 };
        let source = match setup.sample_rate {
            0..=32000 => 0,
            44100 => 1,
            48000 => 2,
            _ => 3,
        };
        extension[24] = (source << 6) | (mode << 2);
        extension[28..32]
            .copy_from_slice(&(total_bytes.min(u64::from(u32::MAX)) as u32).to_be_bytes());
        extension[32..34].copy_from_slice(&self.crc.to_be_bytes());
        let check = crc_update(0, &frame[..at + 34]);
        frame[at + 34..at + 36].copy_from_slice(&check.to_be_bytes());
        frame
    }
}

/// The frames a stream of `samples` samples needs for a decoder to give
/// all of them back.
pub fn frames_for(setup: &Setup, samples: u64) -> u64 {
    let reach = samples + ENCODER_DELAY + DECODER_DELAY;
    reach.div_ceil(setup.frame_samples() as u64).max(1)
}

/// A frame's side information.
fn write_side(setup: &Setup, work: &FrameWork, main_data_begin: usize) -> Vec<u8> {
    let mut writer = BitWriter::new();
    let channels = setup.channels;
    if setup.mpeg1() {
        writer.write(main_data_begin as u32, 9);
        writer.write(0, if channels == 1 { 5 } else { 3 });
        writer.write(0, 4 * channels as u32);
    } else {
        writer.write(main_data_begin as u32, 8);
        writer.write(0, channels as u32);
    }
    for granule in &work.granules {
        for channel in &granule.channels {
            let coded = &channel.coded;
            writer.write(coded.bits() as u32, 12);
            writer.write(coded.big_values() as u32, 9);
            writer.write(coded.global_gain as u32, 8);
            writer.write(coded.scalefac_compress, if setup.mpeg1() { 4 } else { 9 });
            if coded.block_type != BLOCK_NORMAL {
                writer.write(1, 1);
                writer.write(coded.block_type as u32, 2);
                writer.write(0, 1);
                writer.write(coded.table_select[0] as u32, 5);
                writer.write(coded.table_select[1] as u32, 5);
                for gain in coded.subblock_gain {
                    writer.write(gain as u32, 3);
                }
            } else {
                writer.write(0, 1);
                for table in coded.table_select {
                    writer.write(table as u32, 5);
                }
                writer.write(coded.region_counts[0] as u32, 4);
                writer.write(coded.region_counts[1] as u32, 3);
            }
            if setup.mpeg1() {
                writer.write(u32::from(coded.preflag), 1);
            }
            writer.write(u32::from(coded.scalefac_scale), 1);
            writer.write(u32::from(coded.count1_table), 1);
        }
    }
    writer.finish()
}

/// One channel of one granule's main data: scalefactors, then the
/// lines in Huffman codes.
fn write_main(layout: &Layout, coded: &Coded, writer: &mut BitWriter) {
    let mut band = 0;
    for (count, bits) in coded.factor_counts.iter().zip(coded.factor_bits) {
        for _ in 0..*count {
            if bits > 0 {
                writer.write(u32::from(coded.scalefactors[band]), u32::from(bits));
            }
            band += 1;
        }
    }
    debug_assert!(band <= layout.bands);
    let mut from = 0;
    for (region, to) in coded.region_ends.iter().enumerate() {
        let table = coded.table_select[region];
        let Some(code) = huffman::code(table) else {
            from = *to;
            continue;
        };
        let escape = u32::from(LINBITS[table]);
        for pair in coded.values[from..*to].chunks_exact(2) {
            let first = u32::from(pair[0].unsigned_abs());
            let second = u32::from(pair[1].unsigned_abs());
            let limit = code.side as u32 - 1;
            let index = first.min(limit) as usize * code.side + second.min(limit) as usize;
            let word = code.words[index];
            writer.write(word >> 8, word & 0xFF);
            for (size, value) in [(first, pair[0]), (second, pair[1])] {
                if escape > 0 && size >= 15 {
                    writer.write(size - 15, escape);
                }
                if size != 0 {
                    writer.write(u32::from(value < 0), 1);
                }
            }
        }
        from = *to;
    }
    let end = from + 4 * coded.quads;
    for four in coded.values[from..end].chunks_exact(4) {
        let mut index = 0usize;
        for value in four {
            index = index * 2 + usize::from(*value != 0);
        }
        if coded.count1_table {
            writer.write(15 - index as u32, 4);
        } else {
            let (bits, length) = QUAD_A[index];
            writer.write(u32::from(bits), u32::from(length));
        }
        for value in four {
            if *value != 0 {
                writer.write(u32::from(*value < 0), 1);
            }
        }
    }
}
