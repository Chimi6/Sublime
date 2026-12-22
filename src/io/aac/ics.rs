//! One channel's part of a frame (the individual channel stream, ISO/IEC
//! 14496-3, 4.4.2.7): its windows, sections, scale factors, pulses,
//! noise shaping filters and quantised spectrum, read and scaled into
//! spectral lines.

use std::sync::OnceLock;

use super::huffman::{Books, Table};
use super::tables;
use crate::audio::AudioError;
use crate::io::mp3::bits::BitReader;

/// The lines of a frame.
pub const LINES: usize = 1024;
/// The lines of one of a frame's eight short windows.
pub const SHORT_LINES: usize = 128;

/// Codebook numbers that are not codebooks: a band of zeros, of noise,
/// or of the other channel's lines scaled (out of phase, in phase).
pub const BOOK_ZERO: u8 = 0;
pub const BOOK_NOISE: u8 = 13;
pub const BOOK_INTENSITY_OUT: u8 = 14;
pub const BOOK_INTENSITY_IN: u8 = 15;

/// The most bands times groups a frame has: eight groups of fifteen.
pub const MAX_BANDS: usize = 120;

/// The magnitudes a quantised line can have: an escape sequence's 8191
/// and four pulses of 15 on top.
const POWERS: usize = 8192 + 64;

/// The longest noise shaping filter of the LC profile.
pub const MAX_TNS_ORDER: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sequence {
    OnlyLong,
    LongStart,
    EightShort,
    LongStop,
}

/// The window half a block ends with (and the next begins with).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Sine,
    Kaiser,
}

/// How a frame's lines are divided: `ics_info`.
#[derive(Debug, Clone, Copy)]
pub struct Info {
    pub sequence: Sequence,
    pub shape: Shape,
    /// The bands that carry anything.
    pub max_sfb: usize,
    /// Windows (1 or 8) and how they are grouped: a group's windows
    /// share scale factors.
    pub windows: usize,
    pub groups: usize,
    pub group_len: [u8; 8],
    /// The band edges of one window, and the highest band noise
    /// shaping reaches.
    pub offsets: &'static [u16],
    pub tns_max_bands: usize,
}

impl Info {
    pub fn silent(frequency_index: usize) -> Info {
        Info {
            sequence: Sequence::OnlyLong,
            shape: Shape::Sine,
            max_sfb: 0,
            windows: 1,
            groups: 1,
            group_len: [1, 0, 0, 0, 0, 0, 0, 0],
            offsets: tables::SWB_OFFSET_1024
                .get(frequency_index)
                .copied()
                .unwrap_or(&tables::SWB_OFFSET_1024_48),
            tns_max_bands: 0,
        }
    }

    pub fn is_short(&self) -> bool {
        self.sequence == Sequence::EightShort
    }

    /// The bands of one window.
    pub fn bands(&self) -> usize {
        self.offsets.len() - 1
    }

    /// Reads `ics_info`.
    pub fn read(reader: &mut BitReader<'_>, frequency_index: usize) -> Result<Info, AudioError> {
        // The reserved bit.
        reader.skip(1);
        let sequence = match reader.read(2) {
            0 => Sequence::OnlyLong,
            1 => Sequence::LongStart,
            2 => Sequence::EightShort,
            _ => Sequence::LongStop,
        };
        let shape = if reader.read_bool() {
            Shape::Kaiser
        } else {
            Shape::Sine
        };
        let index = frequency_index.min(12);
        let mut info = Info::silent(index);
        info.sequence = sequence;
        info.shape = shape;
        if sequence == Sequence::EightShort {
            info.max_sfb = reader.read(4) as usize;
            let grouping = reader.read(7);
            info.windows = 8;
            info.offsets = tables::SWB_OFFSET_128[index];
            info.tns_max_bands = usize::from(tables::TNS_MAX_BANDS_128[index]);
            // A set bit joins a window to the one before it.
            let mut groups = 0;
            info.group_len = [0; 8];
            info.group_len[0] = 1;
            for window in 1..8 {
                if grouping & (1 << (7 - window)) != 0 {
                    info.group_len[groups] += 1;
                } else {
                    groups += 1;
                    info.group_len[groups] = 1;
                }
            }
            info.groups = groups + 1;
        } else {
            info.max_sfb = reader.read(6) as usize;
            info.offsets = tables::SWB_OFFSET_1024[index];
            info.tns_max_bands = usize::from(tables::TNS_MAX_BANDS_1024[index]);
            if reader.read_bool() {
                return Err(AudioError::malformed(
                    "an AAC-LC frame uses prediction, which the profile does not have",
                ));
            }
        }
        if info.max_sfb > info.bands() {
            return Err(AudioError::malformed(
                "an AAC frame has more scale factor bands than its sampling frequency has",
            ));
        }
        Ok(info)
    }
}

/// One noise shaping filter: the lines it runs over, by band, and its
/// predictor.
#[derive(Debug, Clone, Copy, Default)]
pub struct Filter {
    pub length: u8,
    pub order: u8,
    pub backward: bool,
    pub lpc: [f32; MAX_TNS_ORDER],
}

/// The noise shaping filters of a frame: up to three for each window.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tns {
    pub present: bool,
    pub count: [u8; 8],
    pub filters: [[Filter; 3]; 8],
}

/// What every channel's decoding shares: the Huffman tables and the
/// powers.
pub struct Tools {
    pub books: &'static Books,
    /// `n^(4/3)` for every magnitude a codeword can carry.
    pub power: Vec<f32>,
    /// `2^((index - 100) / 4)`: a scale factor's gain.
    pub gain: [f32; 256],
}

pub fn tools() -> &'static Tools {
    static TOOLS: OnceLock<Tools> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let power = (0..POWERS as u32)
            .map(|value| f64::from(value).powf(4.0 / 3.0) as f32)
            .collect();
        let mut gain = [0.0f32; 256];
        for (index, slot) in gain.iter_mut().enumerate() {
            *slot = 2.0f64.powf((index as f64 - 100.0) / 4.0) as f32;
        }
        Tools {
            books: super::huffman::books(),
            power,
            gain,
        }
    })
}

/// One channel of one frame.
pub struct Stream {
    pub info: Info,
    /// For each group and band (`group * max_sfb + band`): its codebook
    /// and its factor (a gain, a noise level or an intensity scale).
    pub book: [u8; MAX_BANDS],
    pub factor: [f32; MAX_BANDS],
    pub tns: Tns,
    quantised: Vec<i16>,
    /// The spectral lines: a long window's 1024, or eight short
    /// windows' 128 each, one window after another.
    pub lines: Vec<f32>,
    /// The noise generator's state as each band began, for the other
    /// channel of a pair to repeat.
    noise_seeds: [u32; MAX_BANDS],
}

fn bad_code() -> AudioError {
    AudioError::malformed("an AAC frame holds bits that are no Huffman code")
}

/// The generator of perceptual noise substitution: the reference
/// decoders' linear congruential one, so that noise decodes alike.
#[inline]
fn next_noise(state: &mut u32) -> f32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*state as i32) as f32
}

impl Stream {
    pub fn new(frequency_index: usize) -> Stream {
        Stream {
            info: Info::silent(frequency_index),
            book: [0; MAX_BANDS],
            factor: [0.0; MAX_BANDS],
            tns: Tns::default(),
            quantised: vec![0; LINES],
            lines: vec![0.0; LINES],
            noise_seeds: [0; MAX_BANDS],
        }
    }

    /// Reads `individual_channel_stream` and scales its lines. `shared`
    /// is the pair's `ics_info` when both channels use one; `paired`
    /// the first channel of the pair and the pair's mid/side mask, for
    /// noise the two share.
    pub fn read(
        &mut self,
        reader: &mut BitReader<'_>,
        frequency_index: usize,
        shared: Option<&Info>,
        paired: Option<(&Stream, &[bool; MAX_BANDS])>,
        noise: &mut u32,
    ) -> Result<(), AudioError> {
        let tools = tools();
        let global_gain = reader.read(8) as i32;
        self.info = match shared {
            Some(info) => *info,
            None => Info::read(reader, frequency_index)?,
        };
        self.read_sections(reader)?;
        self.read_scale_factors(reader, global_gain, tools)?;
        let mut pulses = None;
        if reader.read_bool() {
            if self.info.is_short() {
                return Err(AudioError::malformed(
                    "an AAC frame has pulses in short windows",
                ));
            }
            pulses = Some(self.read_pulses(reader)?);
        }
        self.tns.present = reader.read_bool();
        if self.tns.present {
            self.read_tns(reader)?;
        }
        if reader.read_bool() {
            return Err(AudioError::unsupported(
                "AAC gain control (the SSR profile) is not decoded",
            ));
        }
        self.read_spectrum(reader, tools)?;
        if let Some((count, positions, amplitudes)) = pulses {
            for (position, amplitude) in positions.iter().zip(&amplitudes).take(count) {
                if let Some(value) = self.quantised.get_mut(*position) {
                    let amplitude = i16::from(*amplitude);
                    *value += if *value > 0 { amplitude } else { -amplitude };
                }
            }
        }
        self.scale(tools, paired, noise);
        Ok(())
    }

    /// `section_data`: which codebook each band uses.
    fn read_sections(&mut self, reader: &mut BitReader<'_>) -> Result<(), AudioError> {
        let length_bits = if self.info.is_short() { 3 } else { 5 };
        let escape = (1 << length_bits) - 1;
        let max_sfb = self.info.max_sfb;
        for group in 0..self.info.groups {
            let mut band = 0;
            while band < max_sfb {
                let book = reader.read(4) as u8;
                if book == 12 {
                    return Err(AudioError::malformed(
                        "an AAC frame names a codebook that does not exist",
                    ));
                }
                let mut length = 0usize;
                loop {
                    let step = reader.read(length_bits) as usize;
                    length += step;
                    if step != escape || length > max_sfb {
                        break;
                    }
                }
                if band + length > max_sfb || length == 0 {
                    return Err(AudioError::malformed(
                        "an AAC frame's sections do not fit its bands",
                    ));
                }
                let start = group * max_sfb + band;
                self.book[start..start + length].fill(book);
                band += length;
            }
        }
        Ok(())
    }

    /// `scale_factor_data`: a gain for each band with lines, a level
    /// for each band of noise, a position for each band of intensity
    /// stereo, each coded as its difference from the last of its kind.
    fn read_scale_factors(
        &mut self,
        reader: &mut BitReader<'_>,
        global_gain: i32,
        tools: &Tools,
    ) -> Result<(), AudioError> {
        let mut gain = global_gain;
        let mut level = global_gain - 90;
        let mut position = 0i32;
        let mut first_noise = true;
        let table = &tools.books.scalefactor;
        let difference = |reader: &mut BitReader<'_>| -> Result<i32, AudioError> {
            let symbol = table.read(reader).ok_or_else(bad_code)?;
            Ok(symbol as i32 - 60)
        };
        let bands = self.info.groups * self.info.max_sfb;
        for index in 0..bands {
            let factor = match self.book[index] {
                BOOK_ZERO => 0.0,
                BOOK_INTENSITY_IN | BOOK_INTENSITY_OUT => {
                    position += difference(reader)?;
                    position = position.clamp(-1000, 1000);
                    let clipped = position.clamp(-155, 100);
                    tools.gain[(100 - clipped) as usize]
                }
                BOOK_NOISE => {
                    if first_noise {
                        first_noise = false;
                        level += reader.read(9) as i32 - 256;
                    } else {
                        level += difference(reader)?;
                    }
                    level = level.clamp(-1000, 1000);
                    let clipped = level.clamp(-100, 155);
                    tools.gain[(clipped + 100) as usize]
                }
                _ => {
                    gain += difference(reader)?;
                    if !(0..=255).contains(&gain) {
                        return Err(AudioError::malformed(
                            "an AAC frame has a scale factor out of range",
                        ));
                    }
                    tools.gain[gain as usize]
                }
            };
            self.factor[index] = factor;
        }
        Ok(())
    }

    /// `pulse_data`: up to four lines whose quantised values are larger
    /// than their codebook says.
    fn read_pulses(
        &mut self,
        reader: &mut BitReader<'_>,
    ) -> Result<(usize, [usize; 4], [u8; 4]), AudioError> {
        let count = reader.read(2) as usize + 1;
        let band = reader.read(6) as usize;
        let outside = || AudioError::malformed("an AAC frame has a pulse outside its lines");
        if band >= self.info.bands() {
            return Err(outside());
        }
        let mut position = usize::from(self.info.offsets[band]);
        let mut positions = [0usize; 4];
        let mut amplitudes = [0u8; 4];
        for index in 0..count {
            position += reader.read(5) as usize;
            if position >= LINES {
                return Err(outside());
            }
            positions[index] = position;
            amplitudes[index] = reader.read(4) as u8;
        }
        Ok((count, positions, amplitudes))
    }

    /// `tns_data`: the filters, their reflection coefficients turned
    /// into predictors (4.6.9.3).
    fn read_tns(&mut self, reader: &mut BitReader<'_>) -> Result<(), AudioError> {
        let short = self.info.is_short();
        let (count_bits, length_bits, order_bits, max_order) = if short {
            (1, 4, 3, 7)
        } else {
            (2, 6, 5, MAX_TNS_ORDER)
        };
        for window in 0..self.info.windows {
            let count = reader.read(count_bits) as usize;
            self.tns.count[window] = count as u8;
            if count == 0 {
                continue;
            }
            let resolution = reader.read(1);
            for filter in self.tns.filters[window].iter_mut().take(count) {
                filter.length = reader.read(length_bits) as u8;
                let order = reader.read(order_bits) as usize;
                if order > max_order {
                    return Err(AudioError::malformed(
                        "an AAC frame has a noise shaping filter longer than its profile allows",
                    ));
                }
                filter.order = order as u8;
                if order == 0 {
                    continue;
                }
                filter.backward = reader.read_bool();
                let compressed = reader.read(1);
                let bits = resolution + 3 - compressed;
                // The coefficient's own resolution sets the angle a step
                // stands for, however few bits carried it.
                let steps = f64::from(1u32 << (resolution + 2));
                let mut reflection = [0.0f32; MAX_TNS_ORDER];
                for slot in reflection.iter_mut().take(order) {
                    let raw = reader.read(bits) as i32;
                    let signed = if raw >= 1 << (bits - 1) {
                        raw - (1 << bits)
                    } else {
                        raw
                    };
                    let divisor = if signed >= 0 {
                        (steps - 0.5) / std::f64::consts::FRAC_PI_2
                    } else {
                        (steps + 0.5) / std::f64::consts::FRAC_PI_2
                    };
                    *slot = (f64::from(signed) / divisor).sin() as f32;
                }
                // Reflection coefficients to a predictor, a step at a
                // time.
                let mut lpc = [0.0f32; MAX_TNS_ORDER];
                for step in 0..order {
                    let coefficient = reflection[step];
                    lpc[step] = coefficient;
                    for index in 0..step.div_ceil(2) {
                        let low = lpc[index];
                        let high = lpc[step - 1 - index];
                        lpc[index] = low + coefficient * high;
                        lpc[step - 1 - index] = high + coefficient * low;
                    }
                }
                filter.lpc = lpc;
            }
        }
        Ok(())
    }

    /// `spectral_data`: the quantised lines, a band at a time and
    /// within a band a window at a time.
    fn read_spectrum(
        &mut self,
        reader: &mut BitReader<'_>,
        tools: &Tools,
    ) -> Result<(), AudioError> {
        self.quantised.fill(0);
        let info = self.info;
        let mut window = 0usize;
        for group in 0..info.groups {
            let group_len = usize::from(info.group_len[group]);
            for band in 0..info.max_sfb {
                let book = self.book[group * info.max_sfb + band];
                if book == BOOK_ZERO || book >= BOOK_NOISE {
                    continue;
                }
                let table = &tools.books.spectral[usize::from(book) - 1];
                let start = usize::from(info.offsets[band]);
                let end = usize::from(info.offsets[band + 1]);
                for member in 0..group_len {
                    let base = (window + member) * SHORT_LINES;
                    let Some(lines) = self.quantised.get_mut(base + start..base + end) else {
                        return Err(AudioError::malformed(
                            "an AAC frame's bands pass its last line",
                        ));
                    };
                    read_band(reader, book, table, lines)?;
                }
            }
            window += group_len;
        }
        Ok(())
    }

    /// Quantised values to lines (4.6.2), and noise where a band is
    /// noise (4.6.13).
    fn scale(
        &mut self,
        tools: &Tools,
        paired: Option<(&Stream, &[bool; MAX_BANDS])>,
        noise: &mut u32,
    ) {
        let info = self.info;
        let mut window = 0usize;
        for group in 0..info.groups {
            let group_len = usize::from(info.group_len[group]);
            for band in 0..info.max_sfb {
                let index = group * info.max_sfb + band;
                let book = self.book[index];
                let factor = self.factor[index];
                let start = usize::from(info.offsets[band]);
                let end = usize::from(info.offsets[band + 1]);
                self.noise_seeds[index] = *noise;
                // Noise the pair's first channel has in this band too,
                // marked in the mask, is the same noise.
                let mut repeated = paired.and_then(|(first, mask)| {
                    let same = book == BOOK_NOISE && mask[index] && first.book[index] == BOOK_NOISE;
                    same.then_some(first.noise_seeds[index])
                });
                for member in 0..group_len {
                    let base = (window + member) * SHORT_LINES;
                    let Some(lines) = self.lines.get_mut(base + start..base + end) else {
                        continue;
                    };
                    if book == BOOK_NOISE {
                        let mut energy = 0.0f32;
                        for line in lines.iter_mut() {
                            let value = match repeated.as_mut() {
                                Some(seed) => {
                                    next_noise(noise);
                                    next_noise(seed)
                                }
                                None => next_noise(noise),
                            };
                            *line = value;
                            energy += value * value;
                        }
                        let scale = factor / energy.sqrt();
                        for line in lines.iter_mut() {
                            *line *= scale;
                        }
                    } else if book == BOOK_ZERO || book > BOOK_NOISE {
                        lines.fill(0.0);
                    } else {
                        let quantised = &self.quantised[base + start..base + end];
                        for (line, value) in lines.iter_mut().zip(quantised) {
                            let magnitude =
                                tools.power[usize::from(value.unsigned_abs()).min(POWERS - 1)];
                            // The sign by its bit: as good as random, it
                            // would be a branch guessed wrong half the time.
                            let sign = u32::from(*value < 0) << 31;
                            *line = f32::from_bits(magnitude.to_bits() | sign) * factor;
                        }
                    }
                }
            }
            // Past the last band a window has nothing.
            let top = usize::from(info.offsets[info.max_sfb]);
            let window_lines = if info.is_short() { SHORT_LINES } else { LINES };
            for member in 0..group_len {
                let base = (window + member) * SHORT_LINES;
                if let Some(lines) = self.lines.get_mut(base + top..base + window_lines) {
                    lines.fill(0.0);
                }
            }
            window += group_len;
        }
    }

    /// Runs the noise shaping filters over the lines (4.6.9).
    pub fn shape_noise(&mut self) {
        if !self.tns.present {
            return;
        }
        let info = self.info;
        let bands = info.bands();
        let reach = info.tns_max_bands.min(info.max_sfb);
        for window in 0..info.windows {
            let mut bottom = bands;
            let count = usize::from(self.tns.count[window]);
            for filter in self.tns.filters[window].iter().take(count) {
                let top = bottom;
                bottom = top.saturating_sub(usize::from(filter.length));
                let order = usize::from(filter.order);
                if order == 0 {
                    continue;
                }
                let start = usize::from(info.offsets[bottom.min(reach)]);
                let end = usize::from(info.offsets[top.min(reach)]);
                if end <= start {
                    continue;
                }
                let base = window * SHORT_LINES;
                let Some(lines) = self.lines.get_mut(base + start..base + end) else {
                    continue;
                };
                let lpc = &filter.lpc[..order];
                // An all-pole filter, over the lines upward or downward.
                let mut history = [0.0f32; MAX_TNS_ORDER];
                let mut run = |line: &mut f32| {
                    let mut value = *line;
                    for (coefficient, past) in lpc.iter().zip(&history) {
                        value -= coefficient * past;
                    }
                    history.copy_within(0..order - 1, 1);
                    history[0] = value;
                    *line = value;
                };
                if filter.backward {
                    lines.iter_mut().rev().for_each(&mut run);
                } else {
                    lines.iter_mut().for_each(&mut run);
                }
            }
        }
    }
}

/// The sign bits after a codeword, one for each of its values that is
/// not zero. Taken without a branch: a sign is as good as random.
struct Signs {
    bits: u64,
    taken: u32,
}

impl Signs {
    #[inline]
    fn ahead(reader: &BitReader<'_>) -> Signs {
        Signs {
            bits: reader.window(),
            taken: 0,
        }
    }

    /// The value with its sign, when it has one.
    #[inline]
    fn give(&mut self, value: i16) -> i16 {
        let present = u32::from(value != 0);
        let negative = (self.bits >> 63) as i16 & present as i16;
        self.bits <<= present;
        self.taken += present;
        (value ^ -negative) + negative
    }
}

/// Reads the codewords of one band of one window.
#[inline]
fn read_band(
    reader: &mut BitReader<'_>,
    book: u8,
    table: &Table,
    lines: &mut [i16],
) -> Result<(), AudioError> {
    match book {
        1 | 2 => {
            for quad in lines.chunks_exact_mut(4) {
                let symbol = table.read(reader).ok_or_else(bad_code)?;
                quad[0] = ((symbol >> 6) & 3) as i16 - 1;
                quad[1] = ((symbol >> 4) & 3) as i16 - 1;
                quad[2] = ((symbol >> 2) & 3) as i16 - 1;
                quad[3] = (symbol & 3) as i16 - 1;
            }
        }
        3 | 4 => {
            for quad in lines.chunks_exact_mut(4) {
                let symbol = table.read(reader).ok_or_else(bad_code)?;
                let mut signs = Signs::ahead(reader);
                for (place, line) in quad.iter_mut().enumerate() {
                    *line = signs.give(((symbol >> (6 - 2 * place)) & 3) as i16);
                }
                reader.skip(signs.taken as usize);
            }
        }
        5 | 6 => {
            for pair in lines.chunks_exact_mut(2) {
                let symbol = table.read(reader).ok_or_else(bad_code)?;
                pair[0] = ((symbol >> 4) & 15) as i16 - 4;
                pair[1] = (symbol & 15) as i16 - 4;
            }
        }
        7..=10 => {
            for pair in lines.chunks_exact_mut(2) {
                let symbol = table.read(reader).ok_or_else(bad_code)?;
                let mut signs = Signs::ahead(reader);
                pair[0] = signs.give(((symbol >> 5) & 31) as i16);
                pair[1] = signs.give((symbol & 31) as i16);
                reader.skip(signs.taken as usize);
            }
        }
        _ => {
            for pair in lines.chunks_exact_mut(2) {
                let symbol = table.read(reader).ok_or_else(bad_code)?;
                let first = ((symbol >> 5) & 31) as i16;
                let second = (symbol & 31) as i16;
                let first_negative = first != 0 && reader.read_bool();
                let second_negative = second != 0 && reader.read_bool();
                let first = if first == 16 { escape(reader)? } else { first };
                let second = if second == 16 {
                    escape(reader)?
                } else {
                    second
                };
                pair[0] = if first_negative { -first } else { first };
                pair[1] = if second_negative { -second } else { second };
            }
        }
    }
    Ok(())
}

/// An escape sequence: a magnitude of 16 or more, as a count of ones,
/// a zero, and that many bits and four.
#[inline]
fn escape(reader: &mut BitReader<'_>) -> Result<i16, AudioError> {
    let ones = (!reader.window()).leading_zeros();
    if ones > 8 {
        return Err(AudioError::malformed(
            "an AAC frame has an escape sequence longer than any value",
        ));
    }
    reader.skip(ones as usize + 1);
    let bits = ones + 4;
    let value = (1 << bits) + reader.read(bits);
    Ok(value as i16)
}
