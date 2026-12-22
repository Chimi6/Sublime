//! The decoder: a frame's elements read one after another (ISO/IEC
//! 14496-3, 4.4.2.1), the stereo tools run over each pair, and every
//! channel's lines turned into samples through the filterbank.

use super::config::{Config, Program, Signal};
use super::ics::{
    BOOK_INTENSITY_IN, BOOK_INTENSITY_OUT, BOOK_NOISE, BOOK_ZERO, Info, LINES, MAX_BANDS,
    SHORT_LINES, Sequence, Shape, Stream, tools,
};
use super::sbr;
use super::transform::{Imdct, kaiser_window, sine_window};
use crate::audio::{AudioError, Layout};
use crate::io::mp3::bits::BitReader;

/// The samples a frame of the core decodes to, for each channel.
pub const FRAME: usize = LINES;

/// The most a packet may be: the standard's 6144 bits a channel, for
/// eight channels, with room for what fill elements carry.
const MAX_PACKET: usize = 1 << 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Single,
    Pair,
    Lfe,
}

/// One element the stream is expected to have: its kind, the tag it is
/// known by when a program configuration listed it, and the first of
/// the decoder's channels it fills.
#[derive(Debug, Clone, Copy)]
struct Slot {
    kind: Kind,
    tag: Option<u8>,
    channel: usize,
}

/// One channel's state: this frame's lines, and what the last frame
/// left to be added to this one.
struct Channel {
    stream: Stream,
    overlap: Vec<f32>,
    /// The window shape the last frame ended with.
    shape: Shape,
    /// Whether this frame had the channel.
    fresh: bool,
    /// This frame's samples.
    samples: Vec<f32>,
}

/// The windows' rising halves.
struct Windows {
    sine_long: Vec<f32>,
    sine_short: Vec<f32>,
    kaiser_long: Vec<f32>,
    kaiser_short: Vec<f32>,
}

impl Windows {
    fn long(&self, shape: Shape) -> &[f32] {
        match shape {
            Shape::Sine => &self.sine_long,
            Shape::Kaiser => &self.kaiser_long,
        }
    }

    fn short(&self, shape: Shape) -> &[f32] {
        match shape {
            Shape::Sine => &self.sine_short,
            Shape::Kaiser => &self.kaiser_short,
        }
    }
}

/// The filterbank: both transforms, the windows, and room to work in.
struct Filterbank {
    long: Imdct,
    short: Imdct,
    windows: Windows,
    middle: Vec<f32>,
    block: Vec<f32>,
}

/// The samples of the first short window's start within a frame: the
/// eight overlap in the frame's middle.
const SHORT_START: usize = 448;

impl Filterbank {
    fn new() -> Filterbank {
        // A decoded sample is full scale at 32768; ours at one.
        let scale = 1.0 / 32768.0;
        Filterbank {
            long: Imdct::new(LINES, scale / LINES as f64),
            short: Imdct::new(SHORT_LINES, scale / SHORT_LINES as f64),
            windows: Windows {
                sine_long: sine_window(2 * LINES),
                sine_short: sine_window(2 * SHORT_LINES),
                kaiser_long: kaiser_window(2 * LINES, 4.0),
                kaiser_short: kaiser_window(2 * SHORT_LINES, 6.0),
            },
            middle: vec![0.0; LINES],
            block: vec![0.0; 2 * LINES],
        }
    }

    /// Unfolds the middle half of a transform of `lines` lines (in
    /// `self.middle`) into its `2 * lines` samples at `block[at..]`,
    /// added to what is there.
    fn unfold(middle: &[f32], lines: usize, block: &mut [f32]) {
        let half = lines / 2;
        let (first, second) = block.split_at_mut(lines);
        for index in 0..half {
            first[index] = -middle[half - 1 - index];
            first[half + index] = middle[index];
            second[index] = middle[half + index];
            second[half + index] = middle[lines - 1 - index];
        }
    }

    /// One channel's lines to its samples (4.6.11): the transform, the
    /// windows, and the overlap with the frame before.
    fn synthesize(&mut self, channel: &mut Channel) {
        let info = channel.stream.info;
        let previous = channel.shape;
        let current = info.shape;
        let lines = &channel.stream.lines;
        if info.sequence == Sequence::OnlyLong {
            // The common block in one pass: unfolded, windowed and
            // overlapped as below, sample for sample, with no block
            // between.
            self.long.middle(lines, &mut self.middle);
            let middle = &self.middle[..LINES];
            let (low, high) = middle.split_at(LINES / 2);
            let rising = self.windows.long(previous);
            let falling = self.windows.long(current);
            let (rising_low, rising_high) = rising.split_at(LINES / 2);
            let (falling_low, falling_high) = falling.split_at(LINES / 2);
            let (samples_low, samples_high) = channel.samples.split_at_mut(LINES / 2);
            let (overlap_low, overlap_high) = channel.overlap.split_at_mut(LINES / 2);
            let first = samples_low.iter_mut().zip(overlap_low.iter());
            for ((sample, overlap), (value, weight)) in first.zip(low.iter().rev().zip(rising_low))
            {
                *sample = *overlap + -value * weight;
            }
            let second = samples_high.iter_mut().zip(overlap_high.iter());
            for ((sample, overlap), (value, weight)) in second.zip(low.iter().zip(rising_high)) {
                *sample = *overlap + value * weight;
            }
            let weights = falling_high.iter().rev();
            for ((overlap, value), weight) in overlap_low.iter_mut().zip(high).zip(weights) {
                *overlap = value * weight;
            }
            let weights = falling_low.iter().rev();
            for ((overlap, value), weight) in
                overlap_high.iter_mut().zip(high.iter().rev()).zip(weights)
            {
                *overlap = value * weight;
            }
            channel.shape = current;
            return;
        }
        let block = &mut self.block;
        if info.sequence == Sequence::EightShort {
            block.fill(0.0);
            let mut piece = [0.0f32; 2 * SHORT_LINES];
            let falling = self.windows.short(current);
            for window in 0..8 {
                let spectrum = &lines[window * SHORT_LINES..(window + 1) * SHORT_LINES];
                self.short.middle(spectrum, &mut self.middle);
                Filterbank::unfold(&self.middle, SHORT_LINES, &mut piece);
                let rising = if window == 0 {
                    self.windows.short(previous)
                } else {
                    self.windows.short(current)
                };
                let at = SHORT_START + window * SHORT_LINES;
                let target = &mut block[at..at + 2 * SHORT_LINES];
                for index in 0..SHORT_LINES {
                    target[index] += piece[index] * rising[index];
                    target[SHORT_LINES + index] +=
                        piece[SHORT_LINES + index] * falling[SHORT_LINES - 1 - index];
                }
            }
        } else {
            self.long.middle(lines, &mut self.middle);
            Filterbank::unfold(&self.middle, LINES, block);
            let (first, second) = block.split_at_mut(LINES);
            if info.sequence == Sequence::LongStop {
                let rising = self.windows.short(previous);
                first[..SHORT_START].fill(0.0);
                for (sample, weight) in first[SHORT_START..].iter_mut().zip(rising) {
                    *sample *= weight;
                }
            } else {
                let rising = self.windows.long(previous);
                for (sample, weight) in first.iter_mut().zip(rising) {
                    *sample *= weight;
                }
            }
            if info.sequence == Sequence::LongStart {
                let falling = self.windows.short(current);
                let tail = &mut second[SHORT_START..];
                for (sample, weight) in tail.iter_mut().zip(falling.iter().rev()) {
                    *sample *= weight;
                }
                tail[SHORT_LINES..].fill(0.0);
            } else {
                let falling = self.windows.long(current);
                for (sample, weight) in second.iter_mut().zip(falling.iter().rev()) {
                    *sample *= weight;
                }
            }
        }
        let (first, second) = block.split_at(LINES);
        for ((sample, overlap), now) in channel
            .samples
            .iter_mut()
            .zip(channel.overlap.iter_mut())
            .zip(first)
        {
            *sample = *overlap + now;
        }
        channel.overlap.copy_from_slice(second);
        channel.shape = current;
    }
}

/// An AAC decoder: AAC-LC from raw access units (the samples of an MP4
/// track, or ADTS frames without their headers).
///
/// ```text
/// let mut decoder = Decoder::new(setup)?;          // AudioSpecificConfig
/// let mut planes = vec![Vec::new(); 8];
/// for packet in packets {
///     let frames = decoder.decode(packet, &mut planes)?;
///     // planes[c][..frames] is channel c, full scale at 1.0
/// }
/// ```
///
/// Channels come out in WAV's order (`layout` names the speakers), not
/// the stream's. The first `DELAY` frames of a stream are the encoder's
/// and the filterbank's priming: a container says how many to drop.
pub struct Decoder {
    config: Config,
    slots: Vec<Slot>,
    /// Where each decoded channel goes in the output.
    order: Vec<usize>,
    layout: Layout,
    channels: Vec<Channel>,
    /// Somewhere to read an element nothing expects.
    spare: Vec<Channel>,
    filterbank: Filterbank,
    /// The state of the noise generator.
    noise: u32,
    /// What the stream had that was left out, said once each.
    notes: Vec<&'static str>,
    /// Band replication of each element, at the element's first
    /// channel; empty when the stream has none.
    replication: Vec<Option<sbr::Element>>,
    /// Parametric stereo makes the second channel of a single one.
    parametric: bool,
    /// The element the last channel element read is (for the fill
    /// elements after it), and whether band replication's data was seen.
    last_element: Option<usize>,
    found_sbr: bool,
}

/// The fill element payloads that carry band replication's data.
const EXTENSION_SBR: u32 = 13;
const EXTENSION_SBR_CRC: u32 = 14;

/// What is said of a stream whose band replication is left out: one
/// whose setup did not say so and whose first frame did not have it
/// (the reference decoders leave it out as well), or one that keeps its
/// core's rate (downsampled band replication).
pub const BAND_REPLICATION: &str = "the stream has spectral band replication (HE-AAC) that is not decoded: it first appears after the stream's first frame, or keeps the core's sampling rate, so its AAC-LC core is given alone and the audio has nothing above a quarter of the stream's stated rate";

/// What is said of parametric stereo a single channel was not settled
/// with: its setup rules it out, or its first frame did not have it.
const PS_LEFT_OUT: &str = "the stream has parametric stereo that its setup rules out or its first frame did not have, which is left out: the audio is mono";

/// What the noise generator starts from (the reference decoders' seed).
const NOISE_SEED: u32 = 0x1F2E_3D4C;

impl Channel {
    fn new(frequency_index: usize) -> Channel {
        Channel {
            stream: Stream::new(frequency_index),
            overlap: vec![0.0; FRAME],
            shape: Shape::Sine,
            fresh: false,
            samples: vec![0.0; FRAME],
        }
    }
}

/// The elements of a numbered channel configuration in stream order,
/// where each of their channels goes in the output, and the speakers.
fn numbered(config: u8) -> Option<(&'static [Kind], &'static [usize], u32)> {
    use Kind::{Lfe, Pair, Single};
    let found: (&[Kind], &[usize], u32) = match config {
        1 => (&[Single], &[0], Layout::FRONT_CENTER),
        2 => (&[Pair], &[0, 1], 0x3),
        // Centre, then left and right.
        3 => (&[Single, Pair], &[2, 0, 1], 0x7),
        4 => (&[Single, Pair, Single], &[2, 0, 1, 3], 0x107),
        5 => (&[Single, Pair, Pair], &[2, 0, 1, 3, 4], 0x37),
        6 => (&[Single, Pair, Pair, Lfe], &[2, 0, 1, 4, 5, 3], 0x3F),
        // Centre, the pair beside it, the outer front pair, the back.
        7 => (
            &[Single, Pair, Pair, Pair, Lfe],
            &[2, 6, 7, 0, 1, 4, 5, 3],
            0xFF,
        ),
        // 6.1: front, surround pair, back centre.
        11 => (
            &[Single, Pair, Pair, Single, Lfe],
            &[2, 0, 1, 4, 5, 6, 3],
            0x13F,
        ),
        // 7.1: front, side pair, back pair.
        12 => (
            &[Single, Pair, Pair, Pair, Lfe],
            &[2, 0, 1, 6, 7, 4, 5, 3],
            0x63F,
        ),
        _ => return None,
    };
    Some(found)
}

impl Decoder {
    /// The frames at the start of every stream that are not the
    /// audio's: what the filterbank's overlap holds back.
    pub const DELAY: usize = FRAME;

    /// A decoder for the stream `setup`, an AudioSpecificConfig,
    /// describes.
    pub fn new(setup: &[u8]) -> Result<Decoder, AudioError> {
        let config = Config::parse(setup)?;
        Decoder::with_config(config)
    }

    pub fn with_config(mut config: Config) -> Result<Decoder, AudioError> {
        let count = config.channels()?;
        let mut slots = Vec::new();
        let mut order = Vec::new();
        let mut layout = Layout::UNSPECIFIED;
        // A program that restates a numbered arrangement is that one.
        if let Some(program) = &config.program
            && let Some(number) = program.numbered()
        {
            config.channel_config = number;
        }
        match numbered(config.channel_config) {
            Some((kinds, places, mask)) => {
                let mut channel = 0;
                for kind in kinds {
                    slots.push(Slot {
                        kind: *kind,
                        tag: None,
                        channel,
                    });
                    channel += if *kind == Kind::Pair { 2 } else { 1 };
                }
                order.extend_from_slice(places);
                layout = Layout(mask);
            }
            None => {
                let program = config.program.clone().unwrap_or_default();
                slots = program_slots(&program);
                order.extend(0..count);
            }
        }
        let index = config.frequency_index;
        let parametric = config.parametric();
        let mut channels: Vec<Channel> = (0..count).map(|_| Channel::new(index)).collect();
        if parametric {
            channels.push(Channel::new(index));
            order = vec![0, 1];
            layout = Layout(0x3);
        }
        let spare = (0..2).map(|_| Channel::new(index)).collect();
        // Build the shared tables now, not inside the first frame.
        tools();
        let mut notes = Vec::new();
        let mut replication = Vec::new();
        if config.replicated() {
            let rate = config.output_rate();
            let read_ps = count == 1;
            replication = (0..channels.len()).map(|_| None).collect();
            for slot in &slots {
                let pair = slot.kind == Kind::Pair;
                let element = sbr::Element::new(rate, pair, read_ps && slot.kind == Kind::Single);
                if let Some(place) = replication.get_mut(slot.channel) {
                    *place = Some(element);
                }
            }
        } else if config.sbr == Signal::Present {
            notes.push(BAND_REPLICATION);
        }
        Ok(Decoder {
            config,
            slots,
            order,
            layout,
            channels,
            spare,
            filterbank: Filterbank::new(),
            noise: NOISE_SEED,
            notes,
            replication,
            parametric,
            last_element: None,
            found_sbr: false,
        })
    }

    /// The setup the decoder was made with.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Frames a second of what `decode` gives: twice the core's with
    /// band replication.
    pub fn sample_rate(&self) -> u32 {
        self.config.output_rate()
    }

    /// The channels `decode` gives.
    pub fn channels(&self) -> u16 {
        self.channels.len() as u16
    }

    /// Which speaker each channel is for; unspecified for an
    /// arrangement the stream defines itself.
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// The frames one raw data block decodes to: 1024, or 2048 with
    /// band replication.
    pub fn max_frames(&self) -> usize {
        self.config.frames_per_block()
    }

    /// Whether band replication's data, and parametric stereo's, have
    /// been read so far.
    pub fn found(&self) -> (bool, bool) {
        let ps = self
            .replication
            .iter()
            .flatten()
            .any(|element| element.found_ps());
        (self.found_sbr, ps)
    }

    /// What the stream has had so far that the decoder leaves out, each
    /// thing once: for a caller to report as loss.
    pub fn notes(&self) -> &[&'static str] {
        &self.notes
    }

    /// Forgets the frames before: the next packet decodes as a stream's
    /// first does. For after a seek.
    pub fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.overlap.fill(0.0);
            channel.shape = Shape::Sine;
        }
        self.noise = NOISE_SEED;
        for element in self.replication.iter_mut().flatten() {
            element.reset();
        }
    }

    fn note(&mut self, note: &'static str) {
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// Decodes one access unit into `planes`, one vector for each
    /// channel (it must have at least `channels()`): each is cleared
    /// and filled with the packet's frames. The count of frames.
    ///
    /// A packet that cannot be decoded is an error and leaves the
    /// decoder as `reset` would: the caller may go on with the next.
    pub fn decode(&mut self, packet: &[u8], planes: &mut [Vec<f32>]) -> Result<usize, AudioError> {
        if planes.len() < self.channels.len() {
            return Err(AudioError::malformed(
                "fewer planes were given than the AAC stream has channels",
            ));
        }
        let mut reader = BitReader::new(packet);
        if let Err(error) = self.read_block(&mut reader, packet.len()) {
            self.reset();
            return Err(error);
        }
        self.finish_block(planes);
        Ok(self.max_frames())
    }

    /// Decodes the raw data blocks of one ADTS frame's payload, of
    /// which there are `blocks`, each as `decode` does a packet; the
    /// planes are filled with all of their frames.
    pub fn decode_blocks(
        &mut self,
        payload: &[u8],
        blocks: usize,
        planes: &mut [Vec<f32>],
    ) -> Result<usize, AudioError> {
        if blocks <= 1 {
            return self.decode(payload, planes);
        }
        if planes.len() < self.channels.len() {
            return Err(AudioError::malformed(
                "fewer planes were given than the AAC stream has channels",
            ));
        }
        let mut reader = BitReader::new(payload);
        let mut gathered: Vec<Vec<f32>> = vec![Vec::new(); self.channels.len()];
        let mut frames = 0;
        for _ in 0..blocks {
            if let Err(error) = self.read_block(&mut reader, payload.len()) {
                self.reset();
                return Err(error);
            }
            self.finish_block(planes);
            for (whole, part) in gathered.iter_mut().zip(planes.iter()) {
                whole.extend_from_slice(part);
            }
            frames += self.max_frames();
        }
        for (plane, whole) in planes.iter_mut().zip(gathered) {
            *plane = whole;
        }
        Ok(frames)
    }

    /// Reads one raw data block: every element up to the end marker.
    fn read_block(&mut self, reader: &mut BitReader<'_>, bytes: usize) -> Result<(), AudioError> {
        if bytes > MAX_PACKET {
            return Err(AudioError::malformed(
                "an AAC frame is larger than any frame is",
            ));
        }
        let total = bytes * 8;
        let origin = reader.position();
        for channel in &mut self.channels {
            channel.fresh = false;
        }
        let mut seen = [0usize; 3];
        self.last_element = None;
        loop {
            if reader.position() + 3 > total {
                // A block with no end marker: tolerated where the
                // elements were whole.
                break;
            }
            let identifier = reader.read(3);
            match identifier {
                0 | 3 => {
                    let tag = reader.read(4) as u8;
                    let kind = if identifier == 0 {
                        Kind::Single
                    } else {
                        Kind::Lfe
                    };
                    self.read_single(reader, kind, tag, &mut seen)?;
                }
                1 => {
                    let tag = reader.read(4) as u8;
                    self.read_pair(reader, tag, &mut seen)?;
                }
                2 => {
                    self.read_coupling(reader)?;
                    self.last_element = None;
                }
                4 => {
                    // Data stream element: bytes for something else.
                    reader.skip(4);
                    let aligned = reader.read_bool();
                    let mut count = reader.read(8) as usize;
                    if count == 255 {
                        count += reader.read(8) as usize;
                    }
                    if aligned {
                        let past = reader.position() % 8;
                        if past != 0 {
                            reader.skip(8 - past);
                        }
                    }
                    reader.skip(8 * count);
                }
                5 => {
                    // A program configuration inside the stream: the
                    // setup already gave the arrangement.
                    Program::read(reader, origin);
                }
                6 => {
                    let mut count = reader.read(4) as usize;
                    if count == 15 {
                        count += reader.read(8) as usize;
                        count -= 1;
                    }
                    self.read_fill(reader, count);
                }
                _ => break,
            }
            if reader.position() > total {
                return Err(AudioError::malformed(
                    "an AAC frame ends before its elements do",
                ));
            }
        }
        // Blocks start on whole bytes.
        let past = reader.position() % 8;
        if past != 0 {
            reader.skip(8 - past);
        }
        Ok(())
    }

    /// The slot an element of `kind` and `tag` fills: by its tag when a
    /// program listed the elements, by its turn among its kind when the
    /// arrangement is a numbered one.
    fn slot_of(&self, kind: Kind, tag: u8, seen: &mut [usize; 3]) -> Option<usize> {
        let turn = &mut seen[kind as usize];
        let nth = *turn;
        *turn += 1;
        let mut of_kind = self.slots.iter().filter(|slot| slot.kind == kind);
        let tagged = self.slots.iter().any(|slot| slot.tag.is_some());
        let slot = if tagged {
            of_kind.find(|slot| slot.tag == Some(tag))
        } else {
            of_kind.nth(nth)
        };
        slot.map(|slot| slot.channel)
    }

    fn read_single(
        &mut self,
        reader: &mut BitReader<'_>,
        kind: Kind,
        tag: u8,
        seen: &mut [usize; 3],
    ) -> Result<(), AudioError> {
        let index = self.config.frequency_index;
        let place = self.slot_of(kind, tag, seen);
        let channel = match place {
            Some(place) => &mut self.channels[place],
            None => &mut self.spare[0],
        };
        channel
            .stream
            .read(reader, index, None, None, &mut self.noise)?;
        channel.stream.shape_noise();
        channel.fresh = true;
        self.last_element = place;
        if place.is_none() {
            self.note("the stream has a channel its setup does not list, which is left out");
        }
        Ok(())
    }

    fn read_pair(
        &mut self,
        reader: &mut BitReader<'_>,
        tag: u8,
        seen: &mut [usize; 3],
    ) -> Result<(), AudioError> {
        let index = self.config.frequency_index;
        let place = self.slot_of(Kind::Pair, tag, seen);
        let pair = match place {
            Some(place) => &mut self.channels[place..place + 2],
            None => &mut self.spare[..],
        };
        let [left, right] = pair else {
            return Err(AudioError::malformed(
                "an AAC channel pair has no two channels to go to",
            ));
        };
        let common = reader.read_bool();
        let mut mask = [false; MAX_BANDS];
        let mut masked = false;
        let mut shared = None;
        if common {
            let info = Info::read(reader, index)?;
            let bands = info.groups * info.max_sfb;
            match reader.read(2) {
                0 => {}
                1 => {
                    masked = true;
                    for slot in mask.iter_mut().take(bands) {
                        *slot = reader.read_bool();
                    }
                }
                2 => {
                    masked = true;
                    mask[..bands].fill(true);
                }
                _ => {
                    return Err(AudioError::malformed(
                        "an AAC channel pair has a mid/side mask of a kind that does not exist",
                    ));
                }
            }
            shared = Some(info);
        }
        left.stream
            .read(reader, index, shared.as_ref(), None, &mut self.noise)?;
        right.stream.read(
            reader,
            index,
            shared.as_ref(),
            Some((&left.stream, &mask)),
            &mut self.noise,
        )?;
        if common && masked {
            mid_side(&mut left.stream, &mut right.stream, &mask);
        }
        intensity(&left.stream, &mut right.stream, &mask, masked);
        left.stream.shape_noise();
        right.stream.shape_noise();
        left.fresh = true;
        right.fresh = true;
        self.last_element = place;
        if place.is_none() {
            self.note("the stream has a channel its setup does not list, which is left out");
        }
        Ok(())
    }

    /// A coupling channel element (4.4.2.5): read, so that what follows
    /// it can be, and left out.
    fn read_coupling(&mut self, reader: &mut BitReader<'_>) -> Result<(), AudioError> {
        let index = self.config.frequency_index;
        reader.skip(4);
        let independent = reader.read_bool();
        let coupled = reader.read(3) as usize;
        let mut lists = 0usize;
        for _ in 0..=coupled {
            lists += 1;
            let is_pair = reader.read_bool();
            reader.skip(4);
            if is_pair {
                let both = reader.read(2);
                if both == 3 {
                    lists += 1;
                }
            }
        }
        // Domain, sign and scale of the gains.
        reader.skip(4);
        let channel = &mut self.spare[0];
        let mut noise = self.noise;
        channel.stream.read(reader, index, None, None, &mut noise)?;
        let stream = &channel.stream;
        let bands = stream.info.groups * stream.info.max_sfb;
        let table = &tools().books.scalefactor;
        for _ in 1..lists {
            let one_gain = independent || reader.read_bool();
            let codes = if one_gain {
                1
            } else {
                stream.book[..bands]
                    .iter()
                    .filter(|book| **book != BOOK_ZERO)
                    .count()
            };
            for _ in 0..codes {
                if table.read(reader).is_none() {
                    return Err(AudioError::malformed(
                        "an AAC frame holds bits that are no Huffman code",
                    ));
                }
            }
        }
        self.note("the stream's coupling channel, which adds to other channels, is left out");
        Ok(())
    }

    /// A fill element: padding, or an extension's payload. Band
    /// replication's data rides here, for the channel element before
    /// it; a stream whose setup did not say it has it, and that was not
    /// settled by its first frame, has it noted and passed over.
    fn read_fill(&mut self, reader: &mut BitReader<'_>, count: usize) {
        let start = reader.position();
        if count > 0 {
            let extension = reader.read(4);
            if extension == EXTENSION_SBR || extension == EXTENSION_SBR_CRC {
                self.found_sbr = true;
                let replicated = !self.replication.is_empty();
                let place = self.last_element;
                let element = place
                    .and_then(|place| self.replication.get_mut(place))
                    .and_then(Option::as_mut);
                let mut unwanted = false;
                if let Some(element) = element {
                    let crc = extension == EXTENSION_SBR_CRC;
                    element.read(reader, 8 * count - 4, crc);
                    unwanted = element.found_ps() && !self.parametric;
                }
                if unwanted {
                    self.note(PS_LEFT_OUT);
                }
                if !replicated {
                    self.note(BAND_REPLICATION);
                }
            }
        }
        reader.set_position(start + 8 * count);
    }

    /// Runs the filterbank over every channel and hands the samples
    /// out in the output's order.
    fn finish_block(&mut self, planes: &mut [Vec<f32>]) {
        if !self.replication.is_empty() {
            self.finish_replicated(planes);
            return;
        }
        let index = self.config.frequency_index;
        for (channel, place) in self.channels.iter_mut().zip(&self.order) {
            if !channel.fresh {
                // A channel the frame did not have: silence, joined to
                // what the last frame left.
                let mut info = Info::silent(index);
                info.shape = channel.shape;
                channel.stream.info = info;
                channel.stream.lines.fill(0.0);
            }
            self.filterbank.synthesize(channel);
            if let Some(plane) = planes.get_mut(*place) {
                plane.clear();
                plane.extend_from_slice(&channel.samples);
            }
        }
    }
}

impl Decoder {
    /// The filterbank over every channel the core codes, then band
    /// replication over each element (and parametric stereo's second
    /// channel), the samples handed out in the output's order.
    fn finish_replicated(&mut self, planes: &mut [Vec<f32>]) {
        let index = self.config.frequency_index;
        let core_channels = self.channels.len() - usize::from(self.parametric);
        for channel in self.channels.iter_mut().take(core_channels) {
            if !channel.fresh {
                let mut info = Info::silent(index);
                info.shape = channel.shape;
                channel.stream.info = info;
                channel.stream.lines.fill(0.0);
            }
            self.filterbank.synthesize(channel);
        }
        for (place, element) in self.replication.iter_mut().enumerate() {
            let Some(element) = element else {
                continue;
            };
            let pair = self
                .slots
                .iter()
                .any(|slot| slot.channel == place && slot.kind == Kind::Pair);
            let left = &self.channels[place].samples;
            let right = match self.channels.get(place + 1) {
                Some(channel) if pair => &channel.samples[..],
                _ => &[][..],
            };
            element.apply(left, right, self.parametric);
            let count = if pair || self.parametric { 2 } else { 1 };
            for offset in 0..count {
                let target = self
                    .order
                    .get(place + offset)
                    .and_then(|at| planes.get_mut(*at));
                if let Some(plane) = target {
                    plane.clear();
                    plane.extend_from_slice(element.output(offset));
                }
            }
        }
    }
}

/// The slots of a program whose arrangement is no numbered one, in the
/// order it lists them.
fn program_slots(program: &Program) -> Vec<Slot> {
    let mut slots = Vec::new();
    let mut channel = 0;
    let listed = program
        .front
        .iter()
        .chain(&program.side)
        .chain(&program.back);
    for element in listed {
        let kind = if element.pair {
            Kind::Pair
        } else {
            Kind::Single
        };
        slots.push(Slot {
            kind,
            tag: Some(element.tag),
            channel,
        });
        channel += if element.pair { 2 } else { 1 };
    }
    for tag in &program.lfe {
        slots.push(Slot {
            kind: Kind::Lfe,
            tag: Some(*tag),
            channel,
        });
        channel += 1;
    }
    slots
}

/// Mid/side stereo (4.6.8.1): a masked band holds the channels' sum and
/// difference.
fn mid_side(left: &mut Stream, right: &mut Stream, mask: &[bool; MAX_BANDS]) {
    let info = left.info;
    let mut window = 0usize;
    for group in 0..info.groups {
        let group_len = usize::from(info.group_len[group]);
        for band in 0..info.max_sfb {
            let index = group * info.max_sfb + band;
            if !mask[index] || left.book[index] >= BOOK_NOISE || right.book[index] >= BOOK_NOISE {
                continue;
            }
            let start = usize::from(info.offsets[band]);
            let end = usize::from(info.offsets[band + 1]);
            for member in 0..group_len {
                let base = (window + member) * SHORT_LINES;
                let mids = left.lines.get_mut(base + start..base + end);
                let sides = right.lines.get_mut(base + start..base + end);
                let (Some(mids), Some(sides)) = (mids, sides) else {
                    continue;
                };
                for (mid, side) in mids.iter_mut().zip(sides.iter_mut()) {
                    let sum = *mid + *side;
                    *side = *mid - *side;
                    *mid = sum;
                }
            }
        }
        window += group_len;
    }
}

/// Intensity stereo (4.6.8.2): a band of the second channel is the
/// first's, scaled, and turned over where the codebook or the mask says.
fn intensity(left: &Stream, right: &mut Stream, mask: &[bool; MAX_BANDS], masked: bool) {
    let info = right.info;
    let mut window = 0usize;
    for group in 0..info.groups {
        let group_len = usize::from(info.group_len[group]);
        for band in 0..info.max_sfb {
            let index = group * info.max_sfb + band;
            let book = right.book[index];
            if book != BOOK_INTENSITY_IN && book != BOOK_INTENSITY_OUT {
                continue;
            }
            let mut scale = right.factor[index];
            if book == BOOK_INTENSITY_OUT {
                scale = -scale;
            }
            if masked && mask[index] {
                scale = -scale;
            }
            let start = usize::from(info.offsets[band]);
            let end = usize::from(info.offsets[band + 1]);
            for member in 0..group_len {
                let base = (window + member) * SHORT_LINES;
                let source = left.lines.get(base + start..base + end);
                let target = right.lines.get_mut(base + start..base + end);
                let (Some(source), Some(target)) = (source, target) else {
                    continue;
                };
                for (to, from) in target.iter_mut().zip(source) {
                    *to = from * scale;
                }
            }
        }
        window += group_len;
    }
}
