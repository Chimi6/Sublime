//! Decoding one Layer III frame: the side information, the main data
//! gathered from this frame and the ones before it (the bit reservoir),
//! scalefactors, Huffman-coded lines, requantisation, joint stereo,
//! reordering, alias reduction, the inverse transform and the synthesis
//! filter.

// The loops here run one position over several tables at once.
#![allow(clippy::needless_range_loop)]

use super::bits::BitReader;
use super::filter::{
    self, BLOCK_NORMAL, BLOCK_SHORT, Column, LANES, Row, STEPS, SUBBANDS, Synthesis, Tables,
};
use super::header::{Header, crc16};
use super::huffman::{self, LEAF, ROOT};
use super::tables::{
    LINBITS, LONG_BANDS, Layout, MAX_BANDS, PARTITIONS, PRETAB, SCALEFACTOR_BITS, SHORT_BANDS,
};

/// The most bytes a frame's main data may start before the frame.
pub const RESERVOIR: usize = 511;

/// What the side information says of one channel of one granule.
#[derive(Debug, Clone, Copy, Default)]
pub struct GranuleInfo {
    /// Bits of scalefactors and Huffman data.
    pub part2_3_length: usize,
    /// Pairs of lines coded with the big-values tables.
    pub big_values: usize,
    pub global_gain: i32,
    pub scalefac_compress: u32,
    pub block_type: usize,
    pub mixed: bool,
    pub table_select: [usize; 3],
    pub subblock_gain: [i32; 3],
    /// The lines where the second and third big-values regions start.
    pub region_starts: [usize; 2],
    pub preflag: bool,
    pub scalefac_scale: bool,
    pub count1_table: bool,
}

impl GranuleInfo {
    pub fn is_short(&self) -> bool {
        self.block_type == BLOCK_SHORT
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SideInfo {
    pub main_data_begin: usize,
    /// For each channel, which of the four groups of scalefactors the
    /// second granule shares with the first: bit 3 is the first group.
    pub scfsi: [u32; 2],
    pub granules: [[GranuleInfo; 2]; 2],
}

/// Reads a frame's side information; none when it describes no frame
/// the standard allows.
pub fn read_side(header: &Header, bytes: &[u8]) -> Option<SideInfo> {
    let mut reader = BitReader::new(bytes);
    let channels = header.channels();
    let table = header.band_table();
    let mut side = SideInfo::default();
    if header.is_mpeg1() {
        side.main_data_begin = reader.read(9) as usize;
        reader.skip(if channels == 1 { 5 } else { 3 });
        for scfsi in side.scfsi.iter_mut().take(channels) {
            *scfsi = reader.read(4);
        }
    } else {
        side.main_data_begin = reader.read(8) as usize;
        reader.skip(channels);
    }
    for granule in 0..header.granules() {
        for channel in 0..channels {
            let info = &mut side.granules[granule][channel];
            info.part2_3_length = reader.read(12) as usize;
            info.big_values = reader.read(9) as usize;
            if info.big_values > 288 {
                return None;
            }
            info.global_gain = reader.read(8) as i32;
            info.scalefac_compress = reader.read(if header.is_mpeg1() { 4 } else { 9 });
            if reader.read_bool() {
                info.block_type = reader.read(2) as usize;
                if info.block_type == BLOCK_NORMAL {
                    return None;
                }
                info.mixed = reader.read_bool();
                for select in info.table_select.iter_mut().take(2) {
                    *select = reader.read(5) as usize;
                }
                for gain in &mut info.subblock_gain {
                    *gain = reader.read(3) as i32;
                }
                let first = if info.block_type == BLOCK_SHORT {
                    SHORT_BANDS[table][3] * 3
                } else {
                    LONG_BANDS[table][8]
                };
                info.region_starts = [usize::from(first), 576];
            } else {
                for select in &mut info.table_select {
                    *select = reader.read(5) as usize;
                }
                let region0 = reader.read(4) as usize;
                let region1 = reader.read(3) as usize;
                let second = (region0 + region1 + 2).min(22);
                info.region_starts = [
                    usize::from(LONG_BANDS[table][region0 + 1]),
                    usize::from(LONG_BANDS[table][second]),
                ];
            }
            if header.is_mpeg1() {
                info.preflag = reader.read_bool();
            }
            info.scalefac_scale = reader.read_bool();
            info.count1_table = reader.read_bool();
        }
    }
    Some(side)
}

/// Two to the power `quarters / 4`, the same bits on every machine.
pub fn quarter_power(quarters: i32) -> f32 {
    const ROOTS: [f32; 4] = [1.0, 1.189_207_1, std::f32::consts::SQRT_2, 1.681_792_8];
    let whole = quarters.div_euclid(4).clamp(-126, 127);
    let part = quarters.rem_euclid(4) as usize;
    let power = f32::from_bits(((whole + 127) as u32) << 23);
    ROOTS[part] * power
}

/// One channel's state between frames.
struct Channel {
    /// What each subband's last transform leaves for the next, a row
    /// across the subbands for each of its 18 samples.
    overlap: Box<[Row; 18]>,
    synthesis: Synthesis,
    /// The scalefactors of the granule before, which the second granule
    /// of a frame may share.
    scalefactors: [u8; MAX_BANDS + 1],
}

impl Default for Channel {
    fn default() -> Channel {
        Channel {
            overlap: Box::new([[0.0; SUBBANDS]; 18]),
            synthesis: Synthesis::default(),
            scalefactors: [0; MAX_BANDS + 1],
        }
    }
}

/// One granule of one channel as it is being decoded.
struct Lines {
    lines: [f32; 576],
    /// The lines from the start that may be other than zero.
    count: usize,
    layout: Layout,
    /// The right channel's scalefactors as intensity positions: 255
    /// where the band is not intensity coded.
    positions: [u8; MAX_BANDS + 1],
}

/// Where a frame's samples go.
enum Place<'a> {
    /// The channels (how many is the second field) interleaved.
    Interleaved(&'a mut [f32], usize),
    /// Each channel in its own slice (the second empty for one channel).
    Planar(&'a mut [f32], &'a mut [f32]),
}

impl Place<'_> {
    /// Where sample `sample` of `channel` goes, and how far apart that
    /// channel's samples are.
    fn channel(&mut self, channel: usize, sample: usize) -> (&mut [f32], usize) {
        match self {
            Place::Interleaved(all, channels) => {
                let start = (sample * *channels + channel).min(all.len());
                (&mut all[start..], *channels)
            }
            Place::Planar(left, right) => {
                let plane = if channel == 0 { left } else { right };
                let start = sample.min(plane.len());
                (&mut plane[start..], 1)
            }
        }
    }
}

/// What became of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// False when the frame could not be decoded and silence stands in
    /// its place: its side information is damaged, or its data starts in
    /// frames that were never seen.
    pub decoded: bool,
    /// The frame carries a check and fails it.
    pub check_failed: bool,
}

pub struct Decoder {
    reservoir: Vec<u8>,
    main: Vec<u8>,
    channels: [Channel; 2],
    lines: Box<[Lines; 2]>,
}

impl Default for Decoder {
    fn default() -> Decoder {
        Decoder::new()
    }
}

impl Decoder {
    pub fn new() -> Decoder {
        let empty = || Lines {
            lines: [0.0; 576],
            count: 0,
            layout: Layout::new(0, false, false),
            positions: [0; MAX_BANDS + 1],
        };
        Decoder {
            reservoir: Vec::new(),
            main: Vec::new(),
            channels: [Channel::default(), Channel::default()],
            lines: Box::new([empty(), empty()]),
        }
    }

    /// Decodes `frame` (header included) and adds its samples to `out`,
    /// interleaved, in 16-bit units (full scale is 32768.0) and not
    /// clipped: `header.samples()` for each of `header.channels()`.
    pub fn decode(&mut self, header: &Header, frame: &[u8], out: &mut Vec<f32>) -> Outcome {
        let channels = header.channels();
        let start = out.len();
        out.resize(start + header.samples() * channels, 0.0);
        self.decode_to(
            header,
            frame,
            Place::Interleaved(&mut out[start..], channels),
        )
    }

    /// Decodes `frame` as `decode` does, each channel's samples added to
    /// its own plane: `planes` holds one for each of `header.channels()`,
    /// all as long. Nothing is decoded when it does not.
    pub fn decode_planar(
        &mut self,
        header: &Header,
        frame: &[u8],
        planes: &mut [Vec<f32>],
    ) -> Outcome {
        let samples = header.samples();
        match planes {
            [only] if header.channels() == 1 => {
                let start = only.len();
                only.resize(start + samples, 0.0);
                self.decode_to(header, frame, Place::Planar(&mut only[start..], &mut []))
            }
            [left, right] if header.channels() == 2 && left.len() == right.len() => {
                let start = left.len();
                left.resize(start + samples, 0.0);
                right.resize(start + samples, 0.0);
                let place = Place::Planar(&mut left[start..], &mut right[start..]);
                self.decode_to(header, frame, place)
            }
            _ => Outcome {
                decoded: false,
                check_failed: false,
            },
        }
    }

    /// Takes `frame`'s main data into the bit reservoir without decoding
    /// it, as `decode` would. A decoder that starts in the middle of a
    /// stream is given the frames before its first this way, since that
    /// frame's data may begin in theirs.
    pub fn prime(&mut self, header: &Header, frame: &[u8]) {
        let main_offset = header.main_offset();
        if frame
            .get(main_offset - header.side_bytes()..main_offset)
            .is_none()
        {
            return;
        }
        self.reservoir.extend_from_slice(&frame[main_offset..]);
        let excess = self.reservoir.len().saturating_sub(RESERVOIR);
        self.reservoir.drain(..excess);
    }

    /// Decodes `frame` into `place`, which holds the frame's samples, as
    /// silence until they are written.
    fn decode_to(&mut self, header: &Header, frame: &[u8], mut place: Place<'_>) -> Outcome {
        let channels = header.channels();
        let mut outcome = Outcome {
            decoded: false,
            check_failed: false,
        };
        let main_offset = header.main_offset();
        let Some(side_bytes) = frame.get(main_offset - header.side_bytes()..main_offset) else {
            return outcome;
        };
        if header.checked {
            let stored = u16::from_be_bytes([frame[4], frame[5]]);
            outcome.check_failed = stored != crc16(&[&frame[2..4], side_bytes]);
        }
        let current = &frame[main_offset..];
        let side = read_side(header, side_bytes);
        let begin = side.map_or(0, |side| side.main_data_begin);
        let held = self.reservoir.len();
        self.main.clear();
        if begin <= held {
            self.main.extend_from_slice(&self.reservoir[held - begin..]);
        }
        self.main.extend_from_slice(current);
        let main_bits = self.main.len() * 8;
        self.main.extend_from_slice(&[0; 8]);
        self.reservoir.extend_from_slice(current);
        let excess = self.reservoir.len().saturating_sub(RESERVOIR);
        self.reservoir.drain(..excess);
        let Some(side) = side else {
            return outcome;
        };
        if begin > held {
            return outcome;
        }
        let mut needed = 0;
        for granule in &side.granules {
            for info in granule {
                needed += info.part2_3_length;
            }
        }
        if needed > main_bits {
            return outcome;
        }
        let main = std::mem::take(&mut self.main);
        let mut reader = BitReader::new(&main);
        let tables = filter::tables();
        // The synthesis filter's matrixing runs over 36 steps at once:
        // a granule of each channel, or both granules of one.
        let mut time = [[0f32; LANES]; 32];
        let granules = header.granules();
        for granule in 0..granules {
            for channel in 0..channels {
                let info = &side.granules[granule][channel];
                let end = reader.position() + info.part2_3_length;
                let shared = if granule == 1 { side.scfsi[channel] } else { 0 };
                self.read_channel(header, info, channel, shared, &mut reader, end);
                reader.set_position(end);
            }
            if channels == 2 {
                let scale = side.granules[granule][1].scalefac_compress & 1;
                let [left, right] = &mut *self.lines;
                stereo(header, left, right, scale);
                for channel in 0..2 {
                    let first = channel * STEPS;
                    self.transform(
                        tables,
                        header,
                        &side.granules[granule][channel],
                        channel,
                        &mut time,
                        first,
                    );
                }
                filter::matrix(tables, &mut time);
                for channel in 0..2 {
                    let first = channel * STEPS;
                    let (out, stride) = place.channel(channel, granule * 576);
                    let synthesis = &mut self.channels[channel].synthesis;
                    synthesis.window(tables, &time, first, STEPS, out, stride);
                }
            } else {
                let first = granule * STEPS;
                self.transform(
                    tables,
                    header,
                    &side.granules[granule][0],
                    0,
                    &mut time,
                    first,
                );
            }
        }
        if channels == 1 {
            filter::matrix(tables, &mut time);
            let synthesis = &mut self.channels[0].synthesis;
            let (out, stride) = place.channel(0, 0);
            synthesis.window(tables, &time, 0, granules * STEPS, out, stride);
        }
        self.main = main;
        outcome.decoded = true;
        outcome
    }

    /// A granule of one channel from its lines, in `self.lines`, to its
    /// subband samples in time, lanes `first..first + 18` of `time`.
    fn transform(
        &mut self,
        tables: &Tables,
        header: &Header,
        info: &GranuleInfo,
        channel: usize,
        time: &mut [Column; 32],
        first: usize,
    ) {
        // A mixed block's first subbands are long ones with the normal
        // window, whatever the block's type.
        let mixed = match (info.mixed, header.band_table()) {
            (false, _) => 0,
            (true, 8) => 4,
            (true, _) => 2,
        };
        let lines = &mut self.lines[channel];
        let state = &mut self.channels[channel];
        hybrid(tables, lines, info, mixed, &mut state.overlap, time, first);
    }

    /// Reads one channel of one granule: scalefactors, then lines scaled
    /// to their real values, in the bitstream's order.
    fn read_channel(
        &mut self,
        header: &Header,
        info: &GranuleInfo,
        channel: usize,
        shared: u32,
        reader: &mut BitReader<'_>,
        end: usize,
    ) {
        let state = &mut self.channels[channel];
        let target = &mut self.lines[channel];
        let layout = Layout::new(header.band_table(), info.is_short(), info.mixed);
        target.layout = layout;
        let preflag = read_scalefactors(header, info, channel, shared, reader, state, target);
        // The gain of each band, in quarter powers of two.
        let scalefactors = &state.scalefactors;
        let shift = if info.scalefac_scale { 2 } else { 1 };
        let mid_side = if header.mid_side() { 2 } else { 0 };
        let base = info.global_gain - 210 - mid_side;
        let mut gains = [0f32; MAX_BANDS];
        for (band, gain) in gains.iter_mut().enumerate().take(layout.bands) {
            let factor = i32::from(scalefactors[band]);
            let quarters = if band < layout.long_bands {
                let boost = if preflag { i32::from(PRETAB[band]) } else { 0 };
                base - ((factor + boost) << shift)
            } else {
                let window = (band - layout.long_bands) % 3;
                base - 8 * info.subblock_gain[window] - (factor << shift)
            };
            *gain = quarter_power(quarters);
        }
        let count = read_lines(reader, end, info, &mut target.lines);
        target.count = count;
        let mut offset = 0;
        for (width, gain) in layout.widths.iter().zip(&gains).take(layout.bands) {
            if offset >= count {
                break;
            }
            let next = offset + usize::from(*width);
            for line in &mut target.lines[offset..next] {
                *line *= gain;
            }
            offset = next;
        }
    }
}

/// Reads a granule's scalefactors into the channel's state (and, as
/// intensity positions, into `target`). True when the granule's preflag
/// is set.
fn read_scalefactors(
    header: &Header,
    info: &GranuleInfo,
    channel: usize,
    shared: u32,
    reader: &mut BitReader<'_>,
    state: &mut Channel,
    target: &mut Lines,
) -> bool {
    let kind = match (info.is_short(), info.mixed) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2,
    };
    let mut preflag = info.preflag;
    let bits: [u32; 4];
    let partitions;
    // In MPEG-2 the largest value a field can hold marks a band that is
    // not intensity coded.
    let mut marks_largest = false;
    if header.is_mpeg1() {
        let [low, high] = SCALEFACTOR_BITS[info.scalefac_compress as usize & 15];
        bits = [low.into(), low.into(), high.into(), high.into()];
        partitions = PARTITIONS[kind][0];
    } else {
        marks_largest = true;
        let intensity_right = header.intensity() && channel == 1;
        let row;
        if intensity_right {
            let compress = info.scalefac_compress >> 1;
            if compress < 180 {
                bits = [compress / 36, (compress % 36) / 6, compress % 6, 0];
                row = 4;
            } else if compress < 244 {
                let rest = compress - 180;
                bits = [(rest % 64) >> 4, (rest % 16) >> 2, rest % 4, 0];
                row = 5;
            } else {
                let rest = compress - 244;
                bits = [rest / 3, rest % 3, 0, 0];
                row = 6;
            }
        } else {
            let compress = info.scalefac_compress;
            if compress < 400 {
                bits = [
                    (compress >> 4) / 5,
                    (compress >> 4) % 5,
                    (compress % 16) >> 2,
                    compress % 4,
                ];
                row = 1;
            } else if compress < 500 {
                let rest = compress - 400;
                bits = [(rest >> 2) / 5, (rest >> 2) % 5, rest % 4, 0];
                row = 2;
            } else {
                let rest = compress - 500;
                bits = [rest / 3, rest % 3, 0, 0];
                row = 3;
                preflag = true;
            }
        }
        partitions = PARTITIONS[kind][row];
    }
    let mut band = 0;
    for (group, count) in partitions.iter().enumerate() {
        let count = usize::from(*count);
        let keep = !info.is_short() && shared & (8 >> group) != 0;
        let width = bits[group];
        let largest = (1u32 << width) - 1;
        for index in band..(band + count).min(MAX_BANDS) {
            if keep {
                target.positions[index] = state.scalefactors[index];
                continue;
            }
            let value = reader.read(width);
            state.scalefactors[index] = value as u8;
            let unmarked = marks_largest && width > 0 && value == largest;
            target.positions[index] = if unmarked { 255 } else { value as u8 };
        }
        band += count;
    }
    for index in band.min(MAX_BANDS)..=MAX_BANDS {
        state.scalefactors[index] = 0;
        target.positions[index] = 0;
    }
    preflag
}

/// The bits ahead of a reader, held in a word so that the next code is
/// found without a load from memory.
struct Cache<'a, 'b> {
    reader: &'b BitReader<'a>,
    /// Bits from the start of the reader's slice.
    position: usize,
    /// The bits from `position` on, the next in the top bit.
    cache: u64,
    /// How many of `cache`'s bits are the slice's.
    count: u32,
}

impl<'a, 'b> Cache<'a, 'b> {
    fn new(reader: &'b BitReader<'a>) -> Cache<'a, 'b> {
        Cache {
            reader,
            position: reader.position(),
            cache: 0,
            count: 0,
        }
    }

    /// Makes sure at least `wanted` bits (at most 57) are held.
    #[inline(always)]
    fn hold(&mut self, wanted: u32) {
        if self.count < wanted {
            self.cache = self.reader.window_at(self.position);
            self.count = 64 - (self.position & 7) as u32;
        }
    }

    /// Steps over `count` bits, no more than are held.
    #[inline(always)]
    fn take(&mut self, count: u32) {
        self.cache <<= count;
        self.count -= count;
        self.position += count as usize;
    }
}

/// Reads the Huffman-coded lines of one channel of one granule, up to
/// bit `end`, as signed values to the power 4/3. The count of lines
/// read: the rest are zero.
fn read_lines(
    reader: &mut BitReader<'_>,
    end: usize,
    info: &GranuleInfo,
    lines: &mut [f32; 576],
) -> usize {
    let all = huffman::books();
    let powers = &all.powers[..];
    let big_end = (info.big_values * 2).min(576);
    let bounds = [info.region_starts[0], info.region_starts[1], 576];
    let mut line = 0;
    let mut bits = Cache::new(reader);
    'regions: for (region, bound) in bounds.iter().enumerate() {
        let bound = (*bound).min(big_end);
        if bound <= line {
            continue;
        }
        let table = info.table_select[region];
        let book = &all.books[huffman::slot(table)].entries[..];
        if book.is_empty() {
            lines[line..bound].fill(0.0);
            line = bound;
            continue;
        }
        let escape = u32::from(LINBITS[table]);
        // The most bits one pair can take: its code, and with escapes
        // two values' high parts; a sign each.
        let most = if escape > 0 {
            19 + 2 * escape + 2
        } else {
            19 + 2
        };
        while line < bound {
            if bits.position >= end {
                break 'regions;
            }
            bits.hold(most);
            let window = bits.cache;
            let mut entry = book[(window >> (64 - ROOT)) as usize];
            if entry & LEAF == 0 {
                let width = entry >> 16;
                let index = ((window << ROOT) >> (64 - width)) as usize;
                entry = book
                    .get((entry & 0xFFFF) as usize + index)
                    .copied()
                    .unwrap_or(LEAF);
            }
            let mut used = (entry >> 8) & 31;
            let mut sizes = [(entry >> 4) & 15, entry & 15];
            if escape > 0 && (sizes[0] == 15 || sizes[1] == 15) {
                // An escape: fifteen and the value's high part follow
                // (each value's sign comes after its own escape bits).
                let mut rest = window << used;
                for (target, size) in lines[line..line + 2].iter_mut().zip(&mut sizes) {
                    if *size == 15 {
                        *size += (rest >> (64 - escape)) as u32;
                        rest <<= escape;
                        used += escape;
                    }
                    if *size == 0 {
                        *target = 0.0;
                        continue;
                    }
                    let power = powers[*size as usize];
                    *target = if rest >> 63 != 0 { -power } else { power };
                    rest <<= 1;
                    used += 1;
                }
                bits.take(used);
                line += 2;
                continue;
            }
            // No escape: each value other than zero is followed by its
            // sign, taken without a branch. The entry has the length of
            // the whole, so the next code is found without waiting for
            // the signs.
            bits.take((entry >> 16) & 31);
            let rest = window << used;
            let first_nonzero = u32::from(sizes[0] != 0);
            let first_sign = (rest >> 63) as u32 & first_nonzero;
            let rest = rest << first_nonzero;
            let second_nonzero = u32::from(sizes[1] != 0);
            let second_sign = (rest >> 63) as u32 & second_nonzero;
            let pair = &mut lines[line..line + 2];
            pair[0] = f32::from_bits(powers[sizes[0] as usize].to_bits() | first_sign << 31);
            pair[1] = f32::from_bits(powers[sizes[1] as usize].to_bits() | second_sign << 31);
            line += 2;
        }
    }
    // The quadruples of values no larger than one, to the end of the
    // granule's bits.
    while line + 4 <= 576 && bits.position < end {
        // A code of at most six bits and four signs.
        bits.hold(10);
        let window = bits.cache;
        let (values, length) = if info.count1_table {
            (!(window >> 60) as u32 & 15, 4)
        } else {
            let entry = u32::from(all.quads[(window >> 58) as usize]);
            (entry & 15, entry >> 4)
        };
        let mut rest = window << length;
        let mut used = length;
        let mut four = [0f32; 4];
        for (place, value) in four.iter_mut().enumerate() {
            // Each value that is one is followed by its sign.
            let one = (values >> (3 - place)) & 1;
            let sign = (rest >> 63) as u32 & one;
            *value = f32::from_bits(f32::from(one as u8).to_bits() | sign << 31);
            rest <<= one;
            used += one;
        }
        if bits.position + used as usize > end {
            break;
        }
        lines[line..line + 4].copy_from_slice(&four);
        bits.take(used);
        line += 4;
    }
    reader.set_position(bits.position);
    lines[line..].fill(0.0);
    line
}

/// Turns the two coded channels into left and right: mid/side over the
/// whole granule, or, above the right channel's last coded band,
/// intensity stereo (the left channel's lines panned by the position
/// the right channel's scalefactor gives).
fn stereo(header: &Header, left: &mut Lines, right: &mut Lines, scale: u32) {
    let mid_side = header.mid_side();
    let count = left.count.max(right.count);
    if !header.intensity() {
        if mid_side {
            let pairs = left.lines[..count]
                .iter_mut()
                .zip(&mut right.lines[..count]);
            for (one, other) in pairs {
                let sum = *one + *other;
                *other = *one - *other;
                *one = sum;
            }
            left.count = count;
            right.count = count;
        }
        return;
    }
    let layout = left.layout;
    let bands = layout.bands;
    // The last band of each window in which the right channel has
    // anything.
    let mut top = [-1i32; 3];
    let mut offset = 0;
    for (band, width) in layout.widths.iter().enumerate().take(bands) {
        let next = offset + usize::from(*width);
        if right.lines[offset..next].iter().any(|line| *line != 0.0) {
            top[band % 3] = band as i32;
        }
        offset = next;
    }
    if layout.long_bands > 0 {
        let highest = top[0].max(top[1]).max(top[2]);
        top = [highest; 3];
    }
    let windows = if layout.long_bands < bands { 3 } else { 1 };
    let positions = &mut right.positions;
    // The last band of each window has no scalefactor: it takes the
    // position of the band before.
    for window in 0..windows {
        let last = bands - windows + window;
        let before = last - windows;
        positions[last] = if top[window] >= before as i32 {
            if header.is_mpeg1() { 3 } else { 0 }
        } else {
            positions[before]
        };
    }
    let limit = if header.is_mpeg1() { 7 } else { 64 };
    // The gains already hold mid/side's division by the square root of
    // two; an intensity band undoes it.
    let undo = if mid_side {
        std::f32::consts::SQRT_2
    } else {
        1.0
    };
    let mut offset = 0;
    for (band, width) in layout.widths.iter().enumerate().take(bands) {
        let next = offset + usize::from(*width);
        let position = positions[band];
        let ones = &mut left.lines[offset..next];
        let others = &mut right.lines[offset..next];
        offset = next;
        if band as i32 > top[band % 3] && position < limit {
            let (to_left, to_right) = pan(header.is_mpeg1(), position, scale);
            for (one, other) in ones.iter_mut().zip(others) {
                let source = *one * undo;
                *one = source * to_left;
                *other = source * to_right;
            }
        } else if mid_side {
            for (one, other) in ones.iter_mut().zip(others) {
                let sum = *one + *other;
                *other = *one - *other;
                *one = sum;
            }
        }
    }
    left.count = 576;
    right.count = 576;
}

/// How much of an intensity band goes to each channel.
fn pan(mpeg1: bool, position: u8, scale: u32) -> (f32, f32) {
    if mpeg1 {
        const LEFT: [f32; 7] = [
            0.0,
            0.211_324_87,
            0.366_025_4,
            0.5,
            0.633_974_6,
            0.788_675_1,
            1.0,
        ];
        let place = usize::from(position.min(6));
        return (LEFT[place], LEFT[6 - place]);
    }
    let steps = (i32::from(position) + 1) >> 1;
    let quieter = quarter_power(-(steps << scale));
    if position & 1 == 1 {
        (quieter, 1.0)
    } else {
        (1.0, quieter)
    }
}

/// From a granule's lines to 18 steps of 32 subband samples: a short
/// block's lines put in order, alias reduction between the subbands of
/// long blocks, the inverse transform overlapped with the granule
/// before, and every other sample of every other subband negated.
fn hybrid(
    tables: &Tables,
    target: &mut Lines,
    info: &GranuleInfo,
    mixed_subbands: usize,
    overlap: &mut [Row; 18],
    time: &mut [Column; 32],
    first: usize,
) {
    let short = info.is_short();
    let lines = &mut target.lines;
    let mut count = target.count;
    if short {
        // Within each band the three windows follow one another: put
        // them line by line.
        let layout = &target.layout;
        let mut offset: usize = layout.widths[..layout.long_bands]
            .iter()
            .map(|width| usize::from(*width))
            .sum();
        let mut ordered = [0f32; 576];
        let mut band = layout.long_bands;
        while band + 2 < layout.bands && offset < count {
            let width = usize::from(layout.widths[band]);
            let end = offset + 3 * width;
            for window in 0..3 {
                let source = &lines[offset + window * width..offset + (window + 1) * width];
                for (index, line) in source.iter().enumerate() {
                    ordered[offset + 3 * index + window] = *line;
                }
            }
            lines[offset..end].copy_from_slice(&ordered[offset..end]);
            offset = end;
            band += 3;
        }
        count = count.max(offset.min(576));
    }
    let long_subbands = if short { mixed_subbands } else { 32 };
    let boundaries = ((count + 7) / 18).min(long_subbands.max(1) - 1);
    for subband in 1..=boundaries {
        let edge = subband * 18;
        for at in 0..8 {
            let lower = lines[edge - 1 - at];
            let upper = lines[edge + at];
            lines[edge - 1 - at] = lower * tables.alias_cs[at] - upper * tables.alias_ca[at];
            lines[edge + at] = upper * tables.alias_cs[at] + lower * tables.alias_ca[at];
        }
    }
    if boundaries > 0 {
        count = count.max(boundaries * 18 + 8);
    }
    let active = count.div_ceil(18).min(SUBBANDS);
    // The lines as rows across the subbands, so that each step of the
    // transforms runs over every subband at once.
    let mut rows = [[0f32; SUBBANDS]; 18];
    for (subband, column) in lines.chunks_exact(18).enumerate().take(active) {
        for (row, line) in rows.iter_mut().zip(column) {
            row[subband] = *line;
        }
    }
    let mut outs = [[0f32; SUBBANDS]; 18];
    let long_end = long_subbands.min(active);
    if long_end > 0 {
        let mut folded = [[0f32; SUBBANDS]; 18];
        tables.dct4_rows(&rows, &mut folded, long_end);
        let normal_end = mixed_subbands.min(long_end);
        tables.window_rows(&folded, BLOCK_NORMAL, overlap, &mut outs, 0..normal_end);
        tables.window_rows(
            &folded,
            info.block_type,
            overlap,
            &mut outs,
            normal_end..long_end,
        );
    }
    for subband in long_end..active {
        let mut column = [0f32; 18];
        let mut previous = [0f32; 18];
        for (at, row) in rows.iter().enumerate() {
            column[at] = row[subband];
            previous[at] = overlap[at][subband];
        }
        let mut out = [0f32; 18];
        tables.inverse_short(&column, &mut previous, &mut out);
        for at in 0..18 {
            outs[at][subband] = out[at];
            overlap[at][subband] = previous[at];
        }
    }
    for (out, held) in outs.iter_mut().zip(overlap.iter_mut()) {
        out[active..].copy_from_slice(&held[active..]);
        held[active..].fill(0.0);
    }
    // Every other sample of every other subband negated, and each
    // subband's samples put together for the synthesis filter.
    for out in outs.iter_mut().skip(1).step_by(2) {
        for sample in out.iter_mut().skip(1).step_by(2) {
            *sample = -*sample;
        }
    }
    for (subband, column) in time.iter_mut().enumerate() {
        for (sample, out) in column[first..first + STEPS].iter_mut().zip(&outs) {
            *sample = out[subband];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_powers_are_powers_of_two() {
        assert_eq!(quarter_power(0), 1.0);
        assert_eq!(quarter_power(8), 4.0);
        assert_eq!(quarter_power(-4), 0.5);
        assert!((quarter_power(-1) - 0.840_896_4).abs() < 1e-6);
        assert!((quarter_power(3) - 1.681_792_8).abs() < 1e-6);
    }

    /// Planes hold what the interleaved samples hold, for one channel and
    /// two, MPEG-1 and MPEG-2 (one granule a frame).
    #[test]
    fn planes_are_the_interleaved_samples() {
        let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/mp3/lame/");
        for name in [
            "cbr-128-44-joint",
            "cbr-64-48-mono",
            "mpeg2-24-mono",
            "mpeg2-16-stereo",
        ] {
            let bytes = std::fs::read(format!("{directory}{name}.mp3")).expect("a fixture");
            let mut interleaved_decoder = Decoder::new();
            let mut planar_decoder = Decoder::new();
            let mut interleaved = Vec::new();
            let mut planes = Vec::new();
            let mut at = 0;
            let mut frames = 0;
            while let Some(header) = bytes
                .get(at..at + 4)
                .and_then(|field| Header::parse([field[0], field[1], field[2], field[3]]))
            {
                let length = header.frame_bytes().expect("a bitrate");
                let Some(frame) = bytes.get(at..at + length) else {
                    break;
                };
                if planes.is_empty() {
                    planes = vec![Vec::new(); header.channels()];
                }
                interleaved_decoder.decode(&header, frame, &mut interleaved);
                planar_decoder.decode_planar(&header, frame, &mut planes);
                at += length;
                frames += 1;
            }
            assert!(frames > 10, "{name}");
            let channels = planes.len();
            for (channel, plane) in planes.iter().enumerate() {
                let expected: Vec<f32> = interleaved
                    .iter()
                    .skip(channel)
                    .step_by(channels)
                    .copied()
                    .collect();
                assert_eq!(plane, &expected, "{name} channel {channel}");
            }
        }
    }

    #[test]
    fn damage_is_silence_not_a_panic() {
        let header = Header::parse([0xFF, 0xFB, 0x90, 0x64]).unwrap();
        let mut state = 0x1234_5678u32;
        for round in 0..200 {
            let mut frame = vec![0u8; 417];
            frame[..4].copy_from_slice(&header.to_bytes());
            for byte in &mut frame[4..] {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *byte = (state >> 24) as u8;
            }
            // Mostly frames that lean on nothing before them.
            if round % 3 != 0 {
                frame[4] = 0;
                frame[5] &= 0x7F;
            }
            let mut decoder = Decoder::new();
            let mut out = Vec::new();
            decoder.decode(&header, &frame, &mut out);
            decoder.decode(&header, &frame[..40], &mut out);
            decoder.decode(&header, &frame, &mut out);
            assert_eq!(out.len(), 3 * 2304);
        }
    }
}
