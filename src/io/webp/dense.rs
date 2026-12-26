//! The smallest lossless WebP this writer makes (`--effort max`): copies
//! from anywhere above chosen by what everything costs, prefix codes of
//! their own for the parts of the picture that differ, the cross-color
//! transform, and every predictor. Slow, on every thread there is; the
//! bytes are the same for any number of them.
//!
//! The work is in stretches of `STRETCH` pixels, each parsed by itself
//! (no copy crosses from one into the next, though it may copy from any
//! before it).

use super::lossless::DISTANCE_MAP;
use super::writer::{BitWriter, Code, Task, prefix_encode, run_all, write_code};

const STRETCH: usize = 1 << 19;
const MOST_COPY: usize = 4096;
/// The symbols of the green alphabet before the color cache's.
const GREENS: usize = 256 + 24;
const DISTANCES: usize = 40;
/// The most tiles the sets of codes are chosen for.
const MOST_TILES: usize = 8192;
/// Costs are in 1/256 of a bit.
const BIT: f32 = 256.0;

/// How much is tried.
#[derive(Clone, Copy)]
pub(super) struct Work {
    /// How many earlier places are looked at for the longest copy.
    tries: usize,
    /// How many of the nearest distances are.
    near: usize,
    /// How many sizes of tile are tried for sets of codes of their own;
    /// with none the picture has one set.
    sizes: u32,
    /// How often the picture is parsed again by what the parse before made
    /// of the costs.
    rounds: usize,
    /// A copy at least this long is taken without a look at others.
    greedy: u32,
    /// The sizes of the color cache that are tried, in bits.
    caches: &'static [u32],
}

/// For `--effort max`.
pub(super) const DEEP: Work = Work {
    tries: 96,
    near: 24,
    sizes: 2,
    rounds: 2,
    greedy: u32::MAX,
    caches: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
};

/// For drawings and text at the default effort.
pub(super) const LIGHT: Work = Work {
    tries: 16,
    near: 8,
    sizes: 0,
    rounds: 0,
    greedy: 64,
    caches: &[0, 6, 10],
};

/// Runs `work` on every index below `count` on up to `threads` threads and
/// returns what it makes in order.
fn map_all<T: Send>(count: usize, threads: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let mut out: Vec<Option<T>> = (0..count).map(|_| None).collect();
    if threads <= 1 || crate::threads::NONE {
        for (index, slot) in out.iter_mut().enumerate() {
            *slot = Some(work(index));
        }
    } else {
        // Whichever is free takes the next.
        let slots: Vec<_> = out.iter_mut().map(std::sync::Mutex::new).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let tasks: Vec<Task> = (0..threads.min(count))
            .map(|_| -> Task {
                Box::new(|| {
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(slot) = slots.get(index) else {
                            break;
                        };
                        let made = work(index);
                        if let Ok(mut slot) = slot.lock() {
                            **slot = Some(made);
                        }
                    }
                })
            })
            .collect();
        run_all(tasks);
    }
    out.into_iter().flatten().collect()
}

// -------------------------------------------------------------- matches

/// A copy: how many pixels, from how far back. A length under two is none.
#[derive(Clone, Copy, Default)]
struct Copy {
    length: u32,
    distance: u32,
}

/// The place of the pixels at `at` and after it in the table of chains.
#[inline(always)]
fn pair_hash(pixels: &[u32], at: usize, bits: u32) -> usize {
    let (one, two) = (u64::from(pixels[at]), u64::from(pixels[at + 1]));
    let mixed = (one | (two << 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (mixed >> (64 - bits)) as usize
}

const NOWHERE: u32 = u32::MAX;

/// For each pixel the last one before it with the same hash.
fn chains(pixels: &[u32]) -> Vec<u32> {
    let bits = pixels.len().max(2).ilog2().clamp(8, 18);
    let mut heads = vec![NOWHERE; 1 << bits];
    let mut chain = vec![NOWHERE; pixels.len()];
    let mut run = 0usize;
    for at in 0..pixels.len().saturating_sub(1) {
        // Long runs of one color would fill a chain with themselves: only
        // their beginnings and ends are in it.
        run = if at > 0 && pixels[at] == pixels[at - 1] && pixels[at + 1] == pixels[at] {
            run + 1
        } else {
            0
        };
        if run > 8 {
            chain[at] = at as u32 - 1;
            continue;
        }
        let slot = &mut heads[pair_hash(pixels, at, bits)];
        chain[at] = *slot;
        *slot = at as u32;
    }
    chain
}

/// How many pixels from `one` and from `other` on are the same.
#[inline(always)]
fn common(pixels: &[u32], one: usize, other: usize, most: usize) -> usize {
    let (one, other) = (&pixels[one..one + most], &pixels[other..other + most]);
    let mut length = 0;
    for (one, other) in one.chunks_exact(8).zip(other.chunks_exact(8)) {
        if one != other {
            break;
        }
        length += 8;
    }
    while length < most && one[length] == other[length] {
        length += 1;
    }
    length
}

/// The longest copy for each pixel of a stretch, from anywhere the window
/// reaches.
fn longest_copies(
    pixels: &[u32],
    chain: &[u32],
    start: usize,
    end: usize,
    tries: usize,
) -> Vec<Copy> {
    const WINDOW: usize = (1 << 20) - 120;
    let mut out = vec![Copy::default(); end - start];
    let mut at = end;
    while at > start {
        at -= 1;
        let most = (end - at).min(MOST_COPY);
        // The copy after this pixel's, one pixel longer, needs no search.
        if let Some(next) = out.get(at + 1 - start).copied() {
            let distance = next.distance as usize;
            if next.length > 32 && distance <= at && pixels[at] == pixels[at - distance] {
                out[at - start] = Copy {
                    length: (next.length + 1).min(most as u32),
                    distance: next.distance,
                };
                continue;
            }
        }
        let mut best = Copy::default();
        let mut from = chain[at];
        let mut left = tries;
        while from != NOWHERE && left > 0 {
            let place = from as usize;
            if at - place > WINDOW {
                break;
            }
            let length = best.length as usize;
            if length < most
                && pixels[place + length] == pixels[at + length]
                && pixels[place] == pixels[at]
            {
                let length = common(pixels, place, at, most);
                if length > best.length as usize {
                    best = Copy {
                        length: length as u32,
                        distance: (at - place) as u32,
                    };
                    if length == most {
                        break;
                    }
                }
            }
            from = chain[place];
            left -= 1;
        }
        out[at - start] = best;
    }
    out
}

/// The codes of the distances to the pixels nearby, by how far left and up
/// those are.
struct Nearby {
    width: usize,
    codes: [[u8; 17]; 8],
}

impl Nearby {
    fn new(width: usize) -> Nearby {
        let mut codes = [[0u8; 17]; 8];
        for (index, (across, down)) in DISTANCE_MAP.iter().enumerate() {
            let row = usize::from(down.unsigned_abs());
            codes[row][(8 - i32::from(*across)) as usize] = index as u8 + 1;
        }
        Nearby { width, codes }
    }

    /// The code a distance is written as.
    #[inline(always)]
    fn code(&self, distance: usize) -> usize {
        let (down, across) = (distance / self.width, distance % self.width);
        if down < 8 && across <= 8 {
            let code = self.codes[down][8 - across];
            if code > 0 {
                return usize::from(code);
            }
        }
        if down < 7 && across + 8 > self.width {
            let code = self.codes[down + 1][8 + self.width - across];
            if code > 0 {
                return usize::from(code);
            }
        }
        distance + 120
    }

    /// The nearest distances, the cheapest to say first.
    fn distances(&self, count: usize) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::with_capacity(count);
        for (across, down) in DISTANCE_MAP.iter().take(count) {
            let distance = i64::from(*across) + i64::from(*down) * self.width as i64;
            let distance = distance.max(1) as usize;
            if !out.contains(&distance) {
                out.push(distance);
            }
        }
        out
    }
}

/// For each pixel of a stretch the longest copy from one of the `near`
/// distances; of the same length, the one that is cheapest to say.
fn near_copies(pixels: &[u32], near: &[usize], start: usize, end: usize) -> Vec<Copy> {
    let mut out = vec![Copy::default(); end - start];
    for distance in near {
        let first = start.max(*distance);
        if first >= end {
            continue;
        }
        let mut run = 0u32;
        let ahead = &pixels[first..end];
        let behind = &pixels[first - distance..end - distance];
        let cells = out[first - start..].iter_mut();
        for ((cell, one), other) in cells.zip(ahead).zip(behind).rev() {
            run = if one == other {
                (run + 1).min(MOST_COPY as u32)
            } else {
                0
            };
            if run > cell.length {
                *cell = Copy {
                    length: run,
                    distance: *distance as u32,
                };
            }
        }
    }
    out
}

// ---------------------------------------------------------------- costs

/// How often each symbol of the five codes is used.
#[derive(Clone)]
struct Counts {
    /// Green, lengths and the color cache; red; blue; alpha; distances.
    counts: Vec<u32>,
    greens: usize,
}

impl Counts {
    fn new(cache_bits: u32) -> Counts {
        let cache = if cache_bits > 0 { 1 << cache_bits } else { 0 };
        let greens = GREENS + cache;
        Counts {
            counts: vec![0; greens + 768 + DISTANCES],
            greens,
        }
    }

    fn spans(&self) -> [std::ops::Range<usize>; 5] {
        let green = self.greens;
        [
            0..green,
            green..green + 256,
            green + 256..green + 512,
            green + 512..green + 768,
            green + 768..green + 768 + DISTANCES,
        ]
    }

    fn add(&mut self, other: &Counts) {
        for (sum, count) in self.counts.iter_mut().zip(&other.counts) {
            *sum += *count;
        }
    }
}

/// The logarithms to base two of 1 to 2 in steps of 1/2048, worked out by
/// squaring: the same on every machine, which a library's are not.
static LOGARITHMS: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();

/// The logarithm to base two of `value`, one at least, to about 1/1500.
#[inline(always)]
pub(super) fn log2(value: u32) -> f32 {
    let table = LOGARITHMS.get_or_init(|| {
        (0..2048)
            .map(|index| {
                let mut mantissa = 1.0 + f64::from(index) / 2048.0;
                let mut out = 0.0f64;
                let mut worth = 0.5f64;
                for _ in 0..24 {
                    mantissa *= mantissa;
                    if mantissa >= 2.0 {
                        mantissa /= 2.0;
                        out += worth;
                    }
                    worth /= 2.0;
                }
                out as f32
            })
            .collect()
    });
    let whole = value.max(1).ilog2();
    let index = ((u64::from(value) << 32 >> whole) >> 21) as usize & 2047;
    whole as f32 + table[index]
}

/// `count * log2(count)`.
#[inline(always)]
fn weighed(count: u32) -> f32 {
    if count < 2 {
        0.0
    } else {
        count as f32 * log2(count)
    }
}

/// About how many bits the symbols `counts` counts take, and their code.
fn code_bits(counts: impl Iterator<Item = u32>) -> f32 {
    let mut total = 0u32;
    let mut sum = 0.0;
    let mut used = 0u32;
    let mut changes = 0u32;
    let mut before = false;
    for count in counts {
        total += count;
        sum += weighed(count);
        let is_used = count > 0;
        used += u32::from(is_used);
        changes += u32::from(is_used != before);
        before = is_used;
    }
    match used {
        0 | 1 => 12.0,
        2 => 20.0 + total as f32,
        _ => {
            let bits = weighed(total) - sum;
            // Prefix codes are whole bits: a little over the entropy.
            bits.max(total as f32) + 45.0 + used as f32 * 3.3 + changes as f32 * 2.0
        }
    }
}

fn counts_bits(counts: &Counts) -> f32 {
    let spans = counts.spans();
    spans
        .into_iter()
        .map(|span| code_bits(counts.counts[span].iter().copied()))
        .sum()
}

fn joined_bits(one: &Counts, other: &Counts) -> f32 {
    let spans = one.spans();
    spans
        .into_iter()
        .map(|span| {
            let pairs = one.counts[span.clone()].iter().zip(&other.counts[span]);
            code_bits(pairs.map(|(one, other)| one + other))
        })
        .sum()
}

/// What each symbol costs, as counts foretell it.
struct Costs {
    symbols: Vec<u32>,
    greens: usize,
}

impl Costs {
    fn new(counts: &Counts) -> Costs {
        let mut symbols = vec![0u32; counts.counts.len()];
        for span in counts.spans() {
            let own = &counts.counts[span.clone()];
            let total: u32 = own.iter().sum();
            let used = own.iter().filter(|count| **count > 0).count();
            if used <= 1 {
                // One symbol takes no bits; another would need a code.
                for (cost, count) in symbols[span].iter_mut().zip(own) {
                    *cost = if *count > 0 { 0 } else { 14 << 8 };
                }
                continue;
            }
            let whole = log2(total);
            for (cost, count) in symbols[span].iter_mut().zip(own) {
                let bits = if *count > 0 {
                    (whole - log2(*count)).max(1.0)
                } else {
                    whole + 2.0
                };
                *cost = (bits * BIT) as u32;
            }
        }
        Costs {
            symbols,
            greens: counts.greens,
        }
    }

    #[inline(always)]
    fn literal(&self, pixel: u32) -> u32 {
        let [blue, green, red, alpha] = pixel.to_le_bytes();
        let others = &self.symbols[self.greens..self.greens + 768];
        self.symbols[usize::from(green)]
            + others[usize::from(red)]
            + others[256 + usize::from(blue)]
            + others[512 + usize::from(alpha)]
    }

    #[inline(always)]
    fn length(&self, length: usize) -> u32 {
        let (symbol, _, extra) = prefix_encode(length);
        self.symbols[256 + symbol] + (extra << 8)
    }

    #[inline(always)]
    fn distance(&self, code: usize) -> u32 {
        let (symbol, _, extra) = prefix_encode(code);
        self.symbols[self.greens + 768 + symbol.min(DISTANCES - 1)] + (extra << 8)
    }
}

/// A pixel's place in a color cache of `bits`.
#[inline(always)]
fn cache_index(argb: u32, bits: u32) -> usize {
    (0x1e35_a7bd_u32.wrapping_mul(argb) >> (32 - bits)) as usize
}

/// Which pixels the color cache holds when their turn comes: it takes in
/// every pixel, so that is known before anything is chosen.
fn cache_hits(pixels: &[u32], bits: u32) -> Vec<bool> {
    if bits == 0 {
        return Vec::new();
    }
    let mut cache = vec![0u32; 1 << bits];
    pixels
        .iter()
        .map(|pixel| {
            let slot = &mut cache[cache_index(*pixel, bits)];
            let hit = *slot == *pixel;
            *slot = *pixel;
            hit
        })
        .collect()
}

// ---------------------------------------------------------------- parse

/// A step of a stretch: a pixel (of length one) or a copy.
type Step = Copy;

/// Everything a parse reads that does not change from one to the next.
struct Input<'a> {
    pixels: &'a [u32],
    width: usize,
    nearby: Nearby,
    /// A copy at least this long is taken without a look at others.
    greedy: u32,
    /// Of each stretch, the longest copies and the best from nearby.
    copies: Vec<[Vec<Copy>; 2]>,
}

/// Which set of codes each tile of the picture uses.
struct Groups {
    bits: u32,
    wide: usize,
    of_tile: Vec<u16>,
}

impl Groups {
    fn tiles(width: usize, height: usize, bits: u32) -> (usize, usize) {
        let size = 1 << bits;
        (width.div_ceil(size), height.div_ceil(size))
    }
}

/// Chooses the steps through a stretch that cost the least.
fn parse(
    input: &Input,
    stretch: usize,
    hits: &[bool],
    cache_bits: u32,
    costs: &[Costs],
    groups: &Groups,
) -> Vec<Step> {
    let start = stretch * STRETCH;
    let end = (start + STRETCH).min(input.pixels.len());
    let count = end - start;
    let lengths: Vec<Vec<u32>> = costs
        .iter()
        .map(|costs| (0..=MOST_COPY).map(|n| costs.length(n.max(1))).collect())
        .collect();
    let mut best = vec![u32::MAX; count + 1];
    let mut steps = vec![Step::default(); count + 1];
    best[0] = 0;
    let [far, near] = &input.copies[stretch];
    let (mut x, mut y) = (start % input.width, start / input.width);
    let mut at = 0;
    while at < count {
        let group =
            usize::from(groups.of_tile[(y >> groups.bits) * groups.wide + (x >> groups.bits)]);
        let costs = &costs[group];
        let lengths = &lengths[group];
        let pixel = input.pixels[start + at];
        let before = best[at];
        let is_held = cache_bits > 0 && hits[start + at];
        let cost = if is_held {
            costs.symbols[GREENS + cache_index(pixel, cache_bits)]
        } else {
            costs.literal(pixel)
        };
        if before + cost < best[at + 1] {
            best[at + 1] = before + cost;
            steps[at + 1] = Step {
                length: 1,
                distance: 0,
            };
        }
        let (far, near) = (far[at], near[at]);
        let longest = if near.length >= far.length { near } else { far };
        if longest.length >= input.greedy {
            // So long a copy is taken whole: nothing within it is looked at.
            let length = longest.length as usize;
            let said = costs.distance(input.nearby.code(longest.distance as usize));
            let cost = before + said + lengths[length];
            if cost < best[at + length] {
                best[at + length] = cost;
                steps[at + length] = longest;
            }
            at += length;
            (x, y) = ((start + at) % input.width, (start + at) / input.width);
            continue;
        }
        for copy in [far, near] {
            let most = copy.length as usize;
            if most < 2 {
                continue;
            }
            let said = costs.distance(input.nearby.code(copy.distance as usize));
            let before = before + said;
            let mut consider = |length: usize| {
                let cost = before + lengths[length];
                if cost < best[at + length] {
                    best[at + length] = cost;
                    steps[at + length] = Step {
                        length: length as u32,
                        distance: copy.distance,
                    };
                }
            };
            for length in 2..=most.min(24) {
                consider(length);
            }
            // Of the longer ones, those a symbol of lengths ends with.
            let mut length = 24;
            while length < most {
                let step = (length.ilog2() - 1).max(1);
                length = ((length >> step) + 1) << step;
                consider(length.min(most));
            }
        }
        at += 1;
        x += 1;
        if x == input.width {
            x = 0;
            y += 1;
        }
    }
    let mut out = Vec::new();
    let mut at = count;
    while at > 0 {
        let step = steps[at];
        out.push(step);
        at -= step.length as usize;
    }
    out.reverse();
    out
}

/// Goes through a stretch's steps: `see(place, pixel or copy)`.
fn walk(stretch: usize, steps: &[Step], mut see: impl FnMut(usize, Step)) {
    let mut at = stretch * STRETCH;
    for step in steps {
        see(at, *step);
        at += step.length as usize;
    }
}

struct Coder<'a> {
    input: Input<'a>,
    height: usize,
    threads: usize,
    hits: Vec<bool>,
    cache_bits: u32,
}

impl Coder<'_> {
    fn stretches(&self) -> usize {
        self.input.pixels.len().div_ceil(STRETCH)
    }

    fn parse_all(&self, costs: &[Costs], groups: &Groups) -> Vec<Vec<Step>> {
        map_all(self.stretches(), self.threads, |stretch| {
            parse(
                &self.input,
                stretch,
                &self.hits,
                self.cache_bits,
                costs,
                groups,
            )
        })
    }

    #[inline(always)]
    fn count(&self, counts: &mut Counts, at: usize, step: Step) {
        let greens = counts.greens;
        let counts = &mut counts.counts[..];
        if step.distance > 0 {
            counts[256 + prefix_encode(step.length as usize).0] += 1;
            let code = self.input.nearby.code(step.distance as usize);
            counts[greens + 768 + prefix_encode(code).0.min(DISTANCES - 1)] += 1;
            return;
        }
        let pixel = self.input.pixels[at];
        if self.cache_bits > 0 && self.hits[at] {
            counts[GREENS + cache_index(pixel, self.cache_bits)] += 1;
            return;
        }
        let [blue, green, red, alpha] = pixel.to_le_bytes();
        counts[usize::from(green)] += 1;
        counts[greens + usize::from(red)] += 1;
        counts[greens + 256 + usize::from(blue)] += 1;
        counts[greens + 512 + usize::from(alpha)] += 1;
    }

    /// Each tile's counts.
    fn tile_counts(&self, steps: &[Vec<Step>], bits: u32) -> Vec<Counts> {
        let width = self.input.width;
        let (wide, high) = Groups::tiles(width, self.height, bits);
        let mut out = vec![Counts::new(self.cache_bits); wide * high];
        for (stretch, steps) in steps.iter().enumerate() {
            walk(stretch, steps, |at, step| {
                let tile = ((at / width) >> bits) * wide + ((at % width) >> bits);
                self.count(&mut out[tile], at, step);
            });
        }
        out
    }

    fn whole_counts(&self, steps: &[Vec<Step>]) -> Counts {
        let mut out = Counts::new(self.cache_bits);
        for (stretch, steps) in steps.iter().enumerate() {
            walk(stretch, steps, |at, step| self.count(&mut out, at, step));
        }
        out
    }
}

/// The size of the color cache that suits the pixels no copy covers.
fn best_cache(input: &Input, steps: &[Vec<Step>], caches: &[u32], threads: usize) -> u32 {
    let sizes = map_all(caches.len(), threads, |place| {
        let bits = caches[place];
        let hits = cache_hits(input.pixels, bits);
        let mut counts = Counts::new(bits);
        let greens = counts.greens;
        for (stretch, steps) in steps.iter().enumerate() {
            walk(stretch, steps, |at, step| {
                let counts = &mut counts.counts;
                let pixel = input.pixels[at];
                if step.distance > 0 {
                    counts[256 + prefix_encode(step.length as usize).0] += 1;
                } else if bits > 0 && hits[at] {
                    counts[GREENS + cache_index(pixel, bits)] += 1;
                } else {
                    let [blue, green, red, alpha] = pixel.to_le_bytes();
                    counts[usize::from(green)] += 1;
                    counts[greens + usize::from(red)] += 1;
                    counts[greens + 256 + usize::from(blue)] += 1;
                    counts[greens + 512 + usize::from(alpha)] += 1;
                }
            });
        }
        counts_bits(&counts)
    });
    let mut best = (f32::MAX, 0);
    for (bits, size) in caches.iter().zip(&sizes) {
        if *size < best.0 {
            best = (*size, *bits);
        }
    }
    best.1
}

// -------------------------------------------------------------- grouping

/// A tile's counts that are not zero.
struct Sparse(Vec<(u32, u32)>);

/// Puts tiles alike in what they hold into groups that share their codes.
fn group(tiles: &[Counts], threads: usize) -> (Vec<u16>, Vec<Counts>) {
    const MOST_SEEDS: usize = 96;
    let empty = Counts {
        counts: vec![0; tiles[0].counts.len()],
        greens: tiles[0].greens,
    };
    let sparse: Vec<Sparse> = tiles
        .iter()
        .map(|tile| {
            let used = tile.counts.iter().enumerate().filter(|(_, n)| **n > 0);
            Sparse(used.map(|(symbol, n)| (symbol as u32, *n)).collect())
        })
        .collect();
    // To begin, tiles go together whose bits per symbol are alike: sorted by
    // them, and cut into runs.
    let sizes = map_all(tiles.len(), threads, |tile| {
        let total: u32 = tiles[tile].counts.iter().sum();
        counts_bits(&tiles[tile]) / (total as f32 + 1.0)
    });
    let mut order: Vec<u32> = (0..tiles.len() as u32).collect();
    crate::order::sort_by_key(&mut order, |tile| (sizes[*tile as usize] * 4096.0) as u32);
    let seeds = tiles.len().div_ceil(2).clamp(1, MOST_SEEDS);
    let mut of_tile = vec![0u16; tiles.len()];
    for (place, tile) in order.iter().enumerate() {
        of_tile[*tile as usize] = (place * seeds / tiles.len()) as u16;
    }
    let gather = |of_tile: &[u16], count: usize| {
        let mut groups = vec![empty.clone(); count];
        for (tile, group) in sparse.iter().zip(of_tile) {
            let counts = &mut groups[usize::from(*group)].counts;
            for (symbol, count) in &tile.0 {
                counts[*symbol as usize] += count;
            }
        }
        groups
    };
    // Moves each tile to the group whose codes suit it best.
    let settle = |groups: &[Counts]| -> Vec<u16> {
        let costs: Vec<Option<Costs>> = groups
            .iter()
            .map(|group| {
                let is_used = group.counts.iter().any(|count| *count > 0);
                is_used.then(|| Costs::new(group))
            })
            .collect();
        map_all(sparse.len().div_ceil(64), threads, |part| {
            let own = &sparse[part * 64..((part + 1) * 64).min(sparse.len())];
            own.iter()
                .map(|tile| {
                    let mut best = (u64::MAX, 0);
                    for (index, costs) in costs.iter().enumerate() {
                        // A group that was left empty stays so.
                        let Some(costs) = costs else {
                            continue;
                        };
                        let cost: u64 = tile
                            .0
                            .iter()
                            .map(|(symbol, count)| {
                                u64::from(*count) * u64::from(costs.symbols[*symbol as usize])
                            })
                            .sum();
                        if cost < best.0 {
                            best = (cost, index as u16);
                        }
                    }
                    best.1
                })
                .collect::<Vec<u16>>()
        })
        .concat()
    };
    let mut groups = gather(&of_tile, seeds);
    for _ in 0..4 {
        of_tile = settle(&groups);
        groups = gather(&of_tile, groups.len());
    }
    // Then the pair that saves the most by sharing is joined, while one
    // does.
    let mut alive: Vec<usize> = (0..groups.len())
        .filter(|group| groups[*group].counts.iter().any(|count| *count > 0))
        .collect();
    if alive.is_empty() {
        return (vec![0; tiles.len()], vec![empty.clone()]);
    }
    let mut sizes: Vec<f32> = map_all(groups.len(), threads, |group| counts_bits(&groups[group]));
    let count = groups.len();
    let mut gains = vec![f32::MIN; count * count];
    let gain_of = |groups: &[Counts], sizes: &[f32], one: usize, other: usize| {
        sizes[one] + sizes[other] - joined_bits(&groups[one], &groups[other])
    };
    let rows = map_all(alive.len(), threads, |place| {
        let one = alive[place];
        let others = alive[place + 1..].iter();
        others
            .map(|other| gain_of(&groups, &sizes, one, *other))
            .collect::<Vec<f32>>()
    });
    for (place, row) in rows.iter().enumerate() {
        for (offset, gain) in row.iter().enumerate() {
            gains[alive[place] * count + alive[place + 1 + offset]] = *gain;
        }
    }
    while alive.len() > 1 {
        let mut best = (0.0f32, 0, 0);
        for (place, one) in alive.iter().enumerate() {
            for other in &alive[place + 1..] {
                let gain = gains[one * count + other];
                if gain > best.0 {
                    best = (gain, *one, *other);
                }
            }
        }
        let (gain, one, other) = best;
        if gain <= 0.0 {
            break;
        }
        let joined = groups[other].clone();
        groups[one].add(&joined);
        sizes[one] = counts_bits(&groups[one]);
        alive.retain(|group| *group != other);
        let fresh = map_all(alive.len(), threads, |place| {
            if alive[place] == one {
                f32::MIN
            } else {
                gain_of(&groups, &sizes, one, alive[place])
            }
        });
        for (group, gain) in alive.iter().zip(fresh) {
            gains[one.min(*group) * count + one.max(*group)] = gain;
        }
    }
    let mut kept: Vec<Counts> = alive.iter().map(|group| groups[*group].clone()).collect();
    for _ in 0..2 {
        of_tile = settle(&kept);
        kept = gather(&of_tile, kept.len());
    }
    // Groups no tile is left in go.
    let mut places = vec![0u16; kept.len()];
    let mut out = Vec::new();
    for (group, place) in kept.into_iter().zip(&mut places) {
        *place = out.len() as u16;
        if group.counts.iter().any(|count| *count > 0) {
            out.push(group);
        }
    }
    for group in &mut of_tile {
        *group = places[usize::from(*group)].min(out.len().saturating_sub(1) as u16);
    }
    (of_tile, out)
}

// --------------------------------------------------------------- writing

/// Writes `pixels` as an entropy-coded image; `is_main` when it is the
/// picture itself, which may have several sets of codes.
fn write_pixels(
    bits: &mut BitWriter,
    pixels: &[u32],
    width: usize,
    is_main: bool,
    has_cache: bool,
    work: Work,
    threads: usize,
) {
    let height = pixels.len() / width.max(1);
    let chain = chains(pixels);
    let nearby = Nearby::new(width);
    let near = nearby.distances(if is_main { work.near } else { 12 });
    let stretches = pixels.len().div_ceil(STRETCH);
    let copies = map_all(stretches, threads, |stretch| {
        let start = stretch * STRETCH;
        let end = (start + STRETCH).min(pixels.len());
        [
            longest_copies(pixels, &chain, start, end, work.tries),
            near_copies(pixels, &near, start, end),
        ]
    });
    drop(chain);
    let mut coder = Coder {
        input: Input {
            pixels,
            width,
            nearby,
            greedy: work.greedy,
            copies,
        },
        height,
        threads,
        hits: Vec::new(),
        cache_bits: 0,
    };
    // The first parse goes by the pixels as if none were copied, with
    // guesses for the copies.
    let one = Groups {
        bits: 14,
        wide: 1,
        of_tile: vec![0; pixels.len().div_ceil(width << 14).max(1)],
    };
    let mut guess = Counts::new(0);
    for (at, _) in pixels.iter().enumerate() {
        let pixel = Step {
            length: 1,
            distance: 0,
        };
        coder.count(&mut guess, at, pixel);
    }
    let few = pixels.len() as u32 / 64 + 1;
    let greens = guess.greens;
    for (symbol, count) in guess.counts[256..GREENS].iter_mut().enumerate() {
        *count = few >> (symbol / 4);
    }
    for (symbol, count) in guess.counts[greens + 768..].iter_mut().enumerate() {
        *count = few >> (symbol / 4);
    }
    let mut steps = coder.parse_all(&[Costs::new(&guess)], &one);
    if work.rounds > 0 {
        let counts = coder.whole_counts(&steps);
        steps = coder.parse_all(&[Costs::new(&counts)], &one);
    }
    if has_cache {
        coder.cache_bits = best_cache(&coder.input, &steps, work.caches, threads);
        coder.hits = cache_hits(pixels, coder.cache_bits);
    }
    let counts = coder.whole_counts(&steps);
    steps = coder.parse_all(&[Costs::new(&counts)], &one);

    let mut groups = one;
    let mut codes_of = vec![coder.whole_counts(&steps)];
    if is_main && pixels.len() > 1024 && work.sizes > 0 {
        // Tiles as small as keeps their number in reach.
        let mut tile_bits = 3;
        while tile_bits < 9 {
            let (wide, high) = Groups::tiles(width, height, tile_bits);
            if wide * high <= MOST_TILES {
                break;
            }
            tile_bits += 1;
        }
        let mut best: Option<(f32, Groups, Vec<Counts>)> = None;
        for tile_bits in tile_bits..(tile_bits + work.sizes).min(10) {
            let tiles = coder.tile_counts(&steps, tile_bits);
            let (of_tile, sets) = group(&tiles, threads);
            let (wide, _) = Groups::tiles(width, height, tile_bits);
            // What naming the tiles' sets costs, roughly: where one differs
            // from the one before it.
            let names = log2(sets.len() as u32) + 1.0;
            let changes = of_tile.windows(2).filter(|pair| pair[0] != pair[1]);
            let size = sets.iter().map(counts_bits).sum::<f32>() + changes.count() as f32 * names;
            if best.as_ref().is_none_or(|best| size < best.0) {
                let groups = Groups {
                    bits: tile_bits,
                    wide,
                    of_tile,
                };
                best = Some((size, groups, sets));
            }
        }
        if let Some((size, found, sets)) = best {
            if sets.len() > 1 && size < counts_bits(&codes_of[0]) {
                groups = found;
                codes_of = sets;
            }
        }
    }
    for _ in 0..work.rounds {
        let costs: Vec<Costs> = codes_of.iter().map(Costs::new).collect();
        steps = coder.parse_all(&costs, &groups);
        let count = codes_of.len();
        codes_of = vec![Counts::new(coder.cache_bits); count];
        for (stretch, steps) in steps.iter().enumerate() {
            walk(stretch, steps, |at, step| {
                let tile =
                    ((at / width) >> groups.bits) * groups.wide + ((at % width) >> groups.bits);
                let group = usize::from(groups.of_tile[tile]);
                coder.count(&mut codes_of[group], at, step);
            });
        }
    }

    bits.put(u32::from(coder.cache_bits > 0), 1);
    if coder.cache_bits > 0 {
        bits.put(coder.cache_bits, 4);
    }
    if is_main {
        bits.put(u32::from(codes_of.len() > 1), 1);
        if codes_of.len() > 1 {
            bits.put(groups.bits - 2, 3);
            let names: Vec<u32> = groups
                .of_tile
                .iter()
                .map(|group| 0xff00_0000 | (u32::from(*group) << 8))
                .collect();
            write_pixels(bits, &names, groups.wide, false, false, work, 1);
        }
    }
    let mut tables: Vec<Vec<u32>> = Vec::with_capacity(codes_of.len());
    for counts in &codes_of {
        let mut table = vec![0u32; counts.counts.len()];
        for span in counts.spans() {
            let code = Code::from_histogram(&counts.counts[span.clone()]);
            write_code(bits, &code);
            let is_single = code.lengths.iter().filter(|length| **length > 0).count() <= 1;
            let entries = table[span].iter_mut();
            for (entry, (code, length)) in entries.zip(code.codes.iter().zip(&code.lengths)) {
                let length = if is_single { 0 } else { u32::from(*length) };
                *entry = u32::from(*code) | (length << 16);
            }
        }
        tables.push(table);
    }
    for (stretch, steps) in steps.iter().enumerate() {
        walk(stretch, steps, |at, step| {
            let tile = ((at / width) >> groups.bits) * groups.wide + ((at % width) >> groups.bits);
            let group = usize::from(groups.of_tile[tile]);
            let table = &tables[group];
            let greens = codes_of[group].greens;
            let mut put = |symbol: usize| bits.put(table[symbol] & 0xffff, table[symbol] >> 16);
            if step.distance > 0 {
                let (symbol, extra, length) = prefix_encode(step.length as usize);
                put(256 + symbol);
                bits.put(extra, length);
                let code = coder.input.nearby.code(step.distance as usize);
                let (symbol, extra, length) = prefix_encode(code);
                let entry = table[greens + 768 + symbol];
                bits.put(entry & 0xffff, entry >> 16);
                bits.put(extra, length);
                return;
            }
            let pixel = pixels[at];
            if coder.cache_bits > 0 && coder.hits[at] {
                put(GREENS + cache_index(pixel, coder.cache_bits));
                return;
            }
            let [blue, green, red, alpha] = pixel.to_le_bytes();
            put(usize::from(green));
            put(greens + usize::from(red));
            put(greens + 256 + usize::from(blue));
            put(greens + 512 + usize::from(alpha));
        });
    }
}

/// Writes the pixels of a picture after its transforms.
pub(super) fn write_picture(
    bits: &mut BitWriter,
    pixels: &[u32],
    width: usize,
    work: Work,
    threads: usize,
) {
    write_pixels(bits, pixels, width, true, true, work, threads);
}

/// Writes a transform's image: its tiles' values, or a palette.
pub(super) fn write_values(bits: &mut BitWriter, pixels: &[u32], width: usize) {
    write_pixels(bits, pixels, width, false, false, DEEP, 1);
}
