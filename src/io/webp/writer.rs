//! Writes lossless WebP (VP8L) from rows. The image is held as ARGB
//! (the format's backward references reach anywhere above), then coded
//! in two deterministic passes over the same decisions: the first counts
//! symbols for the prefix codes, the second writes them, so no symbol
//! stream is stored.
//!
//! A large image is worked on every thread there is (one in the
//! browser): the predictor in bands of tile rows, the two passes in
//! parts of the pixels. The bytes are the same for any number of them.
//!
//! What it uses: a palette with packed indices when the image has at
//! most 256 colors; otherwise subtract-green and a predictor chosen per
//! 16x16 tile by the smallest sum of residual magnitudes. Then runs that
//! copy the pixel to the left or the pixel above, a color cache for
//! recently seen colors, and one set of prefix codes.

use std::io::{self, Write};

use super::dense::{self, DEEP, LIGHT};
use super::encode::Planes;
use super::transforms;
use crate::image::ColorType;
use crate::io::deflate::compress::{canonical_codes, code_lengths};
use crate::io::png::RowSink;

/// Tiles of 16x16 choose their predictor.
const PREDICTOR_BITS: u32 = 4;
/// A 1024-entry color cache.
const CACHE_BITS: u32 = 10;
/// Copies shorter than this cost more than literals.
const MIN_COPY: usize = 3;
const MAX_COPY: usize = 4096;
/// The predictor modes tried per tile: top, the average of left and
/// top, select, and the gradient clamp. Left (1) and the half-gradient
/// (13) chose tiles that these four code within 0.3% of, for a third
/// more scoring.
const CANDIDATES: [u32; 4] = [2, 7, 11, 12];

pub(super) struct BitWriter {
    out: Vec<u8>,
    buffer: u64,
    count: u32,
}

impl BitWriter {
    pub(super) fn new() -> BitWriter {
        BitWriter {
            out: Vec::new(),
            buffer: 0,
            count: 0,
        }
    }

    /// Appends `length` bits (at most 32) of `value`, least significant
    /// first. For headers and code descriptions: compiled once, not into
    /// each of their many calls. The buffer holds under 64 bits between
    /// calls and goes out a word at a time.
    #[inline(never)]
    pub(super) fn put(&mut self, value: u32, length: u32) {
        let value = u64::from(value);
        self.buffer |= value << self.count;
        let total = self.count + length;
        if total >= 64 {
            self.out.extend_from_slice(&self.buffer.to_le_bytes());
            // What did not fit; `count` is not zero here, since a
            // single value is under 64 bits.
            self.buffer = value >> (64 - self.count);
            self.count = total - 64;
        } else {
            self.count = total;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        while self.count > 0 {
            self.out.push(self.buffer as u8);
            self.buffer >>= 8;
            self.count = self.count.saturating_sub(8);
        }
        self.out
    }
}

/// A prefix code for writing: lengths and bit-reversed codes.
pub(super) struct Code {
    pub(super) lengths: Vec<u8>,
    pub(super) codes: Vec<u16>,
}

impl Code {
    pub(super) fn from_histogram(histogram: &[u32]) -> Code {
        let lengths = code_lengths(histogram, 15);
        let codes = canonical_codes(&lengths);
        Code { lengths, codes }
    }

    #[inline]
    fn put(&self, bits: &mut BitWriter, symbol: usize) {
        bits.put(
            u32::from(self.codes[symbol]),
            u32::from(self.lengths[symbol]),
        );
    }
}

const CODE_LENGTH_ORDER: [usize; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

/// Writes a prefix code's description: the simple form for one or two
/// symbols under 256, the normal form (run-length-coded lengths under
/// their own code) otherwise.
pub(super) fn write_code(bits: &mut BitWriter, code: &Code) {
    let used: Vec<usize> = code
        .lengths
        .iter()
        .enumerate()
        .filter(|(_, length)| **length > 0)
        .map(|(symbol, _)| symbol)
        .collect();
    if used.is_empty() || (used.len() <= 2 && used.iter().all(|symbol| *symbol < 256)) {
        let first = used.first().copied().unwrap_or(0);
        bits.put(1, 1);
        bits.put((used.len().max(1) - 1) as u32, 1);
        if first < 2 {
            bits.put(0, 1);
            bits.put(first as u32, 1);
        } else {
            bits.put(1, 1);
            bits.put(first as u32, 8);
        }
        if used.len() == 2 {
            bits.put(used[1] as u32, 8);
        }
        return;
    }
    bits.put(0, 1);
    // Run-length code the lengths: 16 repeats the previous nonzero length
    // (which starts at 8), 17 and 18 are runs of zeros.
    let mut tokens: Vec<(u8, u32, u32)> = Vec::new();
    let lengths = &code.lengths;
    let mut index = 0;
    let mut previous = 8u8;
    while index < lengths.len() {
        let value = lengths[index];
        let mut run = 1;
        while index + run < lengths.len() && lengths[index + run] == value {
            run += 1;
        }
        if value == 0 {
            let mut left = run;
            while left >= 11 {
                let take = left.min(138);
                tokens.push((18, (take - 11) as u32, 7));
                left -= take;
            }
            if left >= 3 {
                tokens.push((17, (left - 3) as u32, 3));
                left = 0;
            }
            for _ in 0..left {
                tokens.push((0, 0, 0));
            }
        } else {
            let mut left = run;
            if value != previous {
                tokens.push((value, 0, 0));
                left -= 1;
                previous = value;
            }
            while left >= 3 {
                let take = left.min(6);
                tokens.push((16, (take - 3) as u32, 2));
                left -= take;
            }
            for _ in 0..left {
                tokens.push((value, 0, 0));
            }
        }
        index += run;
    }
    let mut histogram = [0u32; 19];
    for (symbol, _, _) in &tokens {
        histogram[usize::from(*symbol)] += 1;
    }
    let length_code = Code::from_histogram_limited(&histogram, 7);
    let mut count = 19;
    while count > 4 && length_code.lengths[CODE_LENGTH_ORDER[count - 1]] == 0 {
        count -= 1;
    }
    bits.put((count - 4) as u32, 4);
    for position in CODE_LENGTH_ORDER.iter().take(count) {
        bits.put(u32::from(length_code.lengths[*position]), 3);
    }
    // Use the whole alphabet (no max_symbol).
    bits.put(0, 1);
    for (symbol, extra, extra_bits) in tokens {
        length_code.put(bits, usize::from(symbol));
        if extra_bits > 0 {
            bits.put(extra, extra_bits);
        }
    }
}

impl Code {
    fn from_histogram_limited(histogram: &[u32], limit: u8) -> Code {
        let mut lengths = code_lengths(histogram, limit);
        // A code of one symbol is written with a length of one; the
        // decoder reads it as a code of no bits. Two symbols are needed
        // for a complete code otherwise.
        let used = lengths.iter().filter(|length| **length > 0).count();
        if used == 1 {
            let other = if lengths[0] == 0 { 0 } else { 1 };
            lengths[other] = 1;
        }
        let codes = canonical_codes(&lengths);
        Code { lengths, codes }
    }
}

/// An LZ77 length or distance as its prefix symbol and extra bits.
#[inline]
pub(super) fn prefix_encode(value: usize) -> (usize, u32, u32) {
    let x = (value - 1) as u32;
    if x < 4 {
        return (x as usize, 0, 0);
    }
    let high = 31 - x.leading_zeros();
    let second = (x >> (high - 1)) & 1;
    let extra_bits = high - 1;
    (
        (2 * high + second) as usize,
        x & ((1 << extra_bits) - 1),
        extra_bits,
    )
}

/// The symbols of an entropy-coded image's five codes in one array, so
/// counts and codes are each one table behind one pointer: green (256
/// literals, 24 lengths, the color cache's indices), then red, blue and
/// alpha, then distances.
///
/// Past them is a sink the size of the three byte channels. A pixel
/// found in the color cache has no red, blue or alpha symbol: its three
/// are counted there, where nothing reads them, and written from there,
/// where every code is no bits, so a cached pixel is one select and not
/// a branch or a select per channel.
const CACHE_SYMBOLS: usize = 1 << CACHE_BITS;
const RED: usize = 256 + 24 + CACHE_SYMBOLS;
const BLUE: usize = RED + 256;
const ALPHA: usize = BLUE + 256;
const DISTANCE: usize = ALPHA + 256;
const SYMBOLS: usize = DISTANCE + 40;
/// From a byte channel's symbols to its place in the sink.
const SINK: usize = SYMBOLS - RED;
const SLOTS: usize = SYMBOLS + 3 * 256;

/// A part needs this many pixels to be worth a thread.
const PART_PIXELS: usize = 1 << 16;

/// A color cache slot no pixel of its part has been stored in yet (no
/// pixel is this wide).
const UNWRITTEN: u64 = u64::MAX;

/// A stretch of an image's pixels and the first pass's decisions over
/// it, kept for the writing pass so it neither searches for runs nor
/// hashes again: a bit per pixel for a cache hit, a bit per pixel for the
/// start of a copy, and each copy's length (shifted left one, the low bit
/// set for a copy of the pixel above). Bits are counted from `start`.
///
/// Parts are analyzed and written apart, on a thread each, and come out
/// as one pass over the whole image would have it. No copy reaches
/// across a part's start (`part_starts`). The color cache does carry
/// across: a part starts with every slot unwritten, a pixel that looks
/// in an unwritten slot is left in `pending`, and `resolve` settles
/// those part by part with the slots as the parts before left them.
struct Part {
    start: usize,
    end: usize,
    cached_bits: Vec<u64>,
    copy_bits: Vec<u64>,
    copies: Vec<u32>,
    /// How often the part uses each symbol.
    counts: [u32; SLOTS],
    /// The color cache as the part leaves it.
    cache: [u64; CACHE_SYMBOLS],
    /// The pixels (counted from `start`) that looked in an unwritten slot.
    pending: Vec<u32>,
    /// The extra bits of the part's lengths and distances.
    extra_bits: u64,
    /// How many whole words of the output the part finishes.
    words: usize,
    /// The bits of the word the part stops in, and how many of that
    /// word are written (before the part writes: of the word it starts
    /// in).
    buffer: u64,
    count: u32,
}

/// The bits a part writes: whole words into its stretch of the output,
/// the word it stops in left in `buffer`.
struct PartBits<'a> {
    out: &'a mut [u8],
    buffer: u64,
    count: u32,
}

impl PartBits<'_> {
    /// Puts a finished word in the next eight bytes.
    #[inline]
    fn word(&mut self, word: u64) {
        let out = std::mem::take(&mut self.out);
        if let Some((first, rest)) = out.split_first_chunk_mut::<8>() {
            *first = word.to_le_bytes();
            self.out = rest;
        }
    }

    /// Appends `length` bits (at most 63) of `value`: a whole literal
    /// pixel's four codes in one call.
    #[inline]
    fn put_wide(&mut self, value: u64, length: u32) {
        let filled = self.buffer | (value << self.count);
        let total = self.count + length;
        if total >= 64 {
            self.word(filled);
            // What did not fit; `count` is not zero here, since a
            // single value is under 64 bits.
            self.buffer = value >> (64 - self.count);
            self.count = total - 64;
        } else {
            self.buffer = filled;
            self.count = total;
        }
    }

    /// Appends a copy's bits (at most 32): compiled once.
    #[inline(never)]
    fn put(&mut self, value: u32, length: u32) {
        self.put_wide(u64::from(value), length);
    }
}

/// Where an image's pixels divide into at most `count` parts: each part
/// starts at a pixel that differs from the pixel to its left and from
/// the pixel above, which no copy covers, so a pass that starts there
/// makes the choices a pass over the whole image makes. A start is
/// looked for a little way past each even division and left out when
/// there is none (a flat image has few, and little to gain).
fn part_starts(pixels: &[u32], width: usize, count: usize) -> Vec<usize> {
    let step = pixels.len() / count.max(1);
    let mut starts = vec![0];
    for part in 1..count {
        let from = (step * part).max(1);
        let until = from + step.min(PART_PIXELS);
        let found = (from..until.min(pixels.len())).find(|at| {
            let pixel = pixels[*at];
            pixel != pixels[*at - 1] && (*at < width || pixel != pixels[*at - width])
        });
        if let Some(at) = found {
            starts.push(at);
        }
    }
    starts
}

/// Chooses each symbol of a part (runs copying the pixel to the left or
/// above, color cache hits, literals), counting them and recording the
/// choices, with the color cache (`cache_on`) or without.
///
/// Most of a photo is pixels that match neither neighbor: those go
/// through a loop of their own, a word of cache bits at a time, with
/// nothing else live. A pixel that matches one leaves it for the run
/// search.
fn analyze(pixels: &[u32], width: usize, cache_on: bool, part: &mut Part) {
    let start = part.start;
    // Nothing past the part is read: a run ends before the next part,
    // whose first pixel matches neither neighbor.
    let pixels = &pixels[..part.end];
    let end = pixels.len();
    let words = (end - start).div_ceil(64);
    let mut cached_bits = vec![0u64; words];
    let mut copy_bits = vec![0u64; words];
    let mut copies: Vec<u32> = Vec::new();
    // A slot is unwritten once at most, so this many at most are pending.
    let mut pending = vec![0u32; CACHE_SYMBOLS];
    let mut pending_count = 0usize;
    let mut extra_bits = 0u64;
    let counts = &mut part.counts;
    let cache = &mut part.cache;
    let mut at = start;
    while at < end {
        // The image's first pixel has no neighbor and goes below.
        if at > 0 {
            // Pixels that match neither neighbor, to the end of a word of
            // bits or of the first row, where the pixel above is the
            // pixel to the left again.
            let offset = at - start;
            let first_bit = offset & 63;
            let mut stretch = (64 - first_bit).min(end - at);
            let mut back = 1;
            if at >= width && width > 1 {
                back = width;
            } else if at < width {
                stretch = stretch.min(width - at);
            }
            let lefts = &pixels[at - 1..];
            let aboves = &pixels[at - back..];
            let mut word = 0u64;
            let mut done = 0usize;
            for ((pixel, left), above) in pixels[at..at + stretch].iter().zip(lefts).zip(aboves) {
                if *pixel == *left || *pixel == *above {
                    break;
                }
                match literal(cache_on, cache, counts, *pixel) {
                    Some(cached) => word |= u64::from(cached) << (first_bit + done),
                    None => {
                        pending[pending_count] = (offset + done) as u32;
                        pending_count += 1;
                    }
                }
                done += 1;
            }
            cached_bits[offset >> 6] |= word;
            at += done;
            if done == stretch {
                continue;
            }
        }
        // Runs copying the pixel to the left or the pixel above, tried
        // only when that neighbor matches this pixel at all.
        let offset = at - start;
        let pixel = pixels[at];
        let left_matches = at >= 1 && pixels[at - 1] == pixel;
        let above_matches = at >= width && width > 1 && pixels[at - width] == pixel;
        let limit = (end - at).min(MAX_COPY);
        let run = |distance: usize| run_length(&pixels[at - distance..], distance, limit);
        let left_run = if left_matches { run(1) } else { 0 };
        let above_run = if above_matches { run(width) } else { 0 };
        let (length, distance) = if above_run > left_run {
            (above_run, width)
        } else {
            (left_run, 1)
        };
        if length >= MIN_COPY {
            copy_bits[offset >> 6] |= 1 << (offset & 63);
            copies.push(((length as u32) << 1) | u32::from(distance != 1));
            let (length_symbol, _, length_extra) = prefix_encode(length);
            let (distance_symbol, _, distance_extra) =
                prefix_encode(distance_code(distance, width));
            counts[256 + length_symbol] += 1;
            counts[DISTANCE + distance_symbol] += 1;
            extra_bits += u64::from(length_extra + distance_extra);
            if cache_on {
                for value in &pixels[at..at + length] {
                    cache[cache_index(*value)] = u64::from(*value);
                }
            }
            at += length;
            continue;
        }
        match literal(cache_on, cache, counts, pixel) {
            Some(cached) => cached_bits[offset >> 6] |= u64::from(cached) << (offset & 63),
            None => {
                pending[pending_count] = offset as u32;
                pending_count += 1;
            }
        }
        at += 1;
    }
    pending.truncate(pending_count);
    part.cached_bits = cached_bits;
    part.copy_bits = copy_bits;
    part.copies = copies;
    part.pending = pending;
    part.extra_bits = extra_bits;
}

/// How many of the pixels from `distance` into `pixels` equal the pixel
/// `distance` before them, `limit` at most (the first is known to).
/// Most runs in a photo are too short to copy, so that many are tried
/// singly; a run that goes on is compared eight pixels at a time.
fn run_length(pixels: &[u32], distance: usize, limit: usize) -> usize {
    let behind = &pixels[..limit];
    let ahead = &pixels[distance..distance + limit];
    let mut length = 1;
    while length < limit.min(MIN_COPY) && ahead[length] == behind[length] {
        length += 1;
    }
    if length < MIN_COPY {
        return length;
    }
    let ahead_rest = ahead[length..].chunks_exact(8);
    let behind_rest = behind[length..].chunks_exact(8);
    for (ahead, behind) in ahead_rest.zip(behind_rest) {
        if ahead != behind {
            break;
        }
        length += 8;
    }
    while length < limit && ahead[length] == behind[length] {
        length += 1;
    }
    length
}

/// Looks a pixel that is no copy up in the color cache, stores it there,
/// and counts it: whether it was found, or `None` when its slot was
/// unwritten (it is counted later, by `resolve`).
///
/// A photo's cache hits come at no pattern: the store is made every time
/// (a hit stores the same value) and the count is by selects.
#[inline(always)]
fn literal(
    cache_on: bool,
    cache: &mut [u64; CACHE_SYMBOLS],
    counts: &mut [u32; SLOTS],
    pixel: u32,
) -> Option<bool> {
    if !cache_on {
        count_literal(counts, pixel, false, 0);
        return Some(false);
    }
    let index = cache_index(pixel);
    let held = cache[index];
    cache[index] = u64::from(pixel);
    if held == UNWRITTEN {
        return None;
    }
    let cached = held == u64::from(pixel);
    count_literal(counts, pixel, cached, index);
    Some(cached)
}

/// Counts a pixel written as itself, or as its place in the color cache.
#[inline(always)]
fn count_literal(counts: &mut [u32; SLOTS], pixel: u32, cached: bool, index: usize) {
    let green_symbol = if cached {
        280 + index
    } else {
        ((pixel >> 8) & 0xff) as usize
    };
    let sink = if cached { SINK } else { 0 };
    counts[green_symbol] += 1;
    counts[RED + sink + ((pixel >> 16) & 0xff) as usize] += 1;
    counts[BLUE + sink + (pixel & 0xff) as usize] += 1;
    counts[ALPHA + sink + (pixel >> 24) as usize] += 1;
}

/// Settles a part's pending pixels against `slots`, the color cache as
/// the parts before it left it, then leaves the part's own stores there.
fn resolve(pixels: &[u32], part: &mut Part, slots: &mut [u32; CACHE_SYMBOLS]) {
    for offset in &part.pending {
        let offset = *offset as usize;
        let pixel = pixels[part.start + offset];
        let index = cache_index(pixel);
        let cached = slots[index] == pixel;
        part.cached_bits[offset >> 6] |= u64::from(cached) << (offset & 63);
        count_literal(&mut part.counts, pixel, cached, index);
    }
    for (slot, held) in slots.iter_mut().zip(&part.cache) {
        if *held != UNWRITTEN {
            *slot = *held as u32;
        }
    }
}

/// A pixel's slot in the color cache.
#[inline(always)]
fn cache_index(argb: u32) -> usize {
    (0x1e35_a7bd_u32.wrapping_mul(argb) >> (32 - CACHE_BITS)) as usize
}

/// The plane code for a distance: the two copies used here have short
/// codes (the pixel above is 1, the pixel to the left is 2).
#[inline]
fn distance_code(distance: usize, width: usize) -> usize {
    if distance == width {
        1
    } else if distance == 1 {
        2
    } else {
        distance + 120
    }
}

/// A piece of work for `run_all`.
pub(super) type Task<'a> = Box<dyn FnOnce() + Send + 'a>;

/// Runs every task: the first on this thread, the others on a thread
/// each (a lone task starts none: the browser has none to start).
/// Boxed, so the thread start is compiled once for them all.
pub(super) fn run_all(tasks: Vec<Task>) {
    if tasks.len() <= 1 || crate::threads::NONE {
        return tasks.into_iter().for_each(|task| task());
    }
    let mut tasks = tasks.into_iter();
    let Some(first) = tasks.next() else {
        return;
    };
    std::thread::scope(|scope| {
        for task in tasks {
            scope.spawn(task);
        }
        first();
    });
}

/// How many threads an image of `pixels` is worth, of those there are
/// (one in the browser).
pub(super) fn threads_for(pixels: usize) -> usize {
    let available = crate::threads::count!();
    available.min(pixels / PART_PIXELS).max(1)
}

/// The exact number of bits the symbols counted in `counts` take under
/// `table`, the extra bits of copies left out.
fn coded_bits(counts: &[u32; SLOTS], table: &[u32; SLOTS]) -> u64 {
    let mut total = 0u64;
    for (count, entry) in counts.iter().zip(table) {
        total += u64::from(*count) * u64::from(*entry >> 16);
    }
    total
}

/// Writes a part's symbols from the choices `analyze` recorded, with
/// each symbol's code and length from `table`, into `out`: the words of
/// the output the part finishes.
fn write_symbols(
    pixels: &[u32],
    width: usize,
    part: &mut Part,
    table: &[u32; SLOTS],
    out: &mut [u8],
) {
    let pixels = &pixels[part.start..part.end];
    let cached_bits = &part.cached_bits[..];
    let copy_bits = &part.copy_bits[..];
    let copies = &part.copies[..];
    let mut bits = PartBits {
        out,
        buffer: 0,
        count: part.count,
    };
    let bits = &mut bits;
    let put_packed = |bits: &mut PartBits, entry: u32| bits.put(entry & 0xffff, entry >> 16);
    // A literal's codes as one value of at most sixty bits and its
    // length; a cached pixel is its index and three empty codes from the
    // sink. The hash is computed either way and the choice made by a
    // mask (written as selects it compiled to a branch, which a photo's
    // cache hits mispredict).
    let literal_code = |pixel: u32, cached: bool| -> (u64, u32) {
        let mask = usize::from(cached).wrapping_neg();
        let green = ((pixel >> 8) & 0xff) as usize;
        let index = 280 + cache_index(pixel);
        let green_symbol = green ^ ((green ^ index) & mask);
        let sink = SINK & mask;
        let g = table[green_symbol];
        let r = table[RED + sink + ((pixel >> 16) & 0xff) as usize];
        let b = table[BLUE + sink + (pixel & 0xff) as usize];
        let a = table[ALPHA + sink + (pixel >> 24) as usize];
        let mut value = u64::from(g & 0xffff);
        let mut length = g >> 16;
        value |= u64::from(r & 0xffff) << length;
        length += r >> 16;
        value |= u64::from(b & 0xffff) << length;
        length += b >> 16;
        value |= u64::from(a & 0xffff) << length;
        length += a >> 16;
        (value, length)
    };
    let mut next_copy = 0;
    let mut at = 0;
    while at < pixels.len() {
        let word = at >> 6;
        let bit = at & 63;
        // A whole word of literals (most of a photo): no copy tests, the
        // cache bits shifted out of a register.
        if bit == 0 && copy_bits[word] == 0 && at + 64 <= pixels.len() {
            // The bit buffer in locals for the word: through `bits` it was
            // a load, an or, and a store per pixel, one chain.
            let mut cached_word = cached_bits[word];
            let mut buffer = bits.buffer;
            let mut count = bits.count;
            for pixel in &pixels[at..at + 64] {
                let (value, length) = literal_code(*pixel, cached_word & 1 != 0);
                cached_word >>= 1;
                buffer |= value << count;
                let total = count + length;
                if total >= 64 {
                    bits.word(buffer);
                    buffer = value >> (64 - count);
                    count = total - 64;
                } else {
                    count = total;
                }
            }
            bits.buffer = buffer;
            bits.count = count;
            at += 64;
            continue;
        }
        if (copy_bits[word] >> bit) & 1 != 0 {
            let copy = copies[next_copy];
            next_copy += 1;
            let length = (copy >> 1) as usize;
            let distance = if copy & 1 != 0 { width } else { 1 };
            let (symbol, extra, extra_bits) = prefix_encode(length);
            put_packed(bits, table[256 + symbol]);
            bits.put(extra, extra_bits);
            let (symbol, extra, extra_bits) = prefix_encode(distance_code(distance, width));
            put_packed(bits, table[DISTANCE + symbol]);
            bits.put(extra, extra_bits);
            at += length;
            continue;
        }
        let (value, length) = literal_code(pixels[at], (cached_bits[word] >> bit) & 1 != 0);
        bits.put_wide(value, length);
        at += 1;
    }
    debug_assert!(bits.out.is_empty());
    part.buffer = bits.buffer;
    part.count = bits.count;
}

/// Writes one entropy-coded image: color cache, (for the main image) no
/// meta codes, five prefix codes, then the symbols. The symbols are
/// chosen and written in parts on up to `threads` threads; the bytes are
/// the same for any number of them.
#[inline(never)]
fn write_image(
    bits: &mut BitWriter,
    pixels: &[u32],
    width: usize,
    main: bool,
    cache_bits: u32,
    threads: usize,
) {
    if cache_bits > 0 {
        bits.put(1, 1);
        bits.put(cache_bits, 4);
    } else {
        bits.put(0, 1);
    }
    if main {
        bits.put(0, 1);
    }
    let count = threads.min(pixels.len() / PART_PIXELS).max(1);
    let starts = part_starts(pixels, width, count);
    let mut parts: Vec<Part> = starts
        .iter()
        .enumerate()
        .map(|(index, start)| Part {
            start: *start,
            end: starts.get(index + 1).copied().unwrap_or(pixels.len()),
            cached_bits: Vec::new(),
            copy_bits: Vec::new(),
            copies: Vec::new(),
            counts: [0; SLOTS],
            cache: [UNWRITTEN; CACHE_SYMBOLS],
            pending: Vec::new(),
            extra_bits: 0,
            words: 0,
            buffer: 0,
            count: 0,
        })
        .collect();
    let tasks = parts
        .iter_mut()
        .map(|part| -> Task { Box::new(move || analyze(pixels, width, cache_bits > 0, part)) });
    run_all(tasks.collect());
    let mut slots = [0u32; CACHE_SYMBOLS];
    let mut counts = [0u32; SLOTS];
    for part in parts.iter_mut() {
        resolve(pixels, part, &mut slots);
        for (sum, count) in counts.iter_mut().zip(&part.counts) {
            *sum += *count;
        }
    }
    // Each symbol's code and length in one word (`code | length << 16`);
    // the sink stays zero and writes nothing.
    let mut table = [0u32; SLOTS];
    let cache_size = if cache_bits > 0 { CACHE_SYMBOLS } else { 0 };
    let spans = [
        (0, 256 + 24 + cache_size),
        (RED, 256),
        (BLUE, 256),
        (ALPHA, 256),
        (DISTANCE, 40),
    ];
    for (first, length) in spans {
        let code = Code::from_histogram(&counts[first..first + length]);
        write_code(bits, &code);
        // A code of one used symbol reads no bits: writing it with length
        // zero keeps the encoder in step without a branch per symbol.
        let single = code.lengths.iter().filter(|length| **length > 0).count() <= 1;
        let entries = table[first..].iter_mut();
        for (entry, (code, length)) in entries.zip(code.codes.iter().zip(&code.lengths)) {
            let length = if single { 0 } else { u32::from(*length) };
            *entry = u32::from(*code) | (length << 16);
        }
    }
    // Each part's exact size says where in the output it starts and
    // stops, so the parts write straight into it: each the whole words
    // it finishes, starting part of the way into its first.
    let mut position = bits.out.len() as u64 * 8 + u64::from(bits.count);
    let first_word = bits.out.len();
    let mut last_word = first_word;
    for part in parts.iter_mut() {
        let end = position + coded_bits(&part.counts, &table) + part.extra_bits;
        part.count = (position & 63) as u32;
        part.words = (end / 64 - position / 64) as usize;
        last_word += part.words * 8;
        position = end;
    }
    bits.out.resize(last_word, 0);
    let table = &table;
    let mut rest = &mut bits.out[first_word..];
    let mut tasks: Vec<Task> = Vec::new();
    for part in parts.iter_mut() {
        let (out, later) = std::mem::take(&mut rest).split_at_mut(part.words * 8);
        rest = later;
        tasks.push(Box::new(move || {
            write_symbols(pixels, width, part, table, out)
        }));
    }
    run_all(tasks);
    // A part's first word began in the part before (the first part's,
    // in the codes above): those bits go in now.
    let mut at = first_word;
    for part in &parts {
        match bits.out[at..].first_chunk_mut::<8>() {
            Some(word) if part.words > 0 => {
                *word = (u64::from_le_bytes(*word) | bits.buffer).to_le_bytes();
                bits.buffer = part.buffer;
                at += part.words * 8;
            }
            _ => bits.buffer |= part.buffer,
        }
        bits.count = part.count;
    }
}

// ------------------------------------------------------------- transforms

/// One byte's prediction under `MODE` from its left, top, and top-left
/// neighbors (the same channel of the neighboring pixels). Select (11)
/// looks at all four channels at once and is predicted per pixel.
#[inline(always)]
fn predict_byte<const MODE: u32>(left: u8, top: u8, top_left: u8) -> u8 {
    let (left, top, top_left) = (i16::from(left), i16::from(top), i16::from(top_left));
    let value = match MODE {
        2 => top,
        7 => (left + top) >> 1,
        _ => (left + top - top_left).clamp(0, 255),
    };
    value as u8
}

/// Select (11): the top pixel when the image changes less across than
/// down (summed over the four channels), the left pixel otherwise.
#[inline(always)]
fn select_pixel(left: &[u8], top: &[u8], top_left: &[u8]) -> bool {
    let mut difference = 0i16;
    for channel in 0..4 {
        let corner = i16::from(top_left[channel]);
        difference +=
            (i16::from(left[channel]) - corner).abs() - (i16::from(top[channel]) - corner).abs();
    }
    difference <= 0
}

fn subtract_pixels(a: u32, b: u32) -> u32 {
    let alpha_green = (a | 0x00ff_00ff).wrapping_sub(b & 0xff00_ff00);
    let red_blue = (a | 0xff00_ff00).wrapping_sub(b & 0x00ff_00ff);
    (alpha_green & 0xff00_ff00) | (red_blue & 0x00ff_00ff)
}

/// A row's pixels as bytes, blue first (the byte order of the
/// little-endian words), so predictors run as byte loops. Compiled once
/// for its six callers (as are `mode_residuals` and `subtract_green`):
/// a call a row or a tile, for a kilobyte each of the binary.
#[inline(never)]
fn row_bytes(row: &[u32], bytes: &mut [u8]) {
    for (cell, pixel) in bytes.chunks_exact_mut(4).zip(row) {
        cell.copy_from_slice(&pixel.to_le_bytes());
    }
}

/// The sum of residual magnitudes predicting the bytes `start..end` of
/// `row` under `MODE` (`start` is past the first pixel).
fn span_cost<const MODE: u32>(row: &[u8], above: &[u8], start: usize, end: usize) -> u32 {
    let current = &row[start..end];
    let left = &row[start - 4..end - 4];
    let top = &above[start..end];
    let top_left = &above[start - 4..end - 4];
    if MODE == 11 {
        let mut cost = 0u32;
        for (((c, l), t), tl) in current
            .chunks_exact(4)
            .zip(left.chunks_exact(4))
            .zip(top.chunks_exact(4))
            .zip(top_left.chunks_exact(4))
        {
            let prediction = if select_pixel(l, t, tl) { t } else { l };
            for channel in 0..4 {
                let residual = c[channel].wrapping_sub(prediction[channel]);
                cost += u32::from((residual as i8).unsigned_abs());
            }
        }
        return cost;
    }
    let mut cost = 0u32;
    for (((c, l), t), tl) in current.iter().zip(left).zip(top).zip(top_left) {
        let residual = c.wrapping_sub(predict_byte::<MODE>(*l, *t, *tl));
        cost += u32::from((residual as i8).unsigned_abs());
    }
    cost
}

/// Writes the residuals of the bytes `start..end` of `row` under `MODE`
/// into `out`.
fn span_residuals<const MODE: u32>(
    row: &[u8],
    above: &[u8],
    out: &mut [u8],
    start: usize,
    end: usize,
) {
    let current = &row[start..end];
    let left = &row[start - 4..end - 4];
    let top = &above[start..end];
    let top_left = &above[start - 4..end - 4];
    let out = &mut out[start..end];
    if MODE == 11 {
        for ((((o, c), l), t), tl) in out
            .chunks_exact_mut(4)
            .zip(current.chunks_exact(4))
            .zip(left.chunks_exact(4))
            .zip(top.chunks_exact(4))
            .zip(top_left.chunks_exact(4))
        {
            let prediction = if select_pixel(l, t, tl) { t } else { l };
            for channel in 0..4 {
                o[channel] = c[channel].wrapping_sub(prediction[channel]);
            }
        }
        return;
    }
    for ((((o, c), l), t), tl) in out.iter_mut().zip(current).zip(left).zip(top).zip(top_left) {
        *o = c.wrapping_sub(predict_byte::<MODE>(*l, *t, *tl));
    }
}

fn mode_cost(mode: u32, row: &[u8], above: &[u8], start: usize, end: usize) -> u32 {
    match mode {
        2 => span_cost::<2>(row, above, start, end),
        7 => span_cost::<7>(row, above, start, end),
        11 => span_cost::<11>(row, above, start, end),
        _ => span_cost::<12>(row, above, start, end),
    }
}

/// Writes the residuals of the bytes `start..end` of `row` under `mode`
/// into `out`.
#[inline(never)]
fn mode_residuals(mode: u32, row: &[u8], above: &[u8], out: &mut [u8], start: usize, end: usize) {
    match mode {
        2 => span_residuals::<2>(row, above, out, start, end),
        7 => span_residuals::<7>(row, above, out, start, end),
        11 => span_residuals::<11>(row, above, out, start, end),
        _ => span_residuals::<12>(row, above, out, start, end),
    }
}

/// How hard the encoder works (`--effort`, the shared scale): fast
/// writes with one predictor (the gradient clamp, the best single mode on
/// real images) and no search; balanced scores four predictors on every
/// other row by residual magnitude; max chooses predictors by an entropy
/// estimate on every row.
pub use crate::format::Effort;

/// The byte span of each predictor tile in a row, the first pixel left
/// out (it predicts from the pixel above whatever the mode).
struct Tiles {
    size: usize,
    wide: usize,
    high: usize,
    spans: Vec<(usize, usize)>,
    /// The index of the first tile with a span (0, or 1 for a one-pixel
    /// wide image).
    first: usize,
}

impl Tiles {
    fn new(width: usize, height: usize) -> Tiles {
        let size = 1usize << PREDICTOR_BITS;
        let tile_bytes = size * 4;
        let row_length = width * 4;
        let wide = width.div_ceil(size);
        let spans: Vec<(usize, usize)> = (0..wide)
            .map(|tile_x| {
                let start = (tile_x * tile_bytes).max(4);
                let end = ((tile_x + 1) * tile_bytes).min(row_length);
                (start, end)
            })
            .filter(|(start, end)| start < end)
            .collect();
        Tiles {
            size,
            wide,
            high: height.div_ceil(size),
            first: wide - spans.len(),
            spans,
        }
    }
}

/// Each tile's mode by the smallest sum of residual magnitudes on every
/// other row, for the whole tile rows in `pixels`: `over` is the row
/// above them, empty at the top of the image.
fn magnitude_modes(pixels: &[u32], over: &[u32], width: usize, tiles: &Tiles, modes: &mut [u32]) {
    let spans = &tiles.spans;
    let height = pixels.len() / width;
    let mut row = vec![0u8; width * 4];
    let mut above = vec![0u8; width * 4];
    let mut costs = vec![0u32; CANDIDATES.len() * spans.len()];
    for (tile_y, tile_modes) in modes.chunks_mut(tiles.wide).enumerate() {
        // The image's first row has no row above.
        let first_row = (tile_y * tiles.size).max(usize::from(over.is_empty()));
        let last_row = ((tile_y + 1) * tiles.size).min(height);
        if first_row >= last_row {
            continue;
        }
        costs.fill(0);
        for y in (first_row..last_row).step_by(2) {
            row_bytes(&pixels[y * width..(y + 1) * width], &mut row);
            let row_above = if y == 0 {
                over
            } else {
                &pixels[(y - 1) * width..y * width]
            };
            row_bytes(row_above, &mut above);
            for (candidate, mode) in CANDIDATES.iter().enumerate() {
                let tile_costs = &mut costs[candidate * spans.len()..(candidate + 1) * spans.len()];
                for (cost, (start, end)) in tile_costs.iter_mut().zip(spans) {
                    *cost += mode_cost(*mode, &row, &above, *start, *end);
                }
            }
        }
        for index in 0..spans.len() {
            let mut best = (u32::MAX, 2u32);
            for (candidate, mode) in CANDIDATES.iter().enumerate() {
                let cost = costs[candidate * spans.len() + index];
                if cost < best.0 {
                    best = (cost, *mode);
                }
            }
            tile_modes[tiles.first + index] = best.1;
        }
    }
}

/// The cost in bits (times 16) of each residual byte value per channel,
/// from the residuals the image has chosen so far: a Shannon estimate
/// of what the prefix codes will spend, starting from a Laplacian guess.
struct ResidualModel {
    counts: [[u32; 256]; 4],
    table: Vec<u16>,
}

impl ResidualModel {
    fn new() -> ResidualModel {
        let mut table = vec![0u16; 1024];
        for (at, cost) in table.iter_mut().enumerate() {
            let magnitude = f32::from((at as u8 as i8).unsigned_abs());
            *cost = (16.0 * (1.0 + 2.0 * (1.0 + magnitude).log2())) as u16;
        }
        ResidualModel {
            counts: [[0; 256]; 4],
            table,
        }
    }

    /// The estimated bits of `bytes`, whose first byte is at `offset` in
    /// its row (so `offset & 3` is its channel).
    fn cost(&self, bytes: &[u8], offset: usize) -> u32 {
        let mut cost = 0u32;
        for (at, byte) in bytes.iter().enumerate() {
            let channel = (offset + at) & 3;
            cost += u32::from(self.table[(channel << 8) | usize::from(*byte)]);
        }
        cost
    }

    fn add(&mut self, bytes: &[u8], offset: usize) {
        for (at, byte) in bytes.iter().enumerate() {
            self.counts[(offset + at) & 3][usize::from(*byte)] += 1;
        }
    }

    fn refresh(&mut self) {
        for channel in 0..4 {
            let total: u32 = self.counts[channel].iter().sum::<u32>() + 256;
            for value in 0..256 {
                let count = self.counts[channel][value] + 1;
                let bits = (total as f32 / count as f32).log2();
                self.table[(channel << 8) | value] = (16.0 * bits).min(65535.0) as u16;
            }
        }
    }
}

/// Each tile's mode by an entropy estimate on every row: the residuals
/// priced by what the tiles above have chosen (libwebp's approach, in
/// its simplest form). About 1% smaller than the magnitude choice on
/// real images, at 40% more encode time.
fn entropy_modes(pixels: &[u32], width: usize, height: usize, tiles: &Tiles) -> Vec<u32> {
    let spans = &tiles.spans;
    let row_length = width * 4;
    let mut row = vec![0u8; row_length];
    let mut above = vec![0u8; row_length];
    let mut costs = vec![0u32; CANDIDATES.len() * spans.len()];
    let mut modes = vec![2u32; tiles.wide * tiles.high];
    // Each candidate's residuals on each row of a tile row.
    let mut residuals = vec![0u8; CANDIDATES.len() * tiles.size * row_length];
    let mut model = ResidualModel::new();
    for tile_y in 0..tiles.high {
        let first_row = (tile_y * tiles.size).max(1);
        let last_row = ((tile_y + 1) * tiles.size).min(height);
        if first_row >= last_row {
            continue;
        }
        costs.fill(0);
        let mut rows = 0;
        for y in first_row..last_row {
            row_bytes(&pixels[y * width..(y + 1) * width], &mut row);
            row_bytes(&pixels[(y - 1) * width..y * width], &mut above);
            for (candidate, mode) in CANDIDATES.iter().enumerate() {
                let at = (candidate * tiles.size + rows) * row_length;
                let buffer = &mut residuals[at..at + row_length];
                let tile_costs = &mut costs[candidate * spans.len()..(candidate + 1) * spans.len()];
                for (cost, (start, end)) in tile_costs.iter_mut().zip(spans) {
                    mode_residuals(*mode, &row, &above, buffer, *start, *end);
                    *cost += model.cost(&buffer[*start..*end], *start);
                }
            }
            rows += 1;
        }
        for (index, (start, end)) in spans.iter().enumerate() {
            let mut best = (u32::MAX, 0usize);
            for candidate in 0..CANDIDATES.len() {
                let cost = costs[candidate * spans.len() + index];
                if cost < best.0 {
                    best = (cost, candidate);
                }
            }
            modes[tile_y * tiles.wide + tiles.first + index] = CANDIDATES[best.1];
            for sample in 0..rows {
                let at = (best.1 * tiles.size + sample) * row_length;
                model.add(&residuals[at + start..at + end], *start);
            }
        }
        model.refresh();
    }
    modes
}

/// Whole tile rows of the image, worked on one thread: their pixels,
/// their tiles' modes, and the row above them (empty at the top of the
/// image), copied before any row became residuals.
struct Band<'a> {
    pixels: &'a mut [u32],
    modes: &'a mut [u32],
    over: Vec<u32>,
}

/// Subtracts green from red and blue.
#[inline(never)]
fn subtract_green(pixels: &mut [u32]) {
    for pixel in pixels.iter_mut() {
        let green = (*pixel >> 8) & 0xff;
        // The green byte set to 0xff absorbs the blue lane's borrow.
        let red_blue = (*pixel | 0xff00_ff00).wrapping_sub((green << 16) | green) & 0x00ff_00ff;
        *pixel = (*pixel & 0xff00_ff00) | red_blue;
    }
}

/// Turns a band's pixels into residuals in place (bottom row first, so
/// each row still sees the original row above).
///
/// Rows are worked as bytes, a whole row per mode at a time, so every
/// loop is a straight byte loop the compiler vectorizes.
fn band_residuals(band: &mut Band, width: usize, tiles: &Tiles) {
    let spans = &tiles.spans;
    let row_length = width * 4;
    let height = band.pixels.len() / width;
    let mut row = vec![0u8; row_length];
    let mut above = vec![0u8; row_length];
    let mut out = vec![0u8; row_length];
    let top = usize::from(band.over.is_empty());
    row_bytes(&band.pixels[(height - 1) * width..], &mut row);
    for y in (top..height).rev() {
        let start_of_row = y * width;
        let row_above = if y == 0 {
            &band.over[..]
        } else {
            &band.pixels[start_of_row - width..start_of_row]
        };
        row_bytes(row_above, &mut above);
        let tile_row = (y >> PREDICTOR_BITS) * tiles.wide;
        for (index, (start, end)) in spans.iter().enumerate() {
            let mode = band.modes[tile_row + tiles.first + index];
            mode_residuals(mode, &row, &above, &mut out, *start, *end);
        }
        // The left column predicts from the pixel above.
        let first = subtract_pixels(band.pixels[start_of_row], row_above[0]);
        let target = &mut band.pixels[start_of_row..start_of_row + width];
        // (Skipping the first pixel in the iterator costs the loop its
        // vector form; its slot is rewritten below.)
        for (pixel, cell) in target.iter_mut().zip(out.chunks_exact(4)) {
            *pixel = u32::from_le_bytes([cell[0], cell[1], cell[2], cell[3]]);
        }
        target[0] = first;
        // The row above is the next row worked.
        std::mem::swap(&mut row, &mut above);
    }
    if top == 1 {
        // The top row predicts from the left, its first pixel from black.
        for x in (1..width).rev() {
            band.pixels[x] = subtract_pixels(band.pixels[x], band.pixels[x - 1]);
        }
        band.pixels[0] = subtract_pixels(band.pixels[0], 0xff00_0000);
    }
}

/// Subtracts green, chooses a predictor per tile as `effort` says, and
/// turns the pixels into residuals in place, in bands of tile rows on up
/// to `threads` threads. Returns the modes as the predictor image.
fn predictor_residuals(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    effort: Effort,
    threads: usize,
) -> Vec<u32> {
    let tiles = Tiles::new(width, height);
    let single = if matches!(effort, Effort::Fast) {
        12
    } else {
        2
    };
    let mut modes = vec![single; tiles.wide * tiles.high];
    // The entropy choice prices each tile row by the rows above it, so it
    // is one pass over the whole image, green subtracted first.
    let whole = matches!(effort, Effort::Max);
    if whole {
        subtract_green(pixels);
        modes = entropy_modes(pixels, width, height, &tiles);
    }
    let tile_rows = tiles.high.div_ceil(threads.clamp(1, tiles.high));
    let band_pixels = tile_rows * tiles.size * width;
    let overs: Vec<Vec<u32>> = (0..pixels.len().div_ceil(band_pixels))
        .map(|band| {
            if band == 0 {
                return Vec::new();
            }
            let end = band * band_pixels;
            let mut over = pixels[end - width..end].to_vec();
            if !whole {
                subtract_green(&mut over);
            }
            over
        })
        .collect();
    let mut bands: Vec<Band> = pixels
        .chunks_mut(band_pixels)
        .zip(modes.chunks_mut(tile_rows * tiles.wide))
        .zip(overs)
        .map(|((pixels, modes), over)| Band {
            pixels,
            modes,
            over,
        })
        .collect();
    let tiles = &tiles;
    let tasks = bands.iter_mut().map(|band| -> Task {
        Box::new(move || {
            if !whole {
                subtract_green(band.pixels);
            }
            if matches!(effort, Effort::Balanced) {
                magnitude_modes(band.pixels, &band.over, width, tiles, band.modes);
            }
            band_residuals(band, width, tiles);
        })
    });
    run_all(tasks.collect());
    drop(bands);
    modes.iter().map(|mode| 0xff00_0000 | (mode << 8)).collect()
}

/// The colors seen so far, in the order met, while there are at most
/// 256, with a color's index found by open addressing (1024 slots, so a
/// probe rarely goes past its first).
struct Palette {
    colors: Vec<u32>,
    slots: Vec<(u32, u8)>,
    used: Vec<bool>,
}

impl Palette {
    const BITS: u32 = 10;

    fn new() -> Palette {
        let size = 1 << Self::BITS;
        Palette {
            colors: Vec::with_capacity(256),
            slots: vec![(0, 0); size],
            used: vec![false; size],
        }
    }

    /// The index of `color`, added if new; `None` when it would be the
    /// 257th color.
    fn index(&mut self, color: u32) -> Option<u8> {
        let mask = self.slots.len() - 1;
        let mut slot = (0x1e35_a7bd_u32.wrapping_mul(color) >> (32 - Self::BITS)) as usize;
        while self.used[slot] {
            if self.slots[slot].0 == color {
                return Some(self.slots[slot].1);
            }
            slot = (slot + 1) & mask;
        }
        if self.colors.len() == 256 {
            return None;
        }
        let index = self.colors.len() as u8;
        self.colors.push(color);
        self.slots[slot] = (color, index);
        self.used[slot] = true;
        Some(index)
    }
}

fn header(width: usize, height: usize, has_alpha: bool) -> BitWriter {
    let mut bits = BitWriter::new();
    bits.put(0x2f, 8);
    bits.put((width - 1) as u32, 14);
    bits.put((height - 1) as u32, 14);
    bits.put(u32::from(has_alpha), 1);
    bits.put(0, 3);
    bits
}

/// Packs rows of palette indices `1 << width_bits` to a pixel, each
/// index through `remap`, the first of a pixel in the low bits of its
/// green. A packed pixel is built in a register and stored once; a row
/// equal to the row above copies that row's pixels.
fn pack_indices(
    indices: &[u8],
    width: usize,
    width_bits: u32,
    remap: &[u32; 256],
    packed: &mut [u32],
) {
    let packed_width = width.div_ceil(1 << width_bits);
    let index_bits = 8 >> width_bits;
    let mut above: &[u8] = &[];
    let mut start = 0;
    for row in indices.chunks_exact(width) {
        let (before, targets) = packed.split_at_mut(start);
        let targets = &mut targets[..packed_width];
        if row == above {
            targets.copy_from_slice(&before[start - packed_width..]);
        } else if width_bits == 0 {
            for (target, index) in targets.iter_mut().zip(row) {
                *target = 0xff00_0000 | (remap[usize::from(*index)] << 8);
            }
        } else {
            for (target, group) in targets.iter_mut().zip(row.chunks(1 << width_bits)) {
                let mut green = 0u32;
                let mut shift = 0u32;
                for index in group {
                    green |= remap[usize::from(*index)] << shift;
                    shift += index_bits;
                }
                *target = 0xff00_0000 | (green << 8);
            }
        }
        above = row;
        start += packed_width;
    }
}

/// Encodes an image of at most 256 colors, given as indices into
/// `colors`, as a VP8L bitstream: color indexing with the palette
/// sorted and written as deltas, then the indices packed several to a
/// pixel when there are few colors.
fn encode_indexed(
    indices: &[u8],
    colors: &[u32],
    width: usize,
    height: usize,
    has_alpha: bool,
    work: Option<dense::Work>,
    threads: usize,
) -> Vec<u8> {
    let mut bits = header(width, height, has_alpha);
    let mut sorted = colors.to_vec();
    sorted.sort_unstable();
    // Each index as met to its place in the sorted palette.
    let mut remap = [0u32; 256];
    for (index, color) in colors.iter().enumerate() {
        remap[index] = sorted.binary_search(color).unwrap_or(0) as u32;
    }
    bits.put(1, 1);
    bits.put(3, 2);
    bits.put((sorted.len() - 1) as u32, 8);
    let mut deltas = sorted.clone();
    for index in (1..deltas.len()).rev() {
        deltas[index] = subtract_pixels(sorted[index], sorted[index - 1]);
    }
    if work.is_some() {
        dense::write_values(&mut bits, &deltas, deltas.len());
    } else {
        write_image(&mut bits, &deltas, deltas.len(), false, 0, 1);
    }
    let width_bits = match sorted.len() {
        0..=2 => 3,
        3..=4 => 2,
        5..=16 => 1,
        _ => 0,
    };
    let packed_width = width.div_ceil(1 << width_bits);
    let mut packed = vec![0u32; packed_width * height];
    pack_indices(indices, width, width_bits, &remap, &mut packed);
    bits.put(0, 1);
    if let Some(work) = work {
        dense::write_picture(&mut bits, &packed, packed_width, work, threads);
    } else {
        write_image(&mut bits, &packed, packed_width, true, 0, threads);
    }
    bits.finish()
}

/// Whether a picture is drawn, not photographed: most of its pixels are the
/// same as the one before them. Told by one row in eight.
fn is_drawn<Pixel: PartialEq>(pixels: &[Pixel], width: usize) -> bool {
    let mut same = 0;
    let mut seen = 0;
    for row in pixels.chunks_exact(width).step_by(8) {
        same += row.windows(2).filter(|pair| pair[0] == pair[1]).count();
        seen += width;
    }
    same * 2 > seen
}

/// Encodes ARGB pixels, their green subtracted, without a prediction.
fn encode_plain(
    pixels: &[u32],
    width: usize,
    height: usize,
    has_alpha: bool,
    work: dense::Work,
    threads: usize,
) -> Vec<u8> {
    let mut bits = header(width, height, has_alpha);
    bits.put(0b101, 3);
    bits.put(0, 1);
    dense::write_picture(&mut bits, pixels, width, work, threads);
    bits.finish()
}

/// Encodes ARGB pixels as small as this writer can: the predictors and the
/// cross-color transform, or neither, whichever is smaller.
fn encode_dense(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    has_alpha: bool,
    threads: usize,
) -> Vec<u8> {
    subtract_green(pixels);
    let plain = encode_plain(pixels, width, height, has_alpha, DEEP, threads);
    let mut bits = header(width, height, has_alpha);
    bits.put(0b101, 3);
    // The smaller the picture, the smaller the tiles.
    let extra = match width * height {
        0..=200_000 => 0,
        200_001..=1_000_000 => 1,
        _ => 2,
    };
    let (predictor_bits, cross_bits) = (2 + extra, 3 + extra);
    let modes = transforms::predict(pixels, width, predictor_bits, threads);
    bits.put(0b001, 3);
    bits.put(predictor_bits - 2, 3);
    dense::write_values(&mut bits, &modes, width.div_ceil(1 << predictor_bits));
    if let Some(crossed) = transforms::cross(pixels, width, cross_bits, threads) {
        bits.put(0b011, 3);
        bits.put(cross_bits - 2, 3);
        dense::write_values(&mut bits, &crossed, width.div_ceil(1 << cross_bits));
    }
    bits.put(0, 1);
    dense::write_picture(&mut bits, pixels, width, DEEP, threads);
    let predicted = bits.finish();
    if plain.len() < predicted.len() {
        plain
    } else {
        predicted
    }
}

/// Encodes a plane of bytes as the green of an image, without the
/// bitstream's header: what an `ALPH` chunk holds.
pub(super) fn encode_plane(
    plane: &[u8],
    width: usize,
    height: usize,
    is_dense: bool,
    threads: usize,
) -> Vec<u8> {
    let mut places = [None; 256];
    let mut colors = Vec::new();
    for value in plane {
        let place = &mut places[usize::from(*value)];
        if place.is_none() {
            *place = Some(colors.len() as u8);
            colors.push(0xff00_0000 | (u32::from(*value) << 8));
        }
    }
    if colors.len() <= 16 {
        let place = |value: &u8| places[usize::from(*value)].unwrap_or(0);
        let indices: Vec<u8> = plane.iter().map(place).collect();
        let mut stream = encode_indexed(
            &indices,
            &colors,
            width,
            height,
            false,
            is_dense.then_some(DEEP),
            threads,
        );
        // The header is five whole bytes.
        stream.drain(..5.min(stream.len()));
        return stream;
    }
    let green = |value: &u8| 0xff00_0000 | (u32::from(*value) << 8);
    let pixels: Vec<u32> = plane.iter().map(green).collect();
    let mut bits = BitWriter::new();
    bits.put(0, 1);
    if is_dense {
        dense::write_picture(&mut bits, &pixels, width, DEEP, threads);
    } else {
        write_image(&mut bits, &pixels, width, true, 0, threads);
    }
    bits.finish()
}

/// Encodes ARGB pixels of more than 256 colors as a VP8L bitstream:
/// subtract green, the predictor, then the residuals.
fn encode(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    has_alpha: bool,
    effort: Effort,
    threads: usize,
) -> Vec<u8> {
    let mut bits = header(width, height, has_alpha);
    bits.put(1, 1);
    bits.put(2, 2);
    let modes = predictor_residuals(pixels, width, height, effort, threads);
    bits.put(1, 1);
    bits.put(0, 2);
    bits.put(PREDICTOR_BITS - 2, 3);
    write_image(
        &mut bits,
        &modes,
        width.div_ceil(1 << PREDICTOR_BITS),
        false,
        0,
        1,
    );
    bits.put(0, 1);
    write_image(&mut bits, pixels, width, true, CACHE_BITS, threads);
    bits.finish()
}

/// Writes a lossless WebP from rows as a `RowSink`.
///
/// While the image has at most 256 colors its rows are held as a byte
/// per pixel (the palette index); the 257th color turns what is held
/// into ARGB words, and later rows are held that way.
pub struct WebpRows<'a> {
    sink: &'a mut dyn Write,
    width: usize,
    height: usize,
    color: ColorType,
    rows_seen: usize,
    palette: Option<Palette>,
    indices: Vec<u8>,
    /// The last row taken while there is a palette: a row equal to it
    /// repeats its indices.
    previous: Vec<u8>,
    scratch: Vec<u32>,
    pixels: Vec<u32>,
    has_alpha: bool,
    effort: Effort,
    /// Written lossy, at this quality.
    quality: Option<u8>,
    planes: Planes,
}

impl<'a> WebpRows<'a> {
    pub fn new(sink: &'a mut dyn Write) -> WebpRows<'a> {
        WebpRows {
            sink,
            width: 0,
            height: 0,
            color: ColorType::Rgb,
            rows_seen: 0,
            palette: None,
            indices: Vec::new(),
            previous: Vec::new(),
            scratch: Vec::new(),
            pixels: Vec::new(),
            has_alpha: false,
            effort: Effort::Balanced,
            quality: None,
            planes: Planes::default(),
        }
    }

    /// Writes a lossy picture (VP8, 4:2:0 chroma, any alpha kept exactly)
    /// of a quality from 1 to 100, on libwebp's scale, in place of a
    /// lossless one.
    pub fn with_quality(mut self, quality: Option<u8>) -> WebpRows<'a> {
        self.quality = quality;
        self
    }

    /// Sets how hard the encoder works.
    pub fn with_effort(mut self, effort: Effort) -> WebpRows<'a> {
        self.effort = effort;
        self
    }

    fn finish(&mut self) -> io::Result<()> {
        let threads = threads_for(self.width * self.height);
        let is_dense = self.effort == Effort::Max;
        let (width, height, has_alpha) = (self.width, self.height, self.has_alpha);
        let stream = match self.palette.take() {
            Some(palette) => {
                let colors = &palette.colors;
                let indices = std::mem::take(&mut self.indices);
                let work = is_dense.then_some(DEEP);
                let indexed = |work| {
                    encode_indexed(&indices, colors, width, height, has_alpha, work, threads)
                };
                let mut stream = indexed(work);
                // Text and drawings repeat themselves from far above, which
                // the quick way does not see. It pays where there is a good
                // deal written of each pixel, and not in a dithered
                // photograph, where it takes many times as long for a tenth.
                if self.effort == Effort::Balanced
                    && stream.len() * 64 > width * height
                    && is_drawn(&indices, width)
                {
                    let other = indexed(Some(LIGHT));
                    if other.len() < stream.len() {
                        stream = other;
                    }
                }
                if is_dense && colors.len() > 16 {
                    // Few enough colors for a palette may still be smooth.
                    let color = |index: &u8| colors[usize::from(*index)];
                    let mut pixels: Vec<u32> = indices.iter().map(color).collect();
                    let other = encode_dense(&mut pixels, width, height, has_alpha, threads);
                    if other.len() < stream.len() {
                        other
                    } else {
                        stream
                    }
                } else {
                    stream
                }
            }
            None => {
                let mut pixels = std::mem::take(&mut self.pixels);
                if is_dense {
                    encode_dense(&mut pixels, width, height, has_alpha, threads)
                } else {
                    // As above, for drawings of more colors than a palette's.
                    let is_drawn = self.effort == Effort::Balanced && is_drawn(&pixels, width);
                    let mut copy = if is_drawn { pixels.clone() } else { Vec::new() };
                    let stream =
                        encode(&mut pixels, width, height, has_alpha, self.effort, threads);
                    if is_drawn && stream.len() * 64 > width * height {
                        subtract_green(&mut copy);
                        let work = LIGHT;
                        let other = encode_plain(&copy, width, height, has_alpha, work, threads);
                        if other.len() < stream.len() {
                            other
                        } else {
                            stream
                        }
                    } else {
                        stream
                    }
                }
            }
        };
        let padded = stream.len() + (stream.len() & 1);
        let mut head = Vec::with_capacity(20);
        head.extend_from_slice(b"RIFF");
        head.extend_from_slice(&((4 + 8 + padded) as u32).to_le_bytes());
        head.extend_from_slice(b"WEBPVP8L");
        head.extend_from_slice(&(stream.len() as u32).to_le_bytes());
        self.sink.write_all(&head)?;
        self.sink.write_all(&stream)?;
        if stream.len() & 1 == 1 {
            self.sink.write_all(&[0])?;
        }
        self.sink.flush()
    }

    /// Converts one row to ARGB words in `target`, noting alpha.
    fn argb_row(&mut self, pixels: &[u8], target: &mut [u32]) {
        match self.color {
            ColorType::Gray => {
                for (argb, value) in target.iter_mut().zip(pixels) {
                    let v = u32::from(*value);
                    *argb = 0xff00_0000 | (v << 16) | (v << 8) | v;
                }
            }
            ColorType::GrayAlpha => {
                let mut opaque = true;
                for (argb, cell) in target.iter_mut().zip(pixels.chunks_exact(2)) {
                    let v = u32::from(cell[0]);
                    let a = u32::from(cell[1]);
                    opaque &= a == 255;
                    *argb = (a << 24) | (v << 16) | (v << 8) | v;
                }
                self.has_alpha |= !opaque;
            }
            ColorType::Rgb => {
                // Four bytes read as one word and the next pixel's red
                // shifted out: one load a pixel, not three. The last
                // pixel has no byte after it.
                let words = pixels.windows(4).step_by(3);
                for (argb, cell) in target.iter_mut().zip(words) {
                    let word = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]);
                    *argb = 0xff00_0000 | (word >> 8);
                }
                let last = pixels.chunks_exact(3).last();
                if let Some((argb, cell)) = target.last_mut().zip(last) {
                    *argb = u32::from_be_bytes([0xff, cell[0], cell[1], cell[2]]);
                }
            }
            ColorType::Rgba => {
                let mut opaque = true;
                for (argb, cell) in target.iter_mut().zip(pixels.chunks_exact(4)) {
                    let word = u32::from_be_bytes([cell[0], cell[1], cell[2], cell[3]]);
                    opaque &= word & 0xff == 0xff;
                    *argb = word.rotate_right(8);
                }
                self.has_alpha |= !opaque;
            }
        }
    }

    /// Indexes a row held in `scratch` while the colors fit a palette;
    /// on the 257th color, turns the rows held so far and this one into
    /// ARGB words.
    fn index_row(&mut self) {
        let Some(palette) = self.palette.as_mut() else {
            return;
        };
        let row_start = self.indices.len();
        self.indices.resize(row_start + self.width, 0);
        // The row's indices written into a slice with the last color in
        // locals: a push per pixel through `self` reloaded the vector's
        // length every time.
        let targets = &mut self.indices[row_start..];
        let mut last_color = self.scratch[0];
        let mut last_index = palette.index(last_color);
        let mut overflow = last_index.is_none();
        if !overflow {
            for (target, pixel) in targets.iter_mut().zip(&self.scratch) {
                if *pixel != last_color {
                    last_color = *pixel;
                    last_index = palette.index(last_color);
                    if last_index.is_none() {
                        overflow = true;
                        break;
                    }
                }
                *target = last_index.unwrap_or(0);
            }
        }
        if overflow {
            // The 257th color: what is held becomes ARGB words.
            self.indices.truncate(row_start);
            let colors = &palette.colors;
            self.pixels = Vec::with_capacity(self.width * self.height);
            self.pixels
                .extend(self.indices.iter().map(|index| colors[usize::from(*index)]));
            self.pixels.extend_from_slice(&self.scratch);
            self.indices = Vec::new();
            self.palette = None;
        }
    }
}

impl RowSink for WebpRows<'_> {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> io::Result<()> {
        let (most, message) = if self.quality.is_some() {
            (16_383, "lossy WebP holds 1 to 16383 pixels on a side")
        } else {
            (16_384, "WebP holds 1 to 16384 pixels on a side")
        };
        if width == 0 || height == 0 || width > most || height > most {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
        }
        self.width = width as usize;
        self.height = height as usize;
        self.color = color;
        self.rows_seen = 0;
        if self.quality.is_some() {
            self.planes = Planes::new(self.width, self.height, color);
            return Ok(());
        }
        self.palette = Some(Palette::new());
        self.indices = Vec::with_capacity(self.width * self.height);
        self.previous = Vec::new();
        self.scratch = vec![0; self.width];
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
        if let Some(quality) = self.quality {
            let threads = threads_for(self.width * self.height);
            if self.planes.row(pixels, threads) {
                let mut planes = std::mem::take(&mut self.planes);
                let file = super::encode::encode_file(&mut planes, quality, self.effort, threads)?;
                self.sink.write_all(&file)?;
                self.sink.flush()?;
            }
            return Ok(());
        }
        if self.palette.is_some() && self.previous == pixels {
            // Flat images repeat rows: the same bytes are the same
            // indices (and no new alpha).
            let end = self.indices.len();
            self.indices.extend_from_within(end - self.width..);
        } else if self.palette.is_some() {
            let mut scratch = std::mem::take(&mut self.scratch);
            self.argb_row(pixels, &mut scratch);
            self.scratch = scratch;
            self.index_row();
            self.previous.clear();
            self.previous.extend_from_slice(pixels);
        } else {
            let start = self.pixels.len();
            self.pixels.resize(start + self.width, 0);
            let mut target = std::mem::take(&mut self.pixels);
            self.argb_row(pixels, &mut target[start..]);
            self.pixels = target;
        }
        self.rows_seen += 1;
        if self.rows_seen == self.height {
            self.finish()?;
        }
        Ok(())
    }
}

/// Writes a whole image as lossless WebP.
pub fn write_webp(image: &crate::image::Image, sink: &mut dyn Write) -> io::Result<()> {
    write_webp_with(image, sink, Effort::Balanced)
}

/// Writes a whole image as lossless WebP at `effort`.
pub fn write_webp_with(
    image: &crate::image::Image,
    sink: &mut dyn Write,
    effort: Effort,
) -> io::Result<()> {
    let mut rows = WebpRows::new(sink).with_effort(effort);
    rows.start(image.width, image.height, image.color)?;
    for y in 0..image.height {
        rows.row(image.row(y))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Image;
    use crate::io::webp::read_webp;

    /// The next of a fixed stream of numbers.
    fn next(state: &mut u32) -> u32 {
        *state ^= *state << 13;
        *state ^= *state >> 17;
        *state ^= *state << 5;
        *state
    }

    /// A VP8L bitstream in its RIFF container.
    fn container(stream: &[u8]) -> Vec<u8> {
        let padded = stream.len() + (stream.len() & 1);
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&((4 + 8 + padded) as u32).to_le_bytes());
        file.extend_from_slice(b"WEBPVP8L");
        file.extend_from_slice(&(stream.len() as u32).to_le_bytes());
        file.extend_from_slice(stream);
        file.resize(20 + padded, 0);
        file
    }

    /// An image's pixels as ARGB.
    fn argb(image: &Image) -> Vec<u32> {
        let cells = image.pixels.chunks_exact(image.color.channels());
        cells
            .map(|cell| match image.color {
                ColorType::Gray => u32::from_be_bytes([255, cell[0], cell[0], cell[0]]),
                ColorType::GrayAlpha => u32::from_be_bytes([cell[1], cell[0], cell[0], cell[0]]),
                ColorType::Rgb => u32::from_be_bytes([255, cell[0], cell[1], cell[2]]),
                ColorType::Rgba => u32::from_be_bytes([cell[3], cell[0], cell[1], cell[2]]),
            })
            .collect()
    }

    /// What a WebP file decodes to, as ARGB.
    fn decoded(file: &[u8]) -> Vec<u32> {
        let (image, _) = read_webp(file).expect("the file decodes");
        argb(&image)
    }

    const WIDTH: usize = 641;
    const HEIGHT: usize = 420;

    /// A smooth image with noise: literals, with few runs or cache hits.
    fn photo() -> Vec<u32> {
        let mut state = 7;
        (0..WIDTH * HEIGHT)
            .map(|at| {
                let (x, y) = ((at % WIDTH) as u32, (at / WIDTH) as u32);
                let grain = next(&mut state) & 0x0003_0703;
                (0xff00_0000 | ((x / 3) << 16) | ((y / 2) << 8) | ((x + y) / 5)) ^ grain
            })
            .collect()
    }

    /// Two thousand colors at no pattern, some transparent: the color
    /// cache hits everywhere, across the parts' starts too.
    fn confetti() -> Vec<u32> {
        let mut state = 99;
        let colors: Vec<u32> = (0..2000).map(|_| next(&mut state)).collect();
        (0..WIDTH * HEIGHT)
            .map(|_| colors[(next(&mut state) % 97 * (next(&mut state) % 21)) as usize])
            .collect()
    }

    /// Blocks of one color each (more than 256 of them) under a few rows
    /// of noise: copies of both kinds, up to the longest, and stretches
    /// where no part can start.
    fn blocks() -> Vec<u32> {
        let mut state = 3;
        (0..WIDTH * HEIGHT)
            .map(|at| {
                let (x, y) = ((at % WIDTH) as u32, (at / WIDTH) as u32);
                if y % 90 < 3 {
                    return 0xff00_0000 | (next(&mut state) & 0x00ff_ffff);
                }
                0xff00_0000 | ((x / 37) * 0x0003_0509) ^ ((y / 20) * 0x0001_1100)
            })
            .collect()
    }

    #[test]
    fn any_number_of_threads_writes_the_same_bytes() {
        let images = [(photo(), false), (confetti(), true), (blocks(), false)];
        for (pixels, has_alpha) in &images {
            for effort in [Effort::Fast, Effort::Balanced, Effort::Max] {
                let encode_on = |threads: usize| {
                    let mut residuals = pixels.clone();
                    encode(&mut residuals, WIDTH, HEIGHT, *has_alpha, effort, threads)
                };
                let alone = encode_on(1);
                assert_eq!(&decoded(&container(&alone)), pixels);
                for threads in [2, 3, 4, 9] {
                    assert!(encode_on(threads) == alone, "{threads} threads, {effort:?}");
                }
            }
        }
    }

    /// Without the predictor the pixels reach the color cache as they
    /// are, so most of a part's first looks find what the part before
    /// stored.
    #[test]
    fn the_color_cache_carries_from_part_to_part() {
        let pixels = confetti();
        let write_on = |threads: usize| {
            let mut bits = header(WIDTH, HEIGHT, true);
            bits.put(0, 1);
            write_image(&mut bits, &pixels, WIDTH, true, CACHE_BITS, threads);
            bits.finish()
        };
        let alone = write_on(1);
        assert_eq!(decoded(&container(&alone)), pixels);
        for threads in [2, 3, 4] {
            assert!(write_on(threads) == alone, "{threads} threads");
        }
    }

    #[test]
    fn indexed_images_pack_the_same_on_any_number_of_threads() {
        for count in [2usize, 3, 4, 5, 16, 17, 200] {
            let mut state = count as u32;
            let colors: Vec<u32> = (0..count as u32)
                .map(|index| 0xff00_0000 | (index * 0x0001_0307) ^ 0x0055_0000)
                .collect();
            // Rows of noise, rows that repeat, and rows of runs.
            let mut indices: Vec<u8> = Vec::new();
            for y in 0..HEIGHT {
                if y % 7 == 3 && y > 0 {
                    indices.extend_from_within((y - 1) * WIDTH..);
                } else if y % 5 == 0 {
                    indices.extend((0..WIDTH).map(|x| ((x / 50 + y) % count) as u8));
                } else {
                    indices.extend((0..WIDTH).map(|_| (next(&mut state) as usize % count) as u8));
                }
            }
            let expected: Vec<u32> = indices
                .iter()
                .map(|index| colors[usize::from(*index)])
                .collect();
            let alone = encode_indexed(&indices, &colors, WIDTH, HEIGHT, false, None, 1);
            assert_eq!(decoded(&container(&alone)), expected, "{count} colors");
            for threads in [2, 4] {
                let together =
                    encode_indexed(&indices, &colors, WIDTH, HEIGHT, false, None, threads);
                assert!(together == alone, "{count} colors, {threads} threads");
            }
        }
    }

    #[test]
    fn parts_start_where_no_copy_reaches() {
        let pixels = blocks();
        let starts = part_starts(&pixels, WIDTH, 4);
        assert!(starts.len() > 1);
        assert_eq!(starts[0], 0);
        for pair in starts.windows(2) {
            let at = pair[1];
            assert!(pair[0] < at);
            assert_ne!(pixels[at], pixels[at - 1]);
            assert_ne!(pixels[at], pixels[at - WIDTH]);
        }
        let flat = vec![0xff12_3456u32; WIDTH * HEIGHT];
        assert_eq!(part_starts(&flat, WIDTH, 4), [0]);
    }

    #[test]
    fn rows_of_every_kind_and_width_round_trip() {
        let kinds = [
            ColorType::Gray,
            ColorType::GrayAlpha,
            ColorType::Rgb,
            ColorType::Rgba,
        ];
        for color in kinds {
            for (width, height) in [(1u32, 1u32), (1, 40), (2, 3), (5, 300), (33, 17), (700, 2)] {
                for palette in [false, true] {
                    let mut state = width * 31 + height;
                    let mut image = Image::new(width, height, color);
                    for byte in image.pixels.iter_mut() {
                        let value = next(&mut state);
                        *byte = if palette {
                            (value % 3 * 100) as u8
                        } else {
                            value as u8
                        };
                    }
                    // A row that repeats the row above.
                    let row = width as usize * color.channels();
                    if height > 2 {
                        image.pixels.copy_within(row..2 * row, 2 * row);
                    }
                    let mut file = Vec::new();
                    write_webp(&image, &mut file).expect("the image is written");
                    assert_eq!(decoded(&file), argb(&image), "{color:?} {width}x{height}");
                }
            }
        }
    }
}
