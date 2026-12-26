//! Encodes a lossy WebP picture: one VP8 key frame (RFC 6386), its
//! macroblocks predicted, transformed and quantized as costs the least for
//! what it loses, in rows on every thread there is, each a little behind
//! the row above it. The bytes are the same for any number of threads.

mod alpha;
mod analysis;
mod bits;
mod dsp;
mod planes;
mod quant;
mod search;
mod tokens;
mod yuv;

use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::tables::{AC_QUANT, COEFF_PROBS, COEFF_UPDATE_PROBS};
use super::writer::{Task, run_all};
use crate::format::Effort;
use bits::BoolEncoder;
pub(crate) use planes::Planes;
use quant::{ChromaShift, Segment};
use search::{Edge, Picture, Row, Search, Shared};
use tokens::{BitCosts, Costs, Counts, Modes};

/// Macroblocks a row goes on before it tells the row below.
const STRIDE: usize = 8;

/// A row's last samples, told to the row below a stretch at a time.
type Told = Vec<OnceLock<[Edge; STRIDE]>>;

/// Codes the rows of a picture, each waiting for what it needs of the row
/// above.
fn code_rows<'a>(shared: &'a Shared<'a>, threads: usize) -> Vec<Row<'a>> {
    let (wide, high) = (shared.picture.wide, shared.picture.high);
    let stretches = wide.div_ceil(STRIDE);
    let told: Vec<Told> = (0..high)
        .map(|_| (0..stretches).map(|_| OnceLock::new()).collect())
        .collect();
    let done: Vec<OnceLock<Row<'a>>> = (0..high).map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    let work = || {
        loop {
            // Rows are taken in order, so the one above is always being
            // worked on or done.
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= high {
                break;
            }
            let mut row = Row::new(shared, index);
            let mut heard = 0;
            let mut edges = [Edge::NONE; STRIDE];
            for column in 0..wide {
                // The macroblock above to the right is needed too.
                let needed = (column + 1).min(wide - 1) / STRIDE + 1;
                while index > 0 && heard < needed {
                    let stretch = wait(&told[index - 1][heard]);
                    let start = heard * STRIDE;
                    let length = STRIDE.min(wide - start);
                    row.above[start..start + length].copy_from_slice(&stretch[..length]);
                    heard += 1;
                }
                edges[column % STRIDE] = row.code(column);
                if column % STRIDE == STRIDE - 1 || column + 1 == wide {
                    let _ = told[index][column / STRIDE].set(edges);
                }
            }
            let _ = done[index].set(row);
        }
    };
    if threads <= 1 || crate::threads::NONE {
        work();
    } else {
        std::thread::scope(|scope| {
            for _ in 1..threads.min(high) {
                scope.spawn(work);
            }
            work();
        });
    }
    done.into_iter().filter_map(OnceLock::into_inner).collect()
}

fn wait<T>(cell: &OnceLock<T>) -> &T {
    let mut tries = 0u32;
    loop {
        if let Some(value) = cell.get() {
            return value;
        }
        tries += 1;
        if tries < 200 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
        }
    }
}

/// The cube root of a value from 0 to 1, by Newton's steps: the same on
/// every machine, which a library's is not.
fn cube_root(value: f64) -> f64 {
    if value <= 0.0 {
        return 0.0;
    }
    let mut root = 1.0f64;
    for _ in 0..40 {
        root -= (root * root * root - value) / (3.0 * root * root);
    }
    root
}

/// The quantizer's index for a quality from 1 to 100, as libwebp has it,
/// so that a number means what people know it to mean: the step falls with
/// the cube root of a scale that bends at 75.
fn quantizer(quality: u8) -> f64 {
    let quality = f64::from(quality.min(100)) / 100.0;
    let scale = if quality < 0.75 {
        quality * 2.0 / 3.0
    } else {
        2.0 * quality - 1.0
    };
    127.0 * (1.0 - cube_root(scale))
}

/// The index whose AC step is nearest to `step`.
fn index_of_step(step: f64) -> i32 {
    let mut best = (f64::MAX, 0);
    for (index, value) in AC_QUANT.iter().enumerate() {
        let distance = (f64::from(*value) - step).abs();
        if distance < best.0 {
            best = (distance, index as i32);
        }
    }
    best.1
}

/// How much is tried at an effort, and how often the whole picture is coded:
/// the second time the costs of its tokens are its own.
fn search_for(effort: Effort) -> (Search, usize) {
    let search = Search {
        whole: 1,
        split: 2,
        chroma: 2,
        whole_enough: 20,
        whole_reach: 4,
        trellis: false,
        trellis_all: false,
        trellis_chroma: false,
        most_split_bits: u32::MAX,
        is_plain: false,
    };
    match effort {
        Effort::Fast => (search, 1),
        Effort::Balanced => (
            Search {
                whole: 2,
                split: 3,
                trellis: true,
                ..search
            },
            1,
        ),
        Effort::Max => (
            Search {
                whole: 4,
                split: 4,
                chroma: 4,
                whole_enough: 0,
                whole_reach: 1000,
                trellis: true,
                trellis_all: true,
                trellis_chroma: true,
                ..search
            },
            2,
        ),
    }
}

/// How much more, as a power of two, the step grows for each doubling of a
/// macroblock's detail.
const SEGMENT_STRENGTH: f64 = 0.19;

/// Chroma's DC is coded finer than the rest: a tint is seen over an area.
const CHROMA_SHIFT: ChromaShift = ChromaShift { dc: -6, ac: 0 };

/// How far the loop filter spares edges that are sharp, 0 to 7.
const FILTER_SHARPNESS: u32 = 0;

/// The loop filter's level as a share of the step, and how much more of it
/// a segment has for a step finer than the picture's.
const FILTER_STRENGTH: f64 = 0.45;
const FILTER_TILT: f64 = 0.5;
/// What it has besides for each step the picture's is above this one.
const COARSE_STEP: f64 = 28.0;
const FILTER_COARSE: f64 = 0.5;

/// The length of the first partition is told in this many bits.
const FIRST_BITS: u32 = 19;

/// The `VP8 ` chunk's data for a picture `width` by `height`, whose planes
/// `picture` holds in whole macroblocks.
fn encode(
    picture: &Picture,
    (width, height): (usize, usize),
    quality: u8,
    effort: Effort,
    threads: usize,
) -> io::Result<Vec<u8>> {
    let bits = BitCosts::new();
    let modes = Modes::new(&bits);
    let base = quantizer(quality);
    let base_step = {
        let index = base as usize;
        let low = f64::from(AC_QUANT[index.min(127)]);
        let high = f64::from(AC_QUANT[(index + 1).min(127)]);
        low + (high - low) * (base - index as f64)
    };
    let mut segmented = analysis::segments(picture, SEGMENT_STRENGTH);
    let shift = CHROMA_SHIFT;
    let (mut search, passes) = search_for(effort);
    let macroblocks = picture.wide * picture.high;
    // The modes go in the first partition, which holds half a megabyte: in
    // a picture of a hundred megapixels they may have to say less.
    for attempt in 0..3 {
        if attempt == 1 {
            let room = (8 << FIRST_BITS) / macroblocks * 256;
            search.most_split_bits = (room as u32 * 15 / 16).saturating_sub(9 * 256);
        } else if attempt == 2 {
            search.split = 0;
            search.is_plain = true;
            segmented = analysis::Segments::one();
        }
        let indexes: Vec<i32> = segmented
            .factors
            .iter()
            .map(|factor| index_of_step(base_step * factor))
            .collect();
        let filters = filter_levels(&indexes, base_step);
        let segments: Vec<Segment> = indexes
            .iter()
            .map(|index| Segment::new(*index, shift))
            .collect();
        let mut start = COEFF_PROBS;
        let mut coded = Vec::new();
        let mut counts = Counts::new();
        for _ in 0..passes {
            let costs = Costs::new(&bits, &start);
            let shared = Shared {
                picture,
                segments: &segments,
                map: &segmented.map,
                costs: &costs,
                modes: &modes.costs,
                bits: &bits,
                search,
            };
            counts = Counts::new();
            coded = code_rows(&shared, threads)
                .into_iter()
                .map(|row| {
                    counts.add(&row.counts);
                    (row.choices, row.tokens)
                })
                .collect::<Vec<CodedRow>>();
            start = counts.estimate(&COEFF_PROBS);
        }
        let probabilities = counts.probabilities(&bits);
        let first = first_partition(
            &coded,
            &modes,
            (&indexes, &filters),
            shift,
            &probabilities,
            macroblocks,
        );
        if first.len() < 1 << FIRST_BITS {
            return frame((width, height), &first, &coded, &probabilities, threads);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "the picture is too large for a lossy WebP",
    ))
}

/// The first partition: the header, then how each macroblock is predicted.
fn first_partition(
    rows: &[CodedRow],
    modes: &Modes,
    (indexes, filters): (&[i32], &[i32]),
    shift: ChromaShift,
    probabilities: &[u8; 1056],
    macroblocks: usize,
) -> Vec<u8> {
    let mut out = BoolEncoder::with_capacity(macroblocks * 4);
    out.put_flag(false);
    out.put_flag(false);
    let segment_probabilities = write_segments(&mut out, rows, indexes, filters);
    out.put_flag(false);
    out.put_value(filters[0] as u32, 6);
    out.put_value(FILTER_SHARPNESS, 3);
    out.put_flag(false);
    out.put_value(partition_bits(macroblocks), 2);
    out.put_value(indexes[0] as u32, 7);
    for value in [0, 0, 0, shift.dc, shift.ac] {
        out.put_optional_signed(value, 4);
    }
    out.put_flag(false);
    let updates = COEFF_PROBS.iter().zip(&COEFF_UPDATE_PROBS);
    for (probability, (default, update)) in probabilities.iter().zip(updates) {
        out.put(probability != default, *update);
        if probability != default {
            out.put_value(u32::from(*probability), 8);
        }
    }
    let choices = rows.iter().flat_map(|row| &row.0);
    let skipped = choices.filter(|choice| choice.skipped).count();
    let coded = (macroblocks - skipped) * 256 + macroblocks / 2;
    let skip_probability = (coded / macroblocks).clamp(1, 255) as u8;
    out.put_flag(true);
    out.put_value(u32::from(skip_probability), 8);
    let wide = rows.first().map_or(0, |row| row.0.len());
    let mut above = vec![[0u8; 4]; wide];
    for (choices, _) in rows {
        let mut left = [0u8; 4];
        for (choice, above) in choices.iter().zip(&mut above) {
            if let Some(probabilities) = &segment_probabilities {
                let segment = choice.segment;
                out.put(segment >= 2, probabilities[0]);
                let node = 1 + usize::from(segment >= 2);
                out.put(segment & 1 != 0, probabilities[node]);
            }
            out.put(choice.skipped, skip_probability);
            out.put(!choice.split, 145);
            if choice.split {
                for (at, mode) in choice.blocks.iter().enumerate() {
                    let (x, y) = (at % 4, at / 4);
                    modes.write(&mut out, *mode, above[x], left[y]);
                    above[x] = *mode;
                    left[y] = *mode;
                }
            } else {
                out.put(choice.luma >= 2, 156);
                let probability = if choice.luma >= 2 { 128 } else { 163 };
                out.put(choice.luma & 1 != 0, probability);
                *above = [choice.blocks[0]; 4];
                left = *above;
            }
            out.put(choice.chroma != 0, 142);
            if choice.chroma != 0 {
                out.put(choice.chroma != 1, 114);
                if choice.chroma != 1 {
                    out.put(choice.chroma == 3, 183);
                }
            }
        }
    }
    out.finish()
}

/// The whole frame, from the first partition and the rows' tokens.
fn frame(
    (width, height): (usize, usize),
    first: &[u8],
    rows: &[CodedRow],
    probabilities: &[u8; 1056],
    threads: usize,
) -> io::Result<Vec<u8>> {
    let macroblocks = rows.len() * width.div_ceil(16);
    let count = 1usize << partition_bits(macroblocks);
    let mut partitions = vec![Vec::new(); count];
    let mut tasks: Vec<Task> = Vec::new();
    for (index, partition) in partitions.iter_mut().enumerate() {
        tasks.push(Box::new(move || {
            let own = || rows.iter().skip(index).step_by(count);
            let tokens: usize = own().map(|(_, tokens)| tokens.len()).sum();
            let mut out = BoolEncoder::with_capacity(tokens / 6 + 16);
            for (_, tokens) in own() {
                tokens.write(&mut out, probabilities);
            }
            *partition = out.finish();
        }));
    }
    if threads <= 1 {
        tasks.into_iter().for_each(|task| task());
    } else {
        run_all(tasks);
    }
    let total: usize = partitions.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(10 + first.len() + 3 * count + total);
    // A key frame, shown, and the first partition's length.
    let tag = (1 << 4) | ((first.len() as u32) << 5);
    out.extend_from_slice(&tag.to_le_bytes()[..3]);
    out.extend_from_slice(&[0x9d, 0x01, 0x2a]);
    out.extend_from_slice(&(width as u16).to_le_bytes());
    out.extend_from_slice(&(height as u16).to_le_bytes());
    out.extend_from_slice(first);
    for partition in &partitions[..count - 1] {
        if partition.len() >= 1 << 24 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the picture is too large for a lossy WebP of this quality",
            ));
        }
        out.extend_from_slice(&(partition.len() as u32).to_le_bytes()[..3]);
    }
    for partition in &partitions {
        out.extend_from_slice(partition);
    }
    Ok(out)
}

/// How strongly the edges of blocks are smoothed in each segment: by the
/// picture's step and against the segment's own, since a segment with finer
/// steps is smooth, which is where edges are seen.
fn filter_levels(indexes: &[i32], base_step: f64) -> Vec<i32> {
    let level = |index: &i32| {
        let step = f64::from(AC_QUANT[(*index).clamp(0, 127) as usize]);
        let coarse = (base_step - COARSE_STEP).max(0.0) * FILTER_COARSE;
        let level = (base_step + FILTER_TILT * (base_step - step)) * FILTER_STRENGTH + coarse;
        if level < 1.0 {
            0
        } else {
            (level as i32).min(63)
        }
    };
    indexes.iter().map(level).collect()
}

/// How many bits the count of partitions is told in: more than one where
/// there is enough to write for threads to share.
fn partition_bits(macroblocks: usize) -> u32 {
    match macroblocks {
        0..2_048 => 0,
        _ => 3,
    }
}

/// A row's predictions and tokens.
type CodedRow = (Vec<search::Choice>, tokens::Tokens);

/// Writes the segments' quantizers and filters; the probabilities their
/// map is under, when there is more than one.
fn write_segments(
    out: &mut BoolEncoder,
    rows: &[CodedRow],
    indexes: &[i32],
    filters: &[i32],
) -> Option<[u8; 3]> {
    out.put_flag(indexes.len() > 1);
    if indexes.len() < 2 {
        return None;
    }
    let mut counts = [0usize; 4];
    for choice in rows.iter().flat_map(|row| &row.0) {
        counts[usize::from(choice.segment & 3)] += 1;
    }
    let share = |zeros: usize, ones: usize| {
        let total = zeros + ones;
        let share = (zeros * 256 + total / 2).checked_div(total);
        share.map_or(255, |share| share.clamp(1, 255) as u8)
    };
    let probabilities = [
        share(counts[0] + counts[1], counts[2] + counts[3]),
        share(counts[0], counts[1]),
        share(counts[2], counts[3]),
    ];
    out.put_flag(true);
    out.put_flag(true);
    // Values, not differences from the picture's.
    out.put_flag(true);
    for segment in 0..4 {
        let index = indexes.get(segment).copied().unwrap_or(0);
        out.put_optional_signed(index, 7);
    }
    for segment in 0..4 {
        let level = filters.get(segment).copied().unwrap_or(0);
        out.put_optional_signed(level, 6);
    }
    for probability in probabilities {
        out.put_flag(probability != 255);
        if probability != 255 {
            out.put_value(u32::from(probability), 8);
        }
    }
    Some(probabilities)
}

/// The chunks of a picture: `ALPH` when some of it is not opaque, and
/// `VP8 `; whether the first is there.
pub(super) fn encode_chunks(
    planes: &mut Planes,
    quality: u8,
    effort: Effort,
    threads: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let (width, height) = (planes.width, planes.height);
    let mut out = Vec::new();
    let has_alpha = !planes.alpha.is_empty();
    if has_alpha {
        alpha::flatten(&mut planes.picture, &planes.alpha, width, height);
        let data = alpha::encode(&planes.alpha, width, height, effort, threads);
        put_chunk(&mut out, b"ALPH", &data);
    }
    let data = encode(&planes.picture, (width, height), quality, effort, threads)?;
    put_chunk(&mut out, b"VP8 ", &data);
    Ok((out, has_alpha))
}

fn put_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(kind);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() & 1 == 1 {
        out.push(0);
    }
}

/// A whole file of one picture.
pub(super) fn encode_file(
    planes: &mut Planes,
    quality: u8,
    effort: Effort,
    threads: usize,
) -> io::Result<Vec<u8>> {
    let (chunks, has_alpha) = encode_chunks(planes, quality, effort, threads)?;
    let mut out = Vec::with_capacity(chunks.len() + 30);
    out.extend_from_slice(b"RIFF\0\0\0\0WEBP");
    if has_alpha {
        let mut extended = [0u8; 10];
        extended[0] = 0x10;
        extended[4..7].copy_from_slice(&(planes.width as u32 - 1).to_le_bytes()[..3]);
        extended[7..].copy_from_slice(&(planes.height as u32 - 1).to_le_bytes()[..3]);
        put_chunk(&mut out, b"VP8X", &extended);
    }
    out.extend_from_slice(&chunks);
    let size = out.len() as u32 - 8;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::ColorType;

    fn encoded(pixels: &[u8], width: usize, height: usize, threads: usize) -> Vec<u8> {
        let mut planes = Planes::new(width, height, ColorType::Rgba);
        for row in pixels.chunks_exact(width * 4) {
            planes.row(row, threads);
        }
        encode_file(&mut planes, 70, Effort::Balanced, threads).expect("encodes")
    }

    #[test]
    fn any_number_of_threads_writes_the_same_bytes() {
        // Enough macroblocks for several partitions, and few.
        for (width, height) in [(850, 700), (131, 90)] {
            let mut noise = 1u32;
            let mut pixels = Vec::with_capacity(width * height * 4);
            for y in 0..height {
                for x in 0..width {
                    noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let grain = (noise >> 27) as usize;
                    let alpha = if y > 60 && x % 50 < 9 { x } else { 255 };
                    let values = [x / 4 + grain, y / 3 + grain, (x * y / 99) % 200, alpha];
                    pixels.extend(values.map(|value| value as u8));
                }
            }
            let alone = encoded(&pixels, width, height, 1);
            for threads in [2, 5, 16] {
                assert!(
                    encoded(&pixels, width, height, threads) == alone,
                    "{threads}"
                );
            }
        }
    }

    #[test]
    fn a_quality_means_the_step_it_does_in_libwebp() {
        assert_eq!(quantizer(100) as i32, 0);
        assert_eq!(quantizer(75) as i32, 26);
        assert_eq!(quantizer(50) as i32, 38);
        for quality in 1..100 {
            assert!(quantizer(quality) > quantizer(quality + 1));
        }
    }
}
