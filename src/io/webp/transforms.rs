//! The transforms of a lossless WebP at `--effort max`: a predictor of the
//! format's fourteen for each tile, and what green tells of red and blue
//! (the cross-color transform), each chosen by what the residuals would
//! cost to write.

use super::dense::log2;
use super::writer::{Task, run_all};

/// How often each value of each channel is to be expected of a tile, by how
/// often the residuals of the whole picture have it: as counts, in
/// 1/`PART`, that the tile's own are added to.
struct Model(Vec<[u32; 256]>, u32);

/// Counts of the four channels, blue first.
type Channels = [[u32; 256]; 4];

const PART: u32 = 64;

/// How many values the picture's expectation weighs as much as.
fn weight() -> u32 {
    super::encode::knob("w", 24.0) as u32
}

impl Model {
    fn new(counts: &Channels) -> Model {
        let weight = u64::from(weight() * PART);
        let table = |counts: &[u32; 256]| {
            let total = counts.iter().map(|count| u64::from(*count)).sum::<u64>() * 4 + 256;
            counts.map(|count| ((u64::from(count) * 4 + 1) * weight / total) as u32 + 1)
        };
        Model(counts.iter().map(table).collect(), self::weight())
    }

    /// About what a tile's `values` of one channel cost, in bits. `counts` is all zeros, before and after.
    #[inline(always)]
    fn cost(
        &self,
        channel: usize,
        counts: &mut [u32; 256],
        values: impl Iterator<Item = u8> + Clone,
    ) -> f32 {
        let expected = &self.0[channel & 3];
        let mut total = 0u32;
        for value in values.clone() {
            counts[usize::from(value)] += 1;
            total += 1;
        }
        let mut said = 0.0;
        if total < 200 {
            // The same sum, value by value.
            for value in values.clone() {
                let value = usize::from(value);
                said += log2(counts[value] * PART + expected[value]);
            }
            for value in values {
                counts[usize::from(value)] = 0;
            }
        } else {
            for (count, expected) in counts.iter_mut().zip(expected) {
                if *count > 0 {
                    said += *count as f32 * log2(*count * PART + *expected);
                    *count = 0;
                }
            }
        }
        total as f32 * log2((total + self.1) * PART) - said
    }
}

fn count(pixels: &[u32]) -> Channels {
    let mut counts = [[0u32; 256]; 4];
    for pixel in pixels {
        for (counts, value) in counts.iter_mut().zip(pixel.to_le_bytes()) {
            counts[usize::from(value)] += 1;
        }
    }
    counts
}

fn bytes_of(pixels: &[u32], out: &mut [u8]) {
    for (cell, pixel) in out.chunks_exact_mut(4).zip(pixels) {
        cell.copy_from_slice(&pixel.to_le_bytes());
    }
}

#[inline(always)]
fn half(one: u8, other: u8) -> u8 {
    ((u16::from(one) + u16::from(other)) >> 1) as u8
}

/// The residuals of the bytes `start..end` of a row under `mode`. `above`
/// has one pixel more than the row: past its right end is the row's own
/// first pixel, as the format has it.
fn residuals(mode: u32, row: &[u8], above: &[u8], start: usize, end: usize, out: &mut [u8]) {
    let current = &row[start..end];
    let left = &row[start - 4..end - 4];
    let top = &above[start..end];
    let top_left = &above[start - 4..end - 4];
    let top_right = &above[start + 4..end + 4];
    let out = &mut out[..end - start];
    macro_rules! each {
        (|$left:ident, $top:ident, $top_left:ident, $top_right:ident| $guess:expr) => {{
            let around = left.iter().zip(top).zip(top_left).zip(top_right);
            for ((out, value), ((($left, $top), $top_left), $top_right)) in
                out.iter_mut().zip(current).zip(around)
            {
                let ($left, $top, $top_left, $top_right) = (*$left, *$top, *$top_left, *$top_right);
                let _ = ($left, $top, $top_left, $top_right);
                *out = value.wrapping_sub($guess);
            }
        }};
    }
    match mode {
        0 => {
            for (out, value) in out.chunks_exact_mut(4).zip(current.chunks_exact(4)) {
                out.copy_from_slice(value);
                out[3] = value[3].wrapping_sub(255);
            }
        }
        1 => each!(|l, t, tl, tr| l),
        2 => each!(|l, t, tl, tr| t),
        3 => each!(|l, t, tl, tr| tr),
        4 => each!(|l, t, tl, tr| tl),
        5 => each!(|l, t, tl, tr| half(half(l, tr), t)),
        6 => each!(|l, t, tl, tr| half(l, tl)),
        7 => each!(|l, t, tl, tr| half(l, t)),
        8 => each!(|l, t, tl, tr| half(tl, t)),
        9 => each!(|l, t, tl, tr| half(t, tr)),
        10 => each!(|l, t, tl, tr| half(half(l, tl), half(t, tr))),
        11 => {
            let around = left.chunks_exact(4).zip(top.chunks_exact(4));
            let around = around.zip(top_left.chunks_exact(4));
            let cells = out.chunks_exact_mut(4).zip(current.chunks_exact(4));
            for ((out, value), ((left, top), corner)) in cells.zip(around) {
                let mut difference = 0i32;
                for channel in 0..4 {
                    let corner = i32::from(corner[channel]);
                    difference += (i32::from(left[channel]) - corner).abs()
                        - (i32::from(top[channel]) - corner).abs();
                }
                let guess = if difference <= 0 { top } else { left };
                for channel in 0..4 {
                    out[channel] = value[channel].wrapping_sub(guess[channel]);
                }
            }
        }
        12 => {
            each!(|l, t, tl, tr| (i16::from(l) + i16::from(t) - i16::from(tl)).clamp(0, 255) as u8)
        }
        _ => each!(|l, t, tl, tr| {
            let mean = i16::from(half(l, t));
            (mean + (mean - i16::from(tl)) / 2).clamp(0, 255) as u8
        }),
    }
}

const MODES: u32 = 14;

/// Runs `work` on each row of tiles on up to `threads` threads.
fn each_band<T: Send>(items: Vec<T>, threads: usize, work: impl Fn(usize, T) + Sync) {
    let share = items.len().div_ceil(threads.max(1)).max(1);
    let mut items = items.into_iter().enumerate();
    let mut tasks: Vec<Task> = Vec::new();
    loop {
        let own: Vec<(usize, T)> = items.by_ref().take(share).collect();
        if own.is_empty() {
            break;
        }
        let work = &work;
        tasks.push(Box::new(move || {
            for (index, item) in own {
                work(index, item);
            }
        }));
    }
    run_all(tasks);
}

/// Replaces the pixels with their residuals under the best predictor of
/// each tile of `1 << bits` pixels a side; returns the tiles' predictors as
/// the image that tells them.
pub(super) fn predict(pixels: &mut [u32], width: usize, bits: u32, threads: usize) -> Vec<u32> {
    let height = pixels.len() / width;
    let size = 1usize << bits;
    let wide = width.div_ceil(size);
    let mut modes = vec![12u32; wide * height.div_ceil(size)];
    let source = pixels.to_vec();
    apply(&source, pixels, width, bits, &modes, threads);
    for _ in 0..super::encode::knob("pp", 2.0) as usize {
        let model = Model::new(&count(pixels));
        let rows: Vec<&mut [u32]> = modes.chunks_mut(wide).collect();
        each_band(rows, threads, |tile_row, modes| {
            choose(&source, width, height, tile_row, size, &model, modes);
        });
        apply(&source, pixels, width, bits, &modes, threads);
    }
    modes.iter().map(|mode| 0xff00_0000 | (mode << 8)).collect()
}

/// The best predictor of each tile of a row of them.
fn choose(
    source: &[u32],
    width: usize,
    height: usize,
    tile_row: usize,
    size: usize,
    model: &Model,
    modes: &mut [u32],
) {
    let mut counts = [0u32; 256];
    let line = width * 4;
    let first = (tile_row * size).max(1);
    let last = ((tile_row + 1) * size).min(height);
    if first >= last {
        return;
    }
    // The rows, and each one's row above with the pixel past its end.
    let mut rows = vec![0u8; line * (last - first)];
    let mut aboves = vec![0u8; (line + 4) * (last - first)];
    bytes_of(&source[first * width..last * width], &mut rows);
    for (y, above) in (first..last).zip(aboves.chunks_exact_mut(line + 4)) {
        bytes_of(&source[(y - 1) * width..y * width + 1], above);
    }
    let mut out = vec![0u8; size * size * 4];
    let mut before = 12;
    for (tile, chosen) in modes.iter_mut().enumerate() {
        let start = (tile * size).max(1) * 4;
        let end = ((tile + 1) * size).min(width) * 4;
        if start >= end {
            continue;
        }
        let mut best = (f32::MAX, 0);
        for mode in 0..MODES {
            let lines = rows.chunks_exact(line).zip(aboves.chunks_exact(line + 4));
            let mut filled = 0;
            for ((row, above), out) in lines.zip(out.chunks_exact_mut(end - start)) {
                residuals(mode, row, above, start, end, out);
                filled += end - start;
            }
            let out = &out[..filled];
            // Another predictor than the tile's before it costs bits too.
            let mut cost = if mode == before { 0.0 } else { 3.0 };
            for channel in 0..4 {
                let values = out[channel..].iter().step_by(4).copied();
                cost += model.cost(channel, &mut counts, values);
            }
            if cost < best.0 {
                best = (cost, mode);
            }
        }
        *chosen = best.1;
        before = best.1;
    }
}

fn subtract(one: u32, other: u32) -> u32 {
    let (one, other) = (one.to_le_bytes(), other.to_le_bytes());
    u32::from_le_bytes(std::array::from_fn(|at| one[at].wrapping_sub(other[at])))
}

fn apply(
    source: &[u32],
    target: &mut [u32],
    width: usize,
    bits: u32,
    modes: &[u32],
    threads: usize,
) {
    let size = 1usize << bits;
    let wide = width.div_ceil(size);
    let bands: Vec<&mut [u32]> = target.chunks_mut(width * size).collect();
    each_band(bands, threads, |tile_row, target| {
        let modes = &modes[tile_row * wide..(tile_row + 1) * wide];
        let mut row = vec![0u8; width * 4];
        let mut above = vec![0u8; width * 4 + 4];
        let mut out = vec![0u8; size * 4];
        for (line, target) in target.chunks_exact_mut(width).enumerate() {
            let y = tile_row * size + line;
            let own = &source[y * width..(y + 1) * width];
            if y == 0 {
                target[0] = subtract(own[0], 0xff00_0000);
                for (target, pair) in target[1..].iter_mut().zip(own.windows(2)) {
                    *target = subtract(pair[1], pair[0]);
                }
                continue;
            }
            bytes_of(own, &mut row);
            bytes_of(&source[(y - 1) * width..y * width + 1], &mut above);
            target[0] = subtract(own[0], source[(y - 1) * width]);
            for (tile, mode) in modes.iter().enumerate() {
                let start = (tile * size).max(1);
                let end = ((tile + 1) * size).min(width);
                if start >= end {
                    continue;
                }
                residuals(*mode, &row, &above, start * 4, end * 4, &mut out);
                for (target, cell) in target[start..end].iter_mut().zip(out.chunks_exact(4)) {
                    *target = u32::from_le_bytes([cell[0], cell[1], cell[2], cell[3]]);
                }
            }
        }
    });
}

#[inline(always)]
fn told(multiplier: i32, value: u8) -> u8 {
    ((multiplier * i32::from(value as i8)) >> 5) as u8
}

/// Takes what green tells of red and blue, and red of blue, off the pixels
/// (residuals already), by multipliers for each tile; returns them as the
/// image that tells them, or nothing when they save too little.
pub(super) fn cross(
    pixels: &mut [u32],
    width: usize,
    bits: u32,
    threads: usize,
) -> Option<Vec<u32>> {
    let size = 1usize << bits;
    let wide = width.div_ceil(size);
    let high = (pixels.len() / width).div_ceil(size);
    let mut out = vec![0xff00_0000u32; wide * high];
    let source: &[u32] = pixels;
    let mut target = source.to_vec();
    for _ in 0..2 {
        let model = Model::new(&count(&target));
        let bands: Vec<(&mut [u32], &mut [u32])> = target
            .chunks_mut(width * size)
            .zip(out.chunks_mut(wide))
            .collect();
        each_band(bands, threads, |tile_row, (target, out)| {
            let start = tile_row * size * width;
            let own = &source[start..start + target.len()];
            let mut tile_pixels = Vec::with_capacity(size * size);
            let mut before = [0i32; 3];
            for (tile, element) in out.iter_mut().enumerate() {
                let (left, right) = (tile * size, ((tile + 1) * size).min(width));
                tile_pixels.clear();
                for line in own.chunks_exact(width) {
                    tile_pixels.extend_from_slice(&line[left..right]);
                }
                let best = multipliers(&tile_pixels, &model, before);
                before = best;
                let [to_red, to_blue, red_to_blue] = best;
                *element = 0xff00_0000
                    | (u32::from(red_to_blue as u8) << 16)
                    | (u32::from(to_blue as u8) << 8)
                    | u32::from(to_red as u8);
                let lines = target.chunks_exact_mut(width).zip(own.chunks_exact(width));
                for (target, own) in lines {
                    for (target, pixel) in target[left..right].iter_mut().zip(&own[left..right]) {
                        let [blue, green, red, alpha] = pixel.to_le_bytes();
                        let new_red = red.wrapping_sub(told(to_red, green));
                        let new_blue = blue
                            .wrapping_sub(told(to_blue, green))
                            .wrapping_sub(told(red_to_blue, red));
                        *target = u32::from_le_bytes([new_blue, green, new_red, alpha]);
                    }
                }
            }
        });
    }
    if out.iter().all(|element| *element == 0xff00_0000) {
        return None;
    }
    pixels.copy_from_slice(&target);
    Some(out)
}

/// The multipliers of a tile that make its red and blue the cheapest:
/// green to red, green to blue, red to blue.
fn multipliers(pixels: &[u32], model: &Model, before: [i32; 3]) -> [i32; 3] {
    /// What telling multipliers that are neither zero nor the last tile's
    /// costs, in bits.
    const TOLD: f32 = 4.0;
    let counts = std::cell::RefCell::new([0u32; 256]);
    let extra = |value: i32, before: i32| {
        if value == 0 || value == before {
            0.0
        } else {
            TOLD
        }
    };
    let red_cost = |to_red: i32| -> f32 {
        let values = pixels.iter().map(|pixel| {
            let [_, green, red, _] = pixel.to_le_bytes();
            red.wrapping_sub(told(to_red, green))
        });
        model.cost(2, &mut counts.borrow_mut(), values) + extra(to_red, before[0])
    };
    let blue_cost = |to_blue: i32, red_to_blue: i32| -> f32 {
        let values = pixels.iter().map(|pixel| {
            let [blue, green, red, _] = pixel.to_le_bytes();
            blue.wrapping_sub(told(to_blue, green))
                .wrapping_sub(told(red_to_blue, red))
        });
        model.cost(0, &mut counts.borrow_mut(), values)
            + extra(to_blue, before[1])
            + extra(red_to_blue, before[2])
    };
    let mut best = (red_cost(0), 0);
    if before[0] != 0 {
        let cost = red_cost(before[0]);
        if cost < best.0 {
            best = (cost, before[0]);
        }
    }
    for step in [16, 8, 4, 2, 1] {
        for value in [best.1 - step, best.1 + step] {
            let cost = red_cost(value.clamp(-128, 127));
            if cost < best.0 {
                best = (cost, value.clamp(-128, 127));
            }
        }
    }
    let mut pair = (blue_cost(0, 0), 0, 0);
    if before[1] != 0 || before[2] != 0 {
        let cost = blue_cost(before[1], before[2]);
        if cost < pair.0 {
            pair = (cost, before[1], before[2]);
        }
    }
    for step in [16, 8, 4, 2, 1] {
        let (_, one, other) = pair;
        for (one, other) in [
            (one - step, other),
            (one + step, other),
            (one, other - step),
            (one, other + step),
            (one - step, other + step),
            (one + step, other - step),
        ] {
            let (one, other) = (one.clamp(-128, 127), other.clamp(-128, 127));
            let cost = blue_cost(one, other);
            if cost < pair.0 {
                pair = (cost, one, other);
            }
        }
    }
    [best.1, pair.1, pair.2]
}
