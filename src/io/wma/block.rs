//! One block of a frame: its fields read, and each channel's spectrum
//! made of them.

use super::books::{Books, END, ESCAPE, RUN_BITS};
use super::envelope::{Envelope, Reader as EnvelopeReader};
use super::setup::{Bands, Setup};
use crate::io::mp3::bits::BitReader;

/// The noise repeats after this many values.
pub const NOISE_LENGTH: usize = 1 << 13;

/// The most a block's gain can say, in decibels and a little past any
/// real one: more overflows, and is damage.
const HIGHEST_GAIN: u32 = 400;

/// What is wrong with a block; its frame is given up, and those after it
/// in the packet, whose starts are not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Damaged;

/// Turns blocks into spectra. What it holds between blocks is the
/// envelopes; the rest is room to work in.
pub struct Spectra {
    books: Books,
    reader: EnvelopeReader,
    envelopes: Vec<Envelope>,
    /// The noise, with as much of its start again after its end as a
    /// block may run over by. Empty in a stream without.
    noise: Vec<f32>,
    /// The levels a channel's coefficients were sent as.
    levels: Vec<f32>,
    /// Which of the high bands of each channel are noise alone, and its
    /// gain in decibels.
    noise_bands: Vec<Vec<Option<i32>>>,
    /// Each channel's spectrum.
    pub channels: Vec<Vec<f32>>,
    /// Whether it holds anything.
    pub coded: Vec<bool>,
}

/// Pseudo-random values of root mean square `level`.
fn noise(level: f32, length: usize) -> Vec<f32> {
    let scale = (f64::from(level) * 3f64.sqrt() / f64::from(1u32 << 31)) as f32;
    let mut state = 1u32;
    let mut values: Vec<f32> = (0..NOISE_LENGTH)
        .map(|_| {
            state = state.wrapping_mul(314_159).wrapping_add(1);
            state as i32 as f32 * scale
        })
        .collect();
    values.extend_from_within(..length);
    values
}

/// `10^(decibels / 20)`.
fn gain(decibels: f32) -> f32 {
    10f32.powf(decibels * 0.05)
}

/// The bits an escaped level takes: fewer the higher the gain.
fn escape_bits(gain: u32) -> u32 {
    match gain {
        ..15 => 13,
        15..32 => 12,
        32..40 => 11,
        40..45 => 10,
        _ => 9,
    }
}

impl Spectra {
    pub fn new(setup: &Setup) -> Spectra {
        let length = setup.frame_length();
        Spectra {
            books: Books::new(setup.books),
            reader: EnvelopeReader::new(setup),
            envelopes: vec![Envelope::new(length); setup.channels],
            noise: setup
                .noise
                .map_or_else(Vec::new, |settings| noise(settings.level, length)),
            levels: vec![0.0; length],
            noise_bands: vec![Vec::new(); setup.channels],
            channels: vec![vec![0.0; length]; setup.channels],
            coded: vec![false; setup.channels],
        }
    }

    /// Forgets the envelopes: the next block does not follow the last.
    pub fn reset(&mut self) {
        for envelope in &mut self.envelopes {
            envelope.shift = None;
        }
    }

    /// Reads the block that starts where `reader` is, `shift` bits shorter
    /// than a frame, into `channels` and `coded`. `noise_at` counts the
    /// coefficients before it, of every channel and from any start.
    pub fn read(
        &mut self,
        reader: &mut BitReader<'_>,
        setup: &Setup,
        shift: usize,
        noise_at: usize,
    ) -> Result<(), Damaged> {
        let length = setup.frame_length() >> shift;
        let bands = setup.bands.get(shift).ok_or(Damaged)?;
        let joint = setup.channels == 2 && reader.read_bool();
        for coded in &mut self.coded {
            *coded = reader.read_bool();
        }
        if !self.coded.contains(&true) {
            return Ok(());
        }
        let mut block_gain = 1u32;
        loop {
            let more = reader.read(7);
            block_gain += more;
            if block_gain > HIGHEST_GAIN {
                return Err(Damaged);
            }
            if more != 127 {
                break;
            }
        }
        if setup.noise.is_some() {
            self.read_noise_bands(reader, bands);
        }
        // A whole frame's block always has an envelope of its own.
        if shift == 0 || reader.read_bool() {
            for (envelope, coded) in self.envelopes.iter_mut().zip(&self.coded) {
                if *coded {
                    let sound =
                        self.reader
                            .read(reader, setup, &self.books, bands, length, envelope);
                    envelope.shift = sound.then_some(shift);
                    if !sound {
                        return Err(Damaged);
                    }
                }
            }
        }
        // To the transform's scale, which counts half a block's worth;
        // version 1's is orthogonal.
        let half = (length / 2) as f32;
        let scale = if setup.version == 1 {
            1.0 / half.sqrt()
        } else {
            1.0 / half
        };
        // The coefficients of both channels are read, in version 1 each
        // to a whole byte.
        for channel in 0..setup.channels {
            if self.coded[channel] {
                self.read_levels(reader, setup, bands, channel, joint, block_gain, length)?;
                self.shape(
                    setup,
                    bands,
                    channel,
                    shift,
                    length,
                    noise_at,
                    gain(block_gain as f32) * scale,
                    scale,
                )?;
            }
            if setup.version == 1 && setup.channels == 2 {
                reader.set_position(reader.position().next_multiple_of(8));
            }
        }
        if joint && let [first, second] = &mut self.channels[..] {
            let first = &mut first[..length];
            let second = &mut second[..length];
            match self.coded[..] {
                [true, true] => {
                    for (left, right) in first.iter_mut().zip(second) {
                        let middle = *left;
                        let side = *right;
                        *left = middle + side;
                        *right = middle - side;
                    }
                }
                [true, false] => second.copy_from_slice(first),
                _ => {
                    for (left, right) in first.iter_mut().zip(second) {
                        *left = *right;
                        *right = -*right;
                    }
                }
            }
            self.coded.fill(true);
        }
        Ok(())
    }

    /// Which high bands are noise, and how loud: the first plainly, the
    /// rest by the change from the one before.
    fn read_noise_bands(&mut self, reader: &mut BitReader<'_>, bands: &Bands) {
        for (noisy, coded) in self.noise_bands.iter_mut().zip(&self.coded) {
            noisy.clear();
            if *coded {
                noisy.extend(bands.high.iter().map(|_| reader.read_bool().then_some(0)));
            }
        }
        for noisy in &mut self.noise_bands {
            let mut before = None;
            for gain in noisy.iter_mut().flatten() {
                *gain = match before {
                    None => reader.read(7) as i32 - 19,
                    Some(before) => before + self.books.noise_gains.read(reader) as i32 - 18,
                };
                before = Some(*gain);
            }
        }
    }

    /// The levels of `channel`'s coefficients into `levels`, those of its
    /// noise bands left out.
    #[allow(clippy::too_many_arguments)]
    fn read_levels(
        &mut self,
        reader: &mut BitReader<'_>,
        setup: &Setup,
        bands: &Bands,
        channel: usize,
        joint: bool,
        block_gain: u32,
        length: usize,
    ) -> Result<(), Damaged> {
        let levels = self.levels.get_mut(..length).ok_or(Damaged)?;
        levels.fill(0.0);
        let mut count = bands.end - setup.first;
        if setup.noise.is_some() {
            for (noisy, width) in self.noise_bands[channel].iter().zip(&bands.high) {
                if noisy.is_some() {
                    count = count.saturating_sub(*width);
                }
            }
        }
        let levels = levels.get_mut(..count).ok_or(Damaged)?;
        let book = &self.books.coefficients[usize::from(joint && channel == 1)];
        let level_bits = escape_bits(block_gain);
        let mut at = 0usize;
        while at < count {
            // The longest code and a sign are 23 bits, an escape's fields
            // 25 more: one look ahead has them all.
            let window = reader.window();
            let (value, code) = book.find(window);
            let mut after = window << code;
            let mut used = code;
            let (run, level) = if value > END {
                (value & ((1 << RUN_BITS) - 1), value >> RUN_BITS)
            } else if value == ESCAPE {
                let level = (after >> (64 - level_bits)) as u32;
                after <<= level_bits;
                let run = (after >> (64 - setup.frame_bits)) as u32;
                after <<= setup.frame_bits;
                used += level_bits + setup.frame_bits;
                (run, level)
            } else {
                reader.skip(used as usize);
                return Ok(());
            };
            reader.skip(used as usize + 1);
            at += run as usize;
            // A set bit is a positive level.
            let sign = if after >> 63 == 1 { 1.0 } else { -1.0 };
            *levels.get_mut(at).ok_or(Damaged)? = level as f32 * sign;
            at += 1;
        }
        Ok(())
    }

    /// `channel`'s spectrum from its levels, its envelope and the noise.
    #[allow(clippy::too_many_arguments)]
    fn shape(
        &mut self,
        setup: &Setup,
        bands: &Bands,
        channel: usize,
        shift: usize,
        length: usize,
        noise_at: usize,
        loudness: f32,
        scale: f32,
    ) -> Result<(), Damaged> {
        let kept = &self.envelopes[channel];
        let coded_at = kept.shift.ok_or(Damaged)?;
        let peak = kept.peak;
        let loudness = loudness / peak;
        let output = self.channels[channel].get_mut(..length).ok_or(Damaged)?;
        // The envelope at this block's length: another block's is stretched
        // or thinned to it.
        let stretched: Vec<f32>;
        let envelope = if coded_at == shift {
            &kept.values[..length]
        } else {
            stretched = (0..length)
                .map(|index| kept.values[index << shift >> coded_at])
                .collect();
            &stretched[..]
        };
        let end = bands.end;
        let first = setup.first;
        let Some(settings) = setup.noise else {
            output[..first].fill(0.0);
            output[end..].fill(0.0);
            let levels = &self.levels[..end - first];
            let targets = output[first..end].iter_mut().zip(&envelope[first..end]);
            for ((target, value), level) in targets.zip(levels) {
                *target = level * value * loudness;
            }
            return Ok(());
        };
        let from = (noise_at + channel * length) % NOISE_LENGTH;
        let noise = self.noise.get(from..from + length).ok_or(Damaged)?;
        let fill = |output: &mut [f32], from: usize, to: usize, loudness: f32| {
            let shaped = envelope[from..to].iter().zip(&noise[from..to]);
            for (target, (value, noise)) in output[from..to].iter_mut().zip(shaped) {
                *target = noise * value * loudness;
            }
        };
        fill(output, 0, first, loudness);
        // The mean square of the envelope in a noise band, against the
        // last such band's, sets the band's level with its gain.
        let noisy = &self.noise_bands[channel];
        let power = |from: usize, width: usize| {
            let squares: f32 = envelope[from..from + width]
                .iter()
                .map(|value| value * value)
                .sum();
            squares / width as f32
        };
        let mut position = bands.high_start;
        let mut last_power = 1.0;
        for (gain, width) in noisy.iter().zip(&bands.high) {
            if gain.is_some() {
                last_power = power(position, *width);
            }
            position += width;
        }
        let mut levels = &self.levels[..];
        let mut spectrum = |output: &mut [f32], from: usize, to: usize| {
            let (these, after) = levels.split_at(to - from);
            levels = after;
            let shaped = envelope[from..to].iter().zip(&noise[from..to]);
            for ((target, (value, noise)), level) in
                output[from..to].iter_mut().zip(shaped).zip(these)
            {
                *target = (level + noise) * value * loudness;
            }
        };
        spectrum(output, first, bands.high_start);
        position = bands.high_start;
        for (band_gain, width) in noisy.iter().zip(&bands.high) {
            let to = position + width;
            match band_gain {
                Some(decibels) => {
                    let share = (power(position, *width) / last_power).sqrt();
                    let loud = share * gain(*decibels as f32) / (peak * settings.level) * scale;
                    fill(output, position, to, loud);
                }
                None => spectrum(output, position, to),
            }
            position = to;
        }
        // Above what is coded, noise at the last coefficient's level.
        let above = envelope[end - 1] * loudness;
        for (target, noise) in output[end..].iter_mut().zip(&noise[end..]) {
            *target = noise * above;
        }
        Ok(())
    }
}
