//! Quantising one channel of one granule: the coarsest step each band
//! can take without its noise passing what the psychoacoustic model
//! allows, the global gain and scalefactors that give every band a step
//! no coarser, and the Huffman tables that write the result in the
//! fewest bits; then, when the bits are rationed, the gain that fits.
//!
//! A line of size `x` is stored as the whole number nearest
//! `(x / step)^(3/4)` (rounded down from .5946, which is where the
//! expected error is least), so one step of the number is a larger step
//! of the line the larger the line is. Steps are powers of two to the
//! quarter: the unit here is the exponent, a "quarter".

// The loops here run one position over several tables at once.
#![allow(clippy::needless_range_loop)]

use std::sync::OnceLock;

use super::huffman::{self, MAX_VALUE};
use super::tables::SHORT_BANDS;
use super::tables::{LINBITS, LONG_BANDS, Layout, MAX_BANDS, PRETAB, QUAD_A, SCALEFACTOR_BITS};
use crate::format::Effort;

/// Where the quantiser rounds: a value becomes the next whole number
/// from .5946 up.
const ROUNDING: f32 = 0.4054;

/// The quarters the tables cover, either side of none.
const QUARTERS: i32 = 420;

/// A step no band needs: the band is silent, or may be.
pub const ANY: i32 = i32::MAX;

/// The most bits one channel of one granule may take: the field that
/// states them is twelve bits.
pub const MAX_PART_BITS: usize = 4095;

/// The regions ISO's encoder gives a long block's big values, by how
/// many bands they reach into.
const SPLITS: [(usize, usize); 23] = [
    (0, 0),
    (0, 0),
    (0, 0),
    (0, 0),
    (0, 0),
    (0, 1),
    (1, 1),
    (1, 1),
    (1, 2),
    (2, 2),
    (2, 3),
    (2, 3),
    (3, 4),
    (3, 4),
    (3, 4),
    (4, 5),
    (4, 5),
    (4, 6),
    (5, 6),
    (5, 6),
    (5, 7),
    (6, 7),
    (6, 7),
];

pub struct Tools {
    /// Two to the power `quarters / 4`.
    steps: Vec<f32>,
    /// Two to the power `-3 quarters / 16`: what a line's size to the
    /// power 3/4 is multiplied by.
    shrinks: Vec<f32>,
    /// The length of each pair's code, by table: `first * 16 + second`.
    lengths: Vec<[u8; 256]>,
}

pub fn tools() -> &'static Tools {
    static TOOLS: OnceLock<Tools> = OnceLock::new();
    TOOLS.get_or_init(|| {
        // The sixteenth root of two by square roots, which are exact to
        // the last bit everywhere.
        let root = 2f64.sqrt().sqrt().sqrt().sqrt();
        let mut roots = [1f64; 16];
        for at in 1..16 {
            roots[at] = roots[at - 1] * root;
        }
        let sixteenths = |count: i32| {
            let whole = count.div_euclid(16);
            let part = count.rem_euclid(16) as usize;
            roots[part] * 2f64.powi(whole)
        };
        let range = -QUARTERS..=QUARTERS;
        let steps = range
            .clone()
            .map(|quarters| sixteenths(4 * quarters) as f32)
            .collect();
        let shrinks = range
            .map(|quarters| sixteenths(-3 * quarters) as f32)
            .collect();
        let mut lengths = vec![[0u8; 256]; 32];
        for (table, lengths) in lengths.iter_mut().enumerate() {
            let Some(code) = huffman::code(table) else {
                continue;
            };
            for (pair, word) in code.words.iter().enumerate() {
                let first = pair / code.side;
                let second = pair % code.side;
                lengths[first * 16 + second] = (word & 0xFF) as u8;
            }
        }
        Tools {
            steps,
            shrinks,
            lengths,
        }
    })
}

impl Tools {
    #[inline]
    fn step(&self, quarters: i32) -> f32 {
        self.steps[(quarters.clamp(-QUARTERS, QUARTERS) + QUARTERS) as usize]
    }

    #[inline]
    fn shrink(&self, quarters: i32) -> f32 {
        self.shrinks[(quarters.clamp(-QUARTERS, QUARTERS) + QUARTERS) as usize]
    }
}

/// The share of its loudest window's energy a band of a window must hold
/// to be part of the attack; the most noise it is then allowed when bits
/// are rationed, as a share of its own energy; and the furthest all
/// bands' noise is lowered (where there are bits to spare) and raised, in
/// steps of 1.5 dB.
const LOUD: f32 = 0.25;
const HELD: f32 = 0.12;
const MOST_LOWERED: i32 = 16;
const MOST_RAISED: i32 = 32;

/// One channel of one granule to quantise: its lines in the order the
/// bitstream holds them.
pub struct Target<'a> {
    pub lines: &'a [f32; 576],
    /// Each line's size to the power 3/4.
    pub sizes: &'a [f32; 576],
    pub layout: &'a Layout,
    pub block_type: usize,
    /// The noise each band of the layout may hold.
    pub allowed: &'a [f32; MAX_BANDS],
    pub mpeg1: bool,
    /// Which band table (`Header::band_table`).
    pub table: usize,
}

/// One channel of one granule, quantised: everything its side
/// information and main data say.
#[derive(Clone)]
pub struct Coded {
    pub values: [i16; 576],
    pub global_gain: i32,
    pub scalefactors: [u8; MAX_BANDS],
    pub scalefac_compress: u32,
    /// The bits of a scalefactor in each of the four partitions, and
    /// how many scalefactors each holds.
    pub factor_bits: [u8; 4],
    pub factor_counts: [u8; 4],
    pub block_type: usize,
    pub subblock_gain: [i32; 3],
    pub preflag: bool,
    pub scalefac_scale: bool,
    pub table_select: [usize; 3],
    pub region_counts: [usize; 2],
    /// The line each big-values region ends at.
    pub region_ends: [usize; 3],
    pub quads: usize,
    pub count1_table: bool,
    pub part2_bits: usize,
    pub part3_bits: usize,
}

impl Default for Coded {
    fn default() -> Coded {
        Coded {
            values: [0; 576],
            global_gain: 210,
            scalefactors: [0; MAX_BANDS],
            scalefac_compress: 0,
            factor_bits: [0; 4],
            factor_counts: [0; 4],
            block_type: 0,
            subblock_gain: [0; 3],
            preflag: false,
            scalefac_scale: false,
            table_select: [0; 3],
            region_counts: [0; 2],
            region_ends: [0; 3],
            quads: 0,
            count1_table: false,
            part2_bits: 0,
            part3_bits: 0,
        }
    }
}

impl Coded {
    pub fn bits(&self) -> usize {
        self.part2_bits + self.part3_bits
    }

    pub fn big_values(&self) -> usize {
        self.region_ends[2] / 2
    }
}

/// The noise a band holds when quantised with a step of `quarters`.
#[inline]
fn noise(tools: &Tools, powers: &[f32], lines: &[f32], sizes: &[f32], quarters: i32) -> f32 {
    let step = tools.step(quarters);
    let shrink = tools.shrink(quarters);
    let mut total = 0f32;
    for (line, size) in lines.iter().zip(sizes) {
        let value = ((size * shrink + ROUNDING) as usize).min(MAX_VALUE);
        let apart = line.abs() - powers[value] * step;
        total += apart * apart;
    }
    total
}

/// The coarsest step each band of the layout can take with its noise
/// within what is allowed: `ANY` for a band that is silent or may be.
pub fn band_steps(target: &Target<'_>, effort: Effort) -> [i32; MAX_BANDS] {
    let tools = tools();
    let powers = &huffman::books().powers[..];
    let mut steps = [ANY; MAX_BANDS];
    let mut offset = 0;
    for band in 0..target.layout.bands {
        let width = usize::from(target.layout.widths[band]);
        let lines = &target.lines[offset..offset + width];
        let sizes = &target.sizes[offset..offset + width];
        offset += width;
        let allowed = target.allowed[band];
        let mut energy = 0f32;
        let mut roots = 0f32;
        let mut largest = 0f32;
        for (line, size) in lines.iter().zip(sizes) {
            energy += line * line;
            roots += line.abs().sqrt();
            largest = largest.max(*size);
        }
        if energy <= allowed || energy <= 0.0 {
            continue;
        }
        // The finest step that keeps the largest value within what a
        // code can spell.
        let floor = ((largest / 8191.0).log2() * (16.0 / 3.0)).ceil() as i32;
        // Each value's error is uniform over one step of the 3/4 power;
        // on the line that is a variance of 4/27 of the step squared
        // times the root of the line's size.
        let guess = (27.0 * allowed / (4.0 * roots)).log2() * (8.0 / 3.0);
        let mut quarters = (guess.floor() as i32).clamp(floor, QUARTERS);
        let mut heard = noise(tools, powers, lines, sizes, quarters);
        if heard > allowed {
            let tries = if effort == Effort::Fast { 2 } else { 12 };
            for _ in 0..tries {
                if heard <= allowed || quarters <= floor {
                    break;
                }
                quarters -= 1;
                heard = noise(tools, powers, lines, sizes, quarters);
            }
        } else if effort != Effort::Fast {
            for _ in 0..4 {
                let coarser = noise(tools, powers, lines, sizes, quarters + 1);
                if coarser > allowed {
                    break;
                }
                quarters += 1;
            }
        }
        steps[band] = quarters;
    }
    steps
}

fn ceil_div(value: i32, by: i32) -> i32 {
    (value + by - 1).div_euclid(by)
}

fn bits_for(value: u8) -> u8 {
    (8 - value.leading_zeros()) as u8
}

/// The largest scalefactor band `band` of a long block may have; the
/// last band has none.
fn long_limit(band: usize) -> i32 {
    match band {
        0..=10 => 15,
        11..=20 => 7,
        _ => 0,
    }
}

/// The same for an entry of a short block's layout.
fn short_limit(entry: usize) -> i32 {
    match entry / 3 {
        0..=5 => 15,
        6..=11 => 7,
        _ => 0,
    }
}

/// Chooses the global gain and the scalefactors (and, in a short block,
/// each window's gain) that give every band a step no coarser than
/// `steps` asks and as coarse as the format's ranges let it be.
pub fn assign(target: &Target<'_>, steps: &[i32; MAX_BANDS], coded: &mut Coded) {
    let layout = target.layout;
    let bands = layout.bands;
    let short = layout.long_bands == 0;
    coded.block_type = target.block_type;
    coded.scalefactors = [0; MAX_BANDS];
    coded.subblock_gain = [0; 3];
    coded.preflag = false;
    coded.scalefac_scale = false;
    let asked = steps[..bands].iter().filter(|step| **step != ANY);
    let Some(coarsest) = asked.clone().max().copied() else {
        coded.global_gain = 210;
        store_factors(target, coded);
        return;
    };
    let limit = |band: usize| {
        if short {
            short_limit(band)
        } else {
            long_limit(band)
        }
    };
    // The reach of each choice of scale and preflag: the coarsest gain
    // from which every band's step can still be reached.
    let window_reach = if short { 56 } else { 0 };
    // Each choice wastes bits in its own way: too little reach makes
    // the loud bands finer than they need be, a coarse scale or the
    // preflag makes every band a little finer. The waste is counted in
    // quarters over all lines.
    let mut chosen = (false, false, i32::MIN);
    let mut least = i64::MAX;
    for (scale, preflag) in [(false, false), (false, true), (true, false), (true, true)] {
        if preflag && (short || !target.mpeg1) {
            continue;
        }
        let shift = if scale { 2 } else { 1 };
        let mut reach = i32::MAX;
        for band in 0..bands {
            if steps[band] == ANY {
                continue;
            }
            let boost = if preflag { i32::from(PRETAB[band]) } else { 0 };
            reach = reach.min(steps[band] + window_reach + ((limit(band) + boost) << shift));
        }
        let gain = coarsest.min(reach);
        let mut waste = 0i64;
        for band in 0..bands {
            if steps[band] == ANY {
                continue;
            }
            let boost = if preflag { i32::from(PRETAB[band]) } else { 0 };
            let most = if short { 64 } else { limit(band) };
            let factor = (ceil_div(gain - steps[band], 1 << shift) - boost).clamp(0, most);
            let step = gain - ((factor + boost) << shift);
            waste += i64::from(steps[band] - step) * i64::from(target.layout.widths[band]);
        }
        if waste < least {
            least = waste;
            chosen = (scale, preflag, reach);
        }
    }
    let (scale, preflag, reach) = chosen;
    let shift = if scale { 2 } else { 1 };
    let gain = coarsest.min(reach).clamp(-210, 45);
    coded.global_gain = gain + 210;
    coded.scalefac_scale = scale;
    coded.preflag = preflag;
    if short {
        for window in 0..3 {
            let entries = (window..bands).step_by(3);
            let mut window_gain = 0;
            for entry in entries.clone() {
                if steps[entry] == ANY {
                    continue;
                }
                let finer = gain - steps[entry];
                window_gain = window_gain.max(ceil_div(finer - (short_limit(entry) << shift), 8));
            }
            let window_gain = window_gain.clamp(0, 7);
            coded.subblock_gain[window] = window_gain;
            for entry in entries {
                if steps[entry] == ANY {
                    continue;
                }
                let finer = gain - steps[entry] - 8 * window_gain;
                let factor = ceil_div(finer, 1 << shift).clamp(0, short_limit(entry));
                coded.scalefactors[entry] = factor as u8;
            }
        }
    } else {
        for band in 0..bands {
            if steps[band] == ANY {
                continue;
            }
            let boost = if preflag { i32::from(PRETAB[band]) } else { 0 };
            let factor = ceil_div(gain - steps[band], 1 << shift) - boost;
            coded.scalefactors[band] = factor.clamp(0, long_limit(band)) as u8;
        }
    }
    store_factors(target, coded);
}

/// Works out how the scalefactors are stored: the bits of each
/// partition, the field that says so, and the bits they take in all.
fn store_factors(target: &Target<'_>, coded: &mut Coded) {
    let short = target.layout.long_bands == 0;
    let factors = &coded.scalefactors;
    let largest = |from: usize, to: usize| factors[from..to].iter().copied().max().unwrap_or(0);
    if target.mpeg1 {
        let (split, end, counts) = if short {
            (18, 36, [9u8, 9, 6, 12])
        } else {
            (11, 21, [6u8, 5, 5, 5])
        };
        let low = bits_for(largest(0, split));
        let high = bits_for(largest(split, end));
        let mut best = (usize::MAX, 0usize);
        for (index, [first, second]) in SCALEFACTOR_BITS.iter().enumerate() {
            if *first < low || *second < high {
                continue;
            }
            let bits = split * usize::from(*first) + (end - split) * usize::from(*second);
            if bits < best.0 {
                best = (bits, index);
            }
        }
        let [first, second] = SCALEFACTOR_BITS[best.1];
        coded.scalefac_compress = best.1 as u32;
        coded.factor_bits = [first, first, second, second];
        coded.factor_counts = counts;
        coded.part2_bits = best.0;
        return;
    }
    // MPEG-2's first way of dividing them: four partitions of up to
    // four, four, three and three bits.
    let counts: [u8; 4] = if short { [9, 9, 9, 9] } else { [6, 5, 5, 5] };
    let mut bits = [0u8; 4];
    let mut from = 0;
    let mut total = 0;
    for (partition, count) in counts.iter().enumerate() {
        let to = from + usize::from(*count);
        bits[partition] = bits_for(largest(from, to));
        total += usize::from(*count) * usize::from(bits[partition]);
        from = to;
    }
    let [first, second, third, fourth] = bits.map(u32::from);
    coded.scalefac_compress = ((first * 5 + second) << 4) + (third << 2) + fourth;
    coded.factor_bits = bits;
    coded.factor_counts = counts;
    coded.part2_bits = total;
}

/// Quantises every line with the steps `coded`'s gains and scalefactors
/// give. False when a value is too large for any code: the gain is too
/// fine.
pub fn quantise(target: &Target<'_>, coded: &mut Coded) -> bool {
    let tools = tools();
    let layout = target.layout;
    let shift = if coded.scalefac_scale { 2 } else { 1 };
    let base = coded.global_gain - 210;
    let mut offset = 0;
    let mut fits = true;
    for band in 0..layout.bands {
        let width = usize::from(layout.widths[band]);
        let factor = i32::from(coded.scalefactors[band]);
        let quarters = if band < layout.long_bands {
            let boost = if coded.preflag {
                i32::from(PRETAB[band])
            } else {
                0
            };
            base - ((factor + boost) << shift)
        } else {
            let window = (band - layout.long_bands) % 3;
            base - 8 * coded.subblock_gain[window] - (factor << shift)
        };
        let shrink = tools.shrink(quarters);
        let lines = &target.lines[offset..offset + width];
        let sizes = &target.sizes[offset..offset + width];
        let values = &mut coded.values[offset..offset + width];
        for ((value, line), size) in values.iter_mut().zip(lines).zip(sizes) {
            let whole = (size * shrink + ROUNDING) as i32;
            fits &= whole <= MAX_VALUE as i32;
            let whole = whole.min(MAX_VALUE as i32) as i16;
            *value = if *line < 0.0 { -whole } else { whole };
        }
        offset += width;
    }
    fits
}

/// The table that writes `values` (pairs) in the fewest bits, and the
/// bits, signs and escapes included.
fn choose_table(tools: &Tools, values: &[i16]) -> (usize, usize) {
    let mut largest = 0u16;
    let mut signs = 0usize;
    for value in values {
        let size = value.unsigned_abs();
        largest = largest.max(size);
        signs += usize::from(size != 0);
    }
    let plain: &[usize] = match largest {
        0 => return (0, 0),
        1 => &[1],
        2 => &[2, 3],
        3 => &[5, 6],
        4..=5 => &[7, 8, 9],
        6..=7 => &[10, 11, 12],
        8..=15 => &[13, 15],
        _ => &[],
    };
    let mut best = (0usize, usize::MAX);
    for table in plain {
        let lengths = &tools.lengths[*table];
        let mut bits = signs;
        for pair in values.chunks_exact(2) {
            let index =
                usize::from(pair[0].unsigned_abs()) * 16 + usize::from(pair[1].unsigned_abs());
            bits += usize::from(lengths[index]);
        }
        if bits < best.1 {
            best = (*table, bits);
        }
    }
    if !plain.is_empty() {
        return best;
    }
    // Escapes: the two codes with escape bits, each with the fewest
    // that spell the largest value.
    let needed = 16 - (largest - 15).leading_zeros() as u8;
    let mut escaped = 0usize;
    for value in values {
        escaped += usize::from(value.unsigned_abs() >= 15);
    }
    for family in [16usize, 24] {
        let Some(table) = (family..family + 8).find(|table| LINBITS[*table] >= needed) else {
            continue;
        };
        let lengths = &tools.lengths[family];
        let mut bits = signs + escaped * usize::from(LINBITS[table]);
        for pair in values.chunks_exact(2) {
            let first = usize::from(pair[0].unsigned_abs().min(15));
            let second = usize::from(pair[1].unsigned_abs().min(15));
            bits += usize::from(lengths[first * 16 + second]);
        }
        if bits < best.1 {
            best = (table, bits);
        }
    }
    best
}

/// Divides the quantised values into the big-values regions and the
/// quadruples, chooses every table, and counts the bits.
pub fn count(target: &Target<'_>, coded: &mut Coded) {
    let tools = tools();
    let values = &coded.values;
    let mut end = 576;
    while end >= 2 && values[end - 1] == 0 && values[end - 2] == 0 {
        end -= 2;
    }
    let mut big = end;
    while big >= 4
        && values[big - 4..big]
            .iter()
            .all(|value| value.unsigned_abs() <= 1)
    {
        big -= 4;
    }
    let quads = (end - big) / 4;
    let mut bits_a = 0usize;
    let mut bits_b = 0usize;
    for four in values[big..end].chunks_exact(4) {
        let mut index = 0;
        let mut signs = 0;
        for value in four {
            let set = usize::from(*value != 0);
            index = index * 2 + set;
            signs += set;
        }
        bits_a += usize::from(QUAD_A[index].1) + signs;
        bits_b += 4 + signs;
    }
    coded.quads = quads;
    coded.count1_table = bits_b < bits_a;
    let mut bits = bits_a.min(bits_b);
    let long = &LONG_BANDS[target.table];
    let (first, second) = if coded.block_type != 0 {
        let first = if target.layout.long_bands == 0 {
            usize::from(SHORT_BANDS[target.table][3]) * 3
        } else {
            usize::from(long[8])
        };
        coded.region_counts = [0, 0];
        (first.min(big), big)
    } else {
        let reached = long
            .iter()
            .position(|edge| usize::from(*edge) >= big)
            .unwrap_or(22);
        let (region0, region1) = SPLITS[reached];
        coded.region_counts = [region0, region1];
        let first = usize::from(long[region0 + 1]).min(big);
        let second = usize::from(long[region0 + region1 + 2]).min(big);
        (first, second)
    };
    coded.region_ends = [first, second, big];
    let mut from = 0;
    for (region, to) in coded.region_ends.iter().enumerate() {
        let (table, region_bits) = choose_table(tools, &values[from..*to]);
        coded.table_select[region] = table;
        bits += region_bits;
        from = *to;
    }
    coded.part3_bits = bits;
}

/// Looks for a better division of a long block's big values into three
/// regions than the usual one: every pair of band edges the side
/// information can name, each region with its best table. For values
/// that are final; the bits can only fall.
pub fn divide(target: &Target<'_>, coded: &mut Coded) {
    if coded.block_type != 0 {
        return;
    }
    let tools = tools();
    let long = &LONG_BANDS[target.table];
    let big = coded.region_ends[2];
    let values = &coded.values;
    let edge = |index: usize| usize::from(long[index.min(22)]).min(big);
    // The last region's cost from each edge on.
    let mut last = [(0usize, 0usize); 23];
    for (index, cost) in last.iter_mut().enumerate().skip(2) {
        *cost = choose_table(tools, &values[edge(index)..big]);
    }
    let usual: usize = {
        let mut from = 0;
        let mut bits = 0;
        for to in coded.region_ends {
            bits += choose_table(tools, &values[from..to]).1;
            from = to;
        }
        bits
    };
    let mut best = usual;
    for region0 in 0..16usize {
        let first_end = edge(region0 + 1);
        let (first_table, first_bits) = choose_table(tools, &values[..first_end]);
        if first_bits >= best {
            break;
        }
        for region1 in 0..8usize {
            let second = region0 + region1 + 2;
            if second > 22 {
                break;
            }
            let second_end = edge(second);
            let (second_table, second_bits) = choose_table(tools, &values[first_end..second_end]);
            let (third_table, third_bits) = last[second];
            let bits = first_bits + second_bits + third_bits;
            if bits < best {
                best = bits;
                coded.region_counts = [region0, region1];
                coded.region_ends = [first_end, second_end, big];
                coded.table_select = [first_table, second_table, third_table];
            }
            if second_end >= big {
                break;
            }
        }
        if first_end >= big {
            break;
        }
    }
    coded.part3_bits -= usual - best;
}

/// Quantises one channel of one granule so that no band's noise passes
/// what is allowed, whatever bits that takes (up to the format's most).
pub fn quantise_to_noise(target: &Target<'_>, effort: Effort) -> Coded {
    let steps = band_steps(target, effort);
    let mut coded = Coded::default();
    assign(target, &steps, &mut coded);
    let mut within = quantise(target, &mut coded);
    if within {
        count(target, &mut coded);
        within = coded.bits() <= MAX_PART_BITS;
    }
    if !within {
        let finest = coded.global_gain;
        fit(target, &mut coded, MAX_PART_BITS, finest);
    }
    if effort != Effort::Fast {
        divide(target, &mut coded);
    }
    coded
}

/// Finds the finest global gain, no finer than `finest`, at which
/// `coded` (its scalefactors kept) takes no more than `most` bits, and
/// leaves it quantised so.
pub fn fit(target: &Target<'_>, coded: &mut Coded, most: usize, finest: i32) {
    let most = most.min(MAX_PART_BITS);
    let try_gain = |coded: &mut Coded, gain: i32| {
        coded.global_gain = gain;
        if !quantise(target, coded) {
            return false;
        }
        count(target, coded);
        coded.bits() <= most
    };
    let mut low = finest.clamp(0, 255);
    if try_gain(coded, low) {
        return;
    }
    // `low` is too fine; find a gain that fits, then the finest between.
    let mut high = low;
    let mut stride = 2;
    loop {
        high = (high + stride).min(255);
        if try_gain(coded, high) || high == 255 {
            break;
        }
        low = high;
        stride *= 2;
    }
    while high - low > 1 {
        let middle = (low + high) / 2;
        if try_gain(coded, middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    try_gain(coded, high);
}

/// The energy in each band of the lines `line` gives.
pub fn band_energies(layout: &Layout, line: impl Fn(usize) -> f32) -> [f32; MAX_BANDS] {
    let mut energies = [0f32; MAX_BANDS];
    let mut offset = 0;
    for (energy, width) in energies.iter_mut().zip(&layout.widths[..layout.bands]) {
        let end = offset + usize::from(*width);
        *energy = (offset..end).map(|at| line(at) * line(at)).sum();
        offset = end;
    }
    energies
}

/// Rations a short block: finds the least all bands' noise must be
/// raised by together (or the most it can be lowered), short of taking
/// out the attack, for `coded` to take no more than `most` bits.
///
/// A coarser global gain (`fit`) coarsens every band alike, and the bands
/// of a burst of noise, whose lines are all of a size, vanish whole while
/// the few high lines of the music around it stay. An attack is masked
/// by nothing: in the windows where a band is loudest its noise stays
/// under a share of its energy (or what the model allows, if more), and
/// the bits come from the rest.
///
/// `shared` is what the quieter of left and right holds in each band
/// when the lines are their mid or side, and nothing otherwise: noise in
/// a faint side is masked by what both ears hear, not by the side.
pub fn fit_attack(
    target: &Target<'_>,
    shared: &[f32; MAX_BANDS],
    coded: &mut Coded,
    most: usize,
    effort: Effort,
) {
    let bands = target.layout.bands;
    let energy = band_energies(target.layout, |at| target.lines[at]);
    // The most each band's noise may be raised to.
    let mut held = [f32::MAX; MAX_BANDS];
    for band in 0..bands {
        let first = band - band % 3;
        let loudest = energy[first..first + 3]
            .iter()
            .copied()
            .fold(0f32, f32::max);
        if energy[band] >= LOUD * loudest {
            held[band] = (energy[band].max(shared[band]) * HELD).max(target.allowed[band]);
        }
    }
    let mut code = |level: i32| {
        let raise = tools().step(2 * level);
        let mut allowed = *target.allowed;
        for (allowed, held) in allowed.iter_mut().zip(&held) {
            *allowed = (*allowed * raise).min(*held);
        }
        let raised = Target {
            allowed: &allowed,
            ..*target
        };
        assign(&raised, &band_steps(&raised, effort), coded);
        let whole = quantise(&raised, coded);
        count(&raised, coded);
        whole && coded.bits() <= most
    };
    // Levels are of a decibel and a half.
    let mut low = -MOST_LOWERED;
    let mut high = MOST_RAISED;
    while high - low > 1 {
        let middle = (low + high) / 2;
        if code(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    if !code(high) {
        let finest = coded.global_gain;
        fit(target, coded, most, finest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> ([f32; 576], [f32; 576]) {
        let mut state = 0x0BAD_5EEDu32;
        let mut lines = [0f32; 576];
        let mut sizes = [0f32; 576];
        for (at, line) in lines.iter_mut().enumerate() {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let noise = state as f32 / u32::MAX as f32 - 0.5;
            // Loud at the bottom, quiet at the top, as sound is.
            *line = noise * 0.2 / (1.0 + at as f32 / 20.0);
            sizes[at] = (line.abs() * line.abs().sqrt()).sqrt();
        }
        (lines, sizes)
    }

    #[test]
    fn the_noise_stays_within_what_is_allowed() {
        let (lines, sizes) = lines();
        let tools = tools();
        let powers = &huffman::books().powers[..];
        for (short, block_type) in [(false, 0), (true, 2)] {
            let layout = Layout::new(0, short, false);
            let mut allowed = [0f32; MAX_BANDS];
            let mut offset = 0;
            for band in 0..layout.bands {
                let width = usize::from(layout.widths[band]);
                let energy: f32 = lines[offset..offset + width]
                    .iter()
                    .map(|line| line * line)
                    .sum();
                allowed[band] = energy / 100.0;
                offset += width;
            }
            let target = Target {
                lines: &lines,
                sizes: &sizes,
                layout: &layout,
                block_type,
                allowed: &allowed,
                mpeg1: true,
                table: 0,
            };
            let coded = quantise_to_noise(&target, Effort::Balanced);
            assert!(coded.bits() > 500 && coded.bits() <= MAX_PART_BITS);
            // Every band's noise as the decoder will hear it.
            let shift = if coded.scalefac_scale { 2 } else { 1 };
            let mut offset = 0;
            for band in 0..layout.bands {
                let width = usize::from(layout.widths[band]);
                let factor = i32::from(coded.scalefactors[band]);
                let quarters = if short {
                    coded.global_gain - 210 - 8 * coded.subblock_gain[band % 3] - (factor << shift)
                } else {
                    let boost = if coded.preflag {
                        i32::from(PRETAB[band])
                    } else {
                        0
                    };
                    coded.global_gain - 210 - ((factor + boost) << shift)
                };
                let mut heard = 0f32;
                for at in offset..offset + width {
                    let size = usize::from(coded.values[at].unsigned_abs());
                    let apart = lines[at].abs() - powers[size] * tools.step(quarters);
                    heard += apart * apart;
                }
                assert!(
                    heard <= allowed[band] * 1.001,
                    "band {band}: {heard} over {}",
                    allowed[band]
                );
                offset += width;
            }
            // Rationed, it fits.
            let mut rationed = coded.clone();
            let finest = rationed.global_gain;
            fit(&target, &mut rationed, 700, finest);
            assert!(rationed.bits() <= 700);
            assert!(rationed.global_gain > coded.global_gain);
        }
    }

    #[test]
    fn the_tables_hold_exact_roots() {
        let tools = tools();
        assert_eq!(tools.step(0), 1.0);
        assert_eq!(tools.step(8), 4.0);
        assert_eq!(tools.shrink(16), 0.125);
        assert!((tools.shrink(-1) - 1.138_788_6).abs() < 1e-6);
    }
}
