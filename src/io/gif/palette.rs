//! The colours of a GIF frame that has more than 256: a palette chosen for
//! it, and its pixels set in that, dithered or not.
//!
//! The palette starts from the frame's colours, counted one by one or, past
//! some 30,000 of them, in cells of like ones; they are split again and again across the box of colours with the
//! most error in it (Heckbert's median cut with Wu's choice of box and
//! plane), and is then settled by a few rounds of k-means. Distances weigh
//! green over red over blue, as the eye does.

use crate::format::Dither;

pub(super) type Rgb = [u8; 3];

/// What a channel's difference counts for, red, green and blue.
const WEIGHTS: [i32; 3] = [3, 6, 2];

#[inline]
fn distance(one: [i32; 3], other: Rgb) -> i32 {
    let mut total = 0;
    for channel in 0..3 {
        let apart = one[channel] - i32::from(other[channel]);
        total += WEIGHTS[channel] * apart * apart;
    }
    total
}

/// Slots of the table colours are counted in, and the most of them used
/// before colours are counted together with their neighbours.
const COUNT_SLOTS: usize = 1 << 16;
const MOST_CELLS: usize = 1 << 15;

/// The pixels counted in a cell: the sums of their channels, and how many.
#[derive(Clone, Copy, Default)]
struct Cell {
    /// The cell's colour and 1 more, so that 0 is an empty slot.
    key: u32,
    count: u32,
    sums: [u64; 3],
}

/// A cell's colours: their mean, and how many pixels.
#[derive(Clone, Copy)]
struct Sample {
    color: [f32; 3],
    count: f32,
}

/// Counts a frame's colours and chooses palettes for them.
pub(super) struct Quantizer {
    cells: Vec<Cell>,
    used: Vec<u32>,
    /// How many low bits of each channel are left out of a cell's colour.
    shift: u32,
    last: (u32, usize),
}

/// A run of the samples and what is known of it.
struct Box3 {
    start: usize,
    end: usize,
    /// The weighted squared error of giving all of it one colour.
    error: f32,
    axis: usize,
    mean: [f32; 3],
}

fn describe(samples: &[Sample], start: usize, end: usize) -> Box3 {
    let mut count = 0.0f64;
    let mut sums = [0.0f64; 3];
    let mut squares = [0.0f64; 3];
    for sample in &samples[start..end] {
        let weight = f64::from(sample.count);
        count += weight;
        for channel in 0..3 {
            let value = f64::from(sample.color[channel]);
            sums[channel] += weight * value;
            squares[channel] += weight * value * value;
        }
    }
    let count = count.max(1.0);
    let mut error = 0.0;
    let mut widest = -1.0;
    let mut axis = 0;
    let mut mean = [0.0; 3];
    for channel in 0..3 {
        mean[channel] = (sums[channel] / count) as f32;
        let spread = f64::from(WEIGHTS[channel])
            * (squares[channel] - sums[channel] * sums[channel] / count).max(0.0);
        error += spread;
        if spread > widest {
            widest = spread;
            axis = channel;
        }
    }
    Box3 {
        start,
        end,
        error: error as f32,
        axis,
        mean,
    }
}

impl Quantizer {
    pub(super) fn new() -> Quantizer {
        Quantizer {
            cells: Vec::new(),
            used: Vec::new(),
            shift: 0,
            last: (0, 0),
        }
    }

    /// Counts an opaque pixel.
    #[inline]
    pub(super) fn add(&mut self, color: u32) {
        if color != self.last.0 {
            self.last = (color, self.slot(color));
        }
        let [red, green, blue, _] = color.to_le_bytes();
        let cell = &mut self.cells[self.last.1];
        cell.count += 1;
        cell.sums[0] += u64::from(red);
        cell.sums[1] += u64::from(green);
        cell.sums[2] += u64::from(blue);
    }

    /// The slot a colour is counted in.
    fn slot(&mut self, color: u32) -> usize {
        if self.cells.is_empty() {
            self.cells = vec![Cell::default(); COUNT_SLOTS];
        }
        if self.used.len() >= MOST_CELLS {
            self.widen();
        }
        let mask = (0xff >> self.shift) << self.shift;
        let key = (color & (mask * 0x01_0101)) + 1;
        let mut slot = (key.wrapping_mul(0x9e37_79b1) >> 16) as usize;
        loop {
            let at = slot % COUNT_SLOTS;
            if self.cells[at].key == key {
                return at;
            }
            if self.cells[at].key == 0 {
                self.cells[at].key = key;
                self.used.push(at as u32);
                return at;
            }
            slot += 1;
        }
    }

    /// Makes the cells twice as wide each way, and puts what was counted in
    /// the new ones.
    #[cold]
    fn widen(&mut self) {
        while self.used.len() >= MOST_CELLS / 2 && self.shift < 7 {
            let held: Vec<Cell> = self
                .used
                .drain(..)
                .map(|slot| std::mem::take(&mut self.cells[slot as usize]))
                .collect();
            self.shift += 1;
            for cell in held {
                let slot = self.slot(cell.key - 1);
                let into = &mut self.cells[slot];
                into.count += cell.count;
                for channel in 0..3 {
                    into.sums[channel] += cell.sums[channel];
                }
            }
        }
    }

    /// A palette of at most `most` colours for the pixels counted, which
    /// are forgotten; `rounds` is how often k-means settles it.
    pub(super) fn palette(&mut self, most: usize, rounds: usize) -> Vec<Rgb> {
        let mut samples = Vec::with_capacity(self.used.len());
        for slot in self.used.drain(..) {
            let cell = std::mem::take(&mut self.cells[slot as usize]);
            let count = f64::from(cell.count);
            samples.push(Sample {
                color: cell.sums.map(|sum| (sum as f64 / count) as f32),
                count: cell.count as f32,
            });
        }
        self.shift = 0;
        self.last = (0, 0);
        let mut colors: Vec<[f32; 3]> = split(&mut samples, most)
            .iter()
            .map(|part| part.mean)
            .collect();
        for _ in 0..rounds {
            settle(&samples, &mut colors);
        }
        let mut palette: Vec<Rgb> = colors
            .iter()
            .map(|color| color.map(|value| value.round().clamp(0.0, 255.0) as u8))
            .collect();
        palette.sort_unstable();
        palette.dedup();
        palette
    }
}

/// Splits the samples into at most `most` boxes, the one with the most
/// error first, each where the two halves' errors add up to least.
fn split(samples: &mut [Sample], most: usize) -> Vec<Box3> {
    let mut boxes = vec![describe(samples, 0, samples.len())];
    while boxes.len() < most {
        let widest = boxes
            .iter()
            .enumerate()
            .filter(|(_, part)| part.end - part.start > 1)
            .max_by(|(_, one), (_, other)| one.error.total_cmp(&other.error));
        let Some((at, _)) = widest.filter(|(_, part)| part.error > 0.0) else {
            break;
        };
        let part = boxes.swap_remove(at);
        let axis = part.axis;
        let run = &mut samples[part.start..part.end];
        run.sort_unstable_by(|one, other| one.color[axis].total_cmp(&other.color[axis]));
        // The cut that leaves the least spread along the axis: the one with
        // the most between the means of its halves.
        let total: f64 = run.iter().map(|sample| f64::from(sample.count)).sum();
        let whole: f64 = run
            .iter()
            .map(|sample| f64::from(sample.count) * f64::from(sample.color[axis]))
            .sum();
        let (mut count, mut sum) = (0.0f64, 0.0f64);
        let (mut best, mut cut) = (-1.0f64, 1);
        for (index, sample) in run.iter().enumerate().take(run.len() - 1) {
            count += f64::from(sample.count);
            sum += f64::from(sample.count) * f64::from(sample.color[axis]);
            let rest = whole - sum;
            let between = sum * sum / count + rest * rest / (total - count).max(1.0);
            if between > best {
                best = between;
                cut = index + 1;
            }
        }
        let middle = part.start + cut;
        boxes.push(describe(samples, part.start, middle));
        boxes.push(describe(samples, middle, part.end));
    }
    boxes
}

/// One round of k-means: each sample goes to its nearest colour, and each
/// colour to the mean of its samples.
fn settle(samples: &[Sample], colors: &mut [[f32; 3]]) {
    let palette: Vec<Rgb> = colors
        .iter()
        .map(|color| color.map(|value| value.round().clamp(0.0, 255.0) as u8))
        .collect();
    let mut nearest = Nearest::new(&palette);
    let mut sums = vec![[0.0f32; 4]; colors.len()];
    for sample in samples {
        let color = sample.color.map(|value| value.round() as i32);
        let sum = &mut sums[nearest.index(color)];
        for channel in 0..3 {
            sum[channel] += sample.count * sample.color[channel];
        }
        sum[3] += sample.count;
    }
    for (color, sum) in colors.iter_mut().zip(&sums) {
        if sum[3] > 0.0 {
            *color = [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3]];
        }
    }
}

/// Bits of a channel that tell the search's cells apart.
const SEARCH_BITS: u32 = 4;
const SEARCH_SIDE: i32 = 1 << (8 - SEARCH_BITS);

/// Finds the nearest colour of a palette, exactly: for each cell of colour
/// space met, the few colours that can be nearest to anything in it are
/// listed once.
pub(super) struct Nearest<'a> {
    palette: &'a [Rgb],
    /// Where each cell's list is in `lists` and how long, a length of 0
    /// until it is made.
    cells: Vec<(u32, u16)>,
    lists: Vec<(u8, Rgb)>,
}

impl<'a> Nearest<'a> {
    pub(super) fn new(palette: &'a [Rgb]) -> Nearest<'a> {
        Nearest {
            palette,
            cells: vec![(0, 0); 1 << (3 * SEARCH_BITS)],
            lists: Vec::new(),
        }
    }

    /// The index of the colour nearest to `color`, each channel 0 to 255.
    #[inline]
    pub(super) fn index(&mut self, color: [i32; 3]) -> usize {
        let shift = 8 - SEARCH_BITS;
        let [red, green, blue] = color.map(|value| (value >> shift) as usize);
        let cell = ((red << (2 * SEARCH_BITS)) | (green << SEARCH_BITS) | blue) % self.cells.len();
        if self.cells[cell].1 == 0 {
            self.list(cell);
        }
        let (start, length) = self.cells[cell];
        let start = start as usize;
        let list = &self.lists[start..start + usize::from(length)];
        let mut least = i32::MAX;
        let mut index = 0;
        for (candidate, entry) in list {
            let apart = distance(color, *entry);
            if apart < least {
                least = apart;
                index = usize::from(*candidate);
            }
        }
        index
    }

    /// Lists the colours that may be nearest to something in `cell`: those
    /// no farther at their nearest than some colour is at its farthest.
    #[inline(never)]
    fn list(&mut self, cell: usize) {
        let mask = (1 << SEARCH_BITS) - 1;
        let low = [cell >> (2 * SEARCH_BITS), cell >> SEARCH_BITS, cell]
            .map(|value| (value & mask) as i32 * SEARCH_SIDE);
        let mut reach = i32::MAX;
        let mut nearest = [0i32; 256];
        for (near, color) in nearest.iter_mut().zip(self.palette) {
            let mut far = 0;
            for channel in 0..3 {
                let value = i32::from(color[channel]);
                let high = low[channel] + SEARCH_SIDE - 1;
                let outside = (low[channel] - value).max(value - high).max(0);
                let farthest = (value - low[channel]).abs().max((high - value).abs());
                *near += WEIGHTS[channel] * outside * outside;
                far += WEIGHTS[channel] * farthest * farthest;
            }
            reach = reach.min(far);
        }
        let start = self.lists.len();
        for (index, color) in self.palette.iter().enumerate().take(256) {
            if nearest[index] <= reach {
                self.lists.push((index as u8, *color));
            }
        }
        self.cells[cell] = (start as u32, (self.lists.len() - start) as u16);
    }
}

/// The eight by eight Bayer matrix.
const BAYER: [[i32; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// Sets rows of pixels in a palette, top to bottom.
pub(super) struct Mapper<'a> {
    nearest: Nearest<'a>,
    palette: &'a [Rgb],
    dither: Dither,
    /// How much of an error is handed on, of 256.
    strength: i32,
    /// How far the ordered pattern reaches, about the space between two of
    /// the palette's colours.
    spread: i32,
    /// The error carried to this row and to the next, sixteenths, with a
    /// pixel's room on both sides.
    here: Vec<[i32; 3]>,
    below: Vec<[i32; 3]>,
}

impl<'a> Mapper<'a> {
    /// For rows of `width` pixels; `strength` is 0 to 256.
    pub(super) fn new(palette: &'a [Rgb], width: usize, dither: Dither, strength: i32) -> Self {
        let room = if dither == Dither::Diffusion {
            width + 2
        } else {
            0
        };
        Mapper {
            nearest: Nearest::new(palette),
            palette,
            dither,
            strength,
            spread: spacing(palette) * strength / 256,
            here: vec![[0; 3]; room],
            below: vec![[0; 3]; room],
        }
    }

    /// Writes the index of each pixel of `row` that `is_drawn`; the others
    /// are left alone and end any error handed to them. `y` and `x` are the
    /// row's place on the canvas, so that the ordered pattern stays put.
    pub(super) fn row(
        &mut self,
        row: &[u32],
        is_drawn: impl Fn(usize) -> bool,
        (x, y): (usize, usize),
        indexes: &mut [u8],
    ) {
        match self.dither {
            Dither::None => {
                for (at, (pixel, index)) in row.iter().zip(indexes).enumerate() {
                    if is_drawn(at) {
                        *index = self.nearest.index(channels(*pixel)) as u8;
                    }
                }
            }
            Dither::Ordered => {
                let pattern = &BAYER[y % 8];
                for (at, (pixel, index)) in row.iter().zip(indexes).enumerate() {
                    if is_drawn(at) {
                        let lift = (2 * pattern[(x + at) % 8] - 63) * self.spread / 128;
                        let color = channels(*pixel).map(|value| (value + lift).clamp(0, 255));
                        *index = self.nearest.index(color) as u8;
                    }
                }
            }
            Dither::Diffusion => self.diffuse(row, is_drawn, y % 2 == 1, indexes),
        }
    }

    fn diffuse(
        &mut self,
        row: &[u32],
        is_drawn: impl Fn(usize) -> bool,
        is_backwards: bool,
        indexes: &mut [u8],
    ) {
        std::mem::swap(&mut self.here, &mut self.below);
        self.below.fill([0; 3]);
        let mut ahead = [0i32; 3];
        let width = row.len();
        for step in 0..width {
            // Every other row runs right to left, so that the error does
            // not drift to one side.
            let at = if is_backwards { width - 1 - step } else { step };
            if !is_drawn(at) {
                ahead = [0; 3];
                continue;
            }
            let carried = self.here[at + 1];
            let mut color = channels(row[at]);
            for channel in 0..3 {
                let error = (ahead[channel] + carried[channel]) * self.strength / 4096;
                color[channel] = (color[channel] + error).clamp(0, 255);
            }
            let index = self.nearest.index(color);
            indexes[at] = index as u8;
            let chosen = self.palette[index];
            let (before, after) = if is_backwards {
                (at + 2, at)
            } else {
                (at, at + 2)
            };
            for channel in 0..3 {
                let error = color[channel] - i32::from(chosen[channel]);
                ahead[channel] = error * 7;
                self.below[before][channel] += error * 3;
                self.below[at + 1][channel] += error * 5;
                self.below[after][channel] += error;
            }
        }
    }
}

#[inline]
fn channels(pixel: u32) -> [i32; 3] {
    let [red, green, blue, _] = pixel.to_le_bytes();
    [i32::from(red), i32::from(green), i32::from(blue)]
}

/// About how far a palette's colours lie from their nearest neighbours, a
/// channel.
fn spacing(palette: &[Rgb]) -> i32 {
    if palette.len() < 2 {
        return 0;
    }
    let mut total = 0.0f64;
    for (at, color) in palette.iter().enumerate() {
        let near = palette
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != at)
            .map(|(_, other)| distance(color.map(i32::from), *other))
            .min()
            .unwrap_or(0);
        total += f64::from(near).sqrt();
    }
    let weight = f64::from(WEIGHTS.iter().sum::<i32>()).sqrt();
    (total / palette.len() as f64 / weight).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(red: u8, green: u8, blue: u8) -> u32 {
        u32::from_le_bytes([red, green, blue, 255])
    }

    #[test]
    fn the_search_finds_what_trying_every_colour_finds() {
        let mut state = 3u32;
        let mut next = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as u8
        };
        let palette: Vec<Rgb> = (0..200).map(|_| [next(), next(), next()]).collect();
        let mut nearest = Nearest::new(&palette);
        for _ in 0..20_000 {
            let wanted = [next(), next(), next()].map(i32::from);
            let found = distance(wanted, palette[nearest.index(wanted)]);
            let least = palette.iter().map(|entry| distance(wanted, *entry)).min();
            assert_eq!(Some(found), least);
        }
    }

    #[test]
    fn a_palette_holds_the_few_colours_there_are() {
        let mut quantizer = Quantizer::new();
        for _ in 0..50 {
            quantizer.add(color(255, 0, 0));
            quantizer.add(color(0, 0, 255));
            quantizer.add(color(17, 130, 40));
        }
        let palette = quantizer.palette(255, 3);
        assert_eq!(palette, [[0, 0, 255], [17, 130, 40], [255, 0, 0]]);
        // What was counted is forgotten.
        quantizer.add(color(1, 2, 3));
        assert_eq!(quantizer.palette(255, 3), [[1, 2, 3]]);
    }

    #[test]
    fn diffusion_keeps_the_mean_of_a_flat_colour() {
        let palette = [[0, 0, 0], [255, 255, 255]];
        let mut mapper = Mapper::new(&palette, 64, Dither::Diffusion, 256);
        let row = [color(64, 64, 64); 64];
        let mut white = 0;
        for y in 0..64 {
            let mut indexes = [0u8; 64];
            mapper.row(&row, |_| true, (0, y), &mut indexes);
            white += indexes.iter().filter(|index| **index == 1).count();
        }
        assert!((950..1100).contains(&white), "{white} of 4096");
    }
}
