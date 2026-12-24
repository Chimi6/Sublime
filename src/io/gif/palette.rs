//! The colours of a GIF frame that has more than 256: a palette chosen for
//! it, and its pixels set in that, dithered or not.
//!
//! The palette starts from the frame's colours, counted one by one or, past
//! some 30,000 of them, in cells of like ones; they are split again and again across the box of colours with the
//! most error in it (Heckbert's median cut with Wu's choice of box and
//! plane), and is then settled by a few rounds of k-means. Distances weigh
//! green over red over blue, as the eye does.

use crate::format::Dither;
use crate::image::planner::ColorSet;

pub(super) type Rgb = [u8; 3];

/// What a channel's difference counts for, red, green and blue.
const WEIGHTS: [i32; 3] = [3, 6, 2];

#[inline]
pub(super) fn distance(one: [i32; 3], other: Rgb) -> i32 {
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
    count: u64,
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
            let count = cell.count as f64;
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
        // Sorted as words, the sort every list of numbers shares.
        let mut palette: Vec<u32> = colors
            .iter()
            .map(|color| color.map(|value| value.round().clamp(0.0, 255.0) as u8))
            .map(|[red, green, blue]| u32::from_be_bytes([0, red, green, blue]))
            .collect();
        palette.sort_unstable();
        palette.dedup();
        palette
            .into_iter()
            .map(|color| {
                let [_, red, green, blue] = color.to_be_bytes();
                [red, green, blue]
            })
            .collect()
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
    let mut nearest = Nearest::new(numbered(&palette));
    let mut sums = vec![[0.0f32; 4]; colors.len()];
    for sample in samples {
        let color = sample.color.map(|value| value.round() as i32);
        let sum = &mut sums[usize::from(nearest.find(color).0)];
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

/// Colours with their places as their indexes.
pub(super) fn numbered(palette: &[Rgb]) -> Vec<(u8, Rgb)> {
    (0u8..=255).zip(palette.iter().copied()).collect()
}

/// Bits of a channel that tell the search's cells apart.
const SEARCH_BITS: u32 = 4;
const SEARCH_SIDE: i32 = 1 << (8 - SEARCH_BITS);

/// Finds the nearest colour of a palette, exactly: for each cell of colour
/// space met, the few colours that can be nearest to anything in it are
/// listed once.
pub(super) struct Nearest {
    /// The colours, each with its index in the table they are written in.
    palette: Vec<(u8, Rgb)>,
    /// Where each cell's list is in `lists` and how long, a length of 0
    /// until it is made.
    cells: Vec<(u32, u16)>,
    lists: Vec<(u8, Rgb)>,
}

impl Nearest {
    /// `palette` has a colour at least.
    pub(super) fn new(palette: Vec<(u8, Rgb)>) -> Nearest {
        Nearest {
            palette,
            cells: vec![(0, 0); 1 << (3 * SEARCH_BITS)],
            lists: Vec::new(),
        }
    }

    /// The colour nearest to `color`, each channel 0 to 255, and its index.
    #[inline]
    pub(super) fn find(&mut self, color: [i32; 3]) -> (u8, Rgb) {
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
        let mut found = (0, [0; 3]);
        for candidate in list {
            let apart = distance(color, candidate.1);
            if apart < least {
                least = apart;
                found = *candidate;
            }
        }
        found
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
        for (near, (_, color)) in nearest.iter_mut().zip(&self.palette) {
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
        for (near, entry) in nearest.iter().zip(&self.palette) {
            if *near <= reach {
                self.lists.push(*entry);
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

/// A row of the frame to set in a palette.
pub(super) struct Line<'r> {
    /// The pixels without the frame and with it, as the source has them.
    pub(super) before: &'r [u32],
    pub(super) after: &'r [u32],
    /// What the viewer sees there without it, zero where nothing.
    pub(super) shown: &'r [u32],
    /// Where the row starts on the canvas, so that the ordered pattern and
    /// the direction of the diffusion stay put.
    pub(super) x: usize,
    pub(super) y: usize,
}

/// Sets rows of pixels in a palette, top to bottom.
pub(super) struct Mapper {
    nearest: Nearest,
    /// For each cell of four levels a channel, 1 more than the index of the
    /// colour nearest to its middle, zero until it is looked for, with
    /// `HAS_OWN` where a colour of the palette lies in the cell. None are
    /// kept when every pixel is to have its very nearest.
    cache: Vec<u16>,
    /// The colours by index.
    colors: [Rgb; 256],
    /// The palette's colours, for a pixel that is one of them.
    own: ColorSet,
    dither: Dither,
    /// How much of an error is handed on, of 256.
    strength: i32,
    /// How far the ordered pattern reaches, about the space between two of
    /// the palette's colours.
    spread: i32,
    /// How much farther than the nearest colour what is shown may be from a
    /// pixel and still be left there (`distance`).
    tolerance: i32,
    /// The error carried to this row and to the next, sixteenths, with a
    /// pixel's room on both sides.
    here: Vec<[i32; 3]>,
    below: Vec<[i32; 3]>,
}

/// In `Mapper::cache`: a colour of the palette lies in this cell.
const HAS_OWN: u16 = 1 << 15;

/// A colour as the planner's canvases hold it.
#[inline]
fn word_of([red, green, blue]: Rgb) -> u32 {
    u32::from_le_bytes([red, green, blue, 255])
}

/// The place in `Mapper::cache` of a colour's cell.
#[inline]
fn cell_of(color: [i32; 3]) -> usize {
    let [red, green, blue] = color.map(|value| (value >> 2) as usize);
    (red << 12) | (green << 6) | blue
}

/// A pixel left as it is shown, in the place of an index.
pub(super) const LEFT: u16 = 256;

impl Mapper {
    /// `strength` is 0 to 256; `tolerance` a distance a channel.
    pub(super) fn new(
        palette: Vec<(u8, Rgb)>,
        dither: Dither,
        strength: i32,
        tolerance: f32,
        is_exact: bool,
    ) -> Mapper {
        let weights: i32 = WEIGHTS.iter().sum();
        let mut colors = [[0; 3]; 256];
        let mut own = ColorSet::new();
        let mut cache = vec![0; if is_exact { 0 } else { 1 << 18 }];
        for (index, color) in &palette {
            colors[usize::from(*index)] = *color;
            own.place(word_of(*color), *index);
            if let Some(cell) = cache.get_mut(cell_of(color.map(i32::from))) {
                *cell = HAS_OWN;
            }
        }
        Mapper {
            spread: spacing(&palette) * strength / 256,
            nearest: Nearest::new(palette),
            cache,
            colors,
            own,
            dither,
            strength,
            tolerance: (tolerance * tolerance * weights as f32) as i32,
            here: Vec::new(),
            below: Vec::new(),
        }
    }

    /// The colour for `color`, which is `pixel` and the error handed to it:
    /// itself if it is the pixel's own and the palette has it, else the
    /// nearest to the middle of its cell.
    #[inline]
    fn find(&mut self, color: [i32; 3], pixel: u32) -> (u8, Rgb) {
        let cell = cell_of(color);
        let Some(mut known) = self.cache.get(cell).copied() else {
            return self.nearest.find(color);
        };
        if known & HAS_OWN != 0
            && let color = color.map(|value| value as u8)
            && word_of(color) == pixel
            && let Some(index) = self.own.index(pixel)
        {
            return (index, color);
        }
        if known & !HAS_OWN == 0 {
            let (index, _) = self.nearest.find(color.map(|value| (value & !3) + 2));
            known |= u16::from(index) + 1;
            self.cache[cell] = known;
        }
        let index = ((known & !HAS_OWN) - 1) as u8;
        (index, self.colors[usize::from(index)])
    }

    /// Makes ready for the rows of a rectangle `width` pixels wide.
    pub(super) fn start(&mut self, width: usize) {
        self.here.clear();
        self.below.clear();
        if self.dither == Dither::Diffusion {
            self.here.resize(width + 2, [0; 3]);
            self.below.resize(width + 2, [0; 3]);
        }
    }

    /// Writes the index of each pixel that the frame draws, and `LEFT` for
    /// the others: those it does not change, and those that already show as
    /// good a colour.
    pub(super) fn row(&mut self, line: &Line<'_>, indexes: &mut [u16]) {
        let width = line.after.len();
        let diffuses = self.dither == Dither::Diffusion;
        if diffuses {
            std::mem::swap(&mut self.here, &mut self.below);
            self.below.fill([0; 3]);
        }
        // Every other row runs right to left, so that the error does not
        // drift to one side.
        let is_backwards = diffuses && line.y % 2 == 1;
        let pattern = &BAYER[line.y % 8];
        let mut ahead = [0i32; 3];
        for step in 0..width {
            let at = if is_backwards { width - 1 - step } else { step };
            let pixel = line.after[at];
            if pixel == 0 || pixel == line.before[at] {
                indexes[at] = LEFT;
                ahead = [0; 3];
                continue;
            }
            let mut color = channels(pixel);
            match self.dither {
                Dither::None => {}
                Dither::Ordered => {
                    let lift = (2 * pattern[(line.x + at) % 8] - 63) * self.spread / 128;
                    color = color.map(|value| (value + lift).clamp(0, 255));
                }
                Dither::Diffusion => {
                    let carried = self.here[at + 1];
                    for channel in 0..3 {
                        let error = ahead[channel] + carried[channel];
                        let error = error * self.strength / 4096;
                        color[channel] = (color[channel] + error).clamp(0, 255);
                    }
                }
            }
            let (index, mut chosen) = self.find(color, pixel);
            indexes[at] = u16::from(index);
            let shown = line.shown[at];
            if shown != 0 {
                let [red, green, blue, _] = shown.to_le_bytes();
                let shown = [red, green, blue];
                if distance(color, shown) <= distance(color, chosen) + self.tolerance {
                    indexes[at] = LEFT;
                    chosen = shown;
                }
            }
            if !diffuses {
                continue;
            }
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
pub(super) fn channels(pixel: u32) -> [i32; 3] {
    let [red, green, blue, _] = pixel.to_le_bytes();
    [i32::from(red), i32::from(green), i32::from(blue)]
}

/// About how far a palette's colours lie from their nearest neighbours, a
/// channel.
fn spacing(palette: &[(u8, Rgb)]) -> i32 {
    if palette.len() < 2 {
        return 0;
    }
    let mut total = 0.0f64;
    for (index, color) in palette {
        let near = palette
            .iter()
            .filter(|(other, _)| other != index)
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
        let mut nearest = Nearest::new(numbered(&palette));
        for _ in 0..20_000 {
            let wanted = [next(), next(), next()].map(i32::from);
            let found = distance(wanted, nearest.find(wanted).1);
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
        let mut mapper = Mapper::new(numbered(&palette), Dither::Diffusion, 256, 0.0, false);
        mapper.start(64);
        let row = [color(64, 64, 64); 64];
        let mut white = 0;
        for y in 0..64 {
            let mut indexes = [0u16; 64];
            let line = Line {
                before: &[0; 64],
                after: &row,
                shown: &[0; 64],
                x: 0,
                y,
            };
            mapper.row(&line, &mut indexes);
            white += indexes.iter().filter(|index| **index == 1).count();
        }
        assert!((950..1100).contains(&white), "{white} of 4096");
    }
}
