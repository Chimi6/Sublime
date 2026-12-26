//! Coefficients as the tokens they are written as, what they cost, and the
//! probabilities that suit them.

use super::super::lossy::{BANDS, BMODE_TREE, CAT3, CAT4, CAT5, CAT6};
use super::super::tables::{BMODE_PROBS, COEFF_PROBS, COEFF_UPDATE_PROBS};
use super::bits::BoolEncoder;

/// The kinds of block, which have probabilities of their own.
pub(super) const LUMA_AC: usize = 0;
pub(super) const LUMA_DC: usize = 1;
pub(super) const CHROMA: usize = 2;
pub(super) const LUMA_WHOLE: usize = 3;

/// The largest level there is a token for.
pub(super) const MOST_LEVEL: i32 = 2047;
/// Levels from here on differ only in bits of fixed probability.
const VARIABLE: usize = 67;

/// A probability's place in the table: `[kind][band][context][node]`.
#[inline(always)]
fn place(kind: usize, position: usize, context: usize) -> usize {
    (kind * 8 + BANDS[position]) * 33 + context * 11
}

/// Costs are in 1/256 of a bit.
pub(super) struct BitCosts([u16; 257]);

impl BitCosts {
    /// `-log2(p / 256)` by repeated squaring: the same on every machine.
    pub(super) fn new() -> BitCosts {
        let mut costs = [0u16; 257];
        for (probability, cost) in costs.iter_mut().enumerate() {
            let value = probability.max(1) as u64;
            let whole = value.ilog2();
            let mut mantissa = value << (31 - whole);
            let mut log = whole << 10;
            for bit in (0..10).rev() {
                mantissa = (mantissa * mantissa) >> 31;
                if mantissa >> 32 != 0 {
                    mantissa >>= 1;
                    log |= 1 << bit;
                }
            }
            *cost = (((8 << 10) - log + 2) >> 2) as u16;
        }
        BitCosts(costs)
    }

    #[inline(always)]
    pub(super) fn of(&self, bit: bool, probability: u8) -> u32 {
        let probability = usize::from(probability);
        u32::from(self.0[if bit { 256 - probability } else { probability }])
    }
}

/// What each 4x4 mode costs below and beside its neighbours'.
pub(super) type ModeCosts = [[[u16; 10]; 10]; 10];

/// The branches to each 4x4 mode: `(node, bit)`, and how many there are.
type Path = ([(u8, bool); 9], usize);

pub(super) struct Modes {
    pub(super) costs: Box<ModeCosts>,
    paths: [Path; 10],
}

impl Modes {
    pub(super) fn new(bits: &BitCosts) -> Modes {
        let mut paths: [Path; 10] = [([(0, false); 9], 0); 10];
        // Each inner node hangs under one other; the tree is walked with
        // the way there in hand.
        let mut open: Vec<(usize, Path)> = vec![(0, ([(0, false); 9], 0))];
        while let Some((node, (way, length))) = open.pop() {
            for bit in [false, true] {
                let mut way = way;
                way[length] = ((node >> 1) as u8, bit);
                let branch = BMODE_TREE[node + usize::from(bit)];
                if branch <= 0 {
                    paths[usize::from(branch.unsigned_abs())] = (way, length + 1);
                } else {
                    open.push((usize::from(branch.unsigned_abs()), (way, length + 1)));
                }
            }
        }
        let mut costs = Box::new([[[0u16; 10]; 10]; 10]);
        for (above, costs) in costs.iter_mut().enumerate() {
            for (left, costs) in costs.iter_mut().enumerate() {
                let start = (above * 10 + left) * 9;
                let probabilities = &BMODE_PROBS[start..start + 9];
                for (cost, (way, length)) in costs.iter_mut().zip(&paths) {
                    let steps = way[..*length].iter();
                    let total: u32 = steps
                        .map(|(node, bit)| bits.of(*bit, probabilities[usize::from(*node)]))
                        .sum();
                    *cost = total as u16;
                }
            }
        }
        Modes { costs, paths }
    }

    pub(super) fn write(&self, out: &mut BoolEncoder, mode: u8, above: u8, left: u8) {
        let start = (usize::from(above) * 10 + usize::from(left)) * 9;
        let (way, length) = &self.paths[usize::from(mode)];
        for (node, bit) in &way[..*length] {
            out.put(*bit, BMODE_PROBS[start + usize::from(*node)]);
        }
    }
}

/// What the levels cost under one set of probabilities.
pub(super) struct Costs {
    /// `[kind][position][context][level]`: the level's token, without its
    /// sign and other bits of fixed probability; after a token that was
    /// not a zero (a context but the first) with the bit that says the
    /// block goes on.
    levels: Box<[[[[u16; VARIABLE + 1]; 3]; 16]; 4]>,
    /// The end of the block at a position: `[kind][position][context]`.
    ends: [[[u16; 3]; 17]; 4],
    /// The block going on at its first position: `[kind][position][context]`
    /// for a context of 0, where `levels` leaves it out.
    starts: [[u16; 2]; 4],
    /// The bits of fixed probability of each level.
    fixed: Box<[u16; MOST_LEVEL as usize + 1]>,
}

/// The fixed probabilities and the bits a level has under them, past its
/// token: `(base of the category, probabilities)`.
#[inline(always)]
fn extra_bits(level: usize) -> (usize, &'static [u8]) {
    match level {
        0..=4 => (level, &[]),
        5..=6 => (5, &[159]),
        7..=10 => (7, &[165, 145]),
        11..=18 => (11, &CAT3),
        19..=34 => (19, &CAT4),
        35..=66 => (35, &CAT5),
        _ => (67, &CAT6),
    }
}

/// The tree's nodes a level past one is told by, and their bits.
#[inline(always)]
fn level_nodes(level: usize) -> (&'static [(u8, bool)], usize) {
    let nodes: &'static [(u8, bool)] = match level {
        2 => &[(3, false), (4, false)],
        3 => &[(3, false), (4, true), (5, false)],
        4 => &[(3, false), (4, true), (5, true)],
        5..=6 => &[(3, true), (6, false), (7, false)],
        7..=10 => &[(3, true), (6, false), (7, true)],
        11..=18 => &[(3, true), (6, true), (8, false), (9, false)],
        19..=34 => &[(3, true), (6, true), (8, false), (9, true)],
        35..=66 => &[(3, true), (6, true), (8, true), (10, false)],
        _ => &[(3, true), (6, true), (8, true), (10, true)],
    };
    (nodes, nodes.len())
}

impl Costs {
    pub(super) fn new(bits: &BitCosts, probabilities: &[u8; 1056]) -> Costs {
        let mut fixed = Box::new([0u16; MOST_LEVEL as usize + 1]);
        for (level, cost) in fixed.iter_mut().enumerate().skip(1) {
            let (base, probabilities) = extra_bits(level);
            let extra = level - base;
            let mut total = 256;
            for (index, probability) in probabilities.iter().enumerate() {
                let bit = (extra >> (probabilities.len() - 1 - index)) & 1 != 0;
                total += bits.of(bit, *probability);
            }
            *cost = total as u16;
        }
        let mut costs = Costs {
            levels: Box::new([[[[0; VARIABLE + 1]; 3]; 16]; 4]),
            ends: [[[0; 3]; 17]; 4],
            starts: [[0; 2]; 4],
            fixed,
        };
        costs.set(bits, probabilities);
        costs
    }

    fn set(&mut self, bits: &BitCosts, probabilities: &[u8; 1056]) {
        for kind in 0..4 {
            for first in 0..2 {
                let probability = probabilities[place(kind, first, 0)];
                self.starts[kind][first] = bits.of(true, probability) as u16;
            }
            for position in 0..16 {
                for context in 0..3 {
                    let start = place(kind, position, context);
                    let p = &probabilities[start..start + 11];
                    self.ends[kind][position][context] = bits.of(false, p[0]) as u16;
                    let on = if context > 0 { bits.of(true, p[0]) } else { 0 };
                    let costs = &mut self.levels[kind][position][context];
                    costs[0] = (on + bits.of(false, p[1])) as u16;
                    let nonzero = on + bits.of(true, p[1]);
                    costs[1] = (nonzero + bits.of(false, p[2])) as u16;
                    let more = nonzero + bits.of(true, p[2]);
                    for (level, cost) in costs.iter_mut().enumerate().skip(2) {
                        let nodes = level_nodes(level).0.iter();
                        let tail: u32 = nodes
                            .map(|(node, bit)| bits.of(*bit, p[usize::from(*node)]))
                            .sum();
                        *cost = (more + tail) as u16;
                    }
                }
            }
        }
    }

    /// `level` where the position's tables are in hand.
    #[inline(always)]
    pub(super) fn table(
        &self,
        tables: &[[u16; VARIABLE + 1]; 3],
        context: usize,
        level: usize,
    ) -> u32 {
        u32::from(tables[context.min(2)][level.min(VARIABLE)])
            + u32::from(self.fixed[level & MOST_LEVEL as usize])
    }

    /// The tables of a kind of block, for the inner loops.
    #[inline(always)]
    pub(super) fn positions(&self, kind: usize) -> &[[[u16; VARIABLE + 1]; 3]; 16] {
        &self.levels[kind & 3]
    }

    /// The end of the block told at a position (16 is past the last, where
    /// it is not told).
    #[inline(always)]
    pub(super) fn end(&self, kind: usize, position: usize, context: usize) -> u32 {
        u32::from(self.ends[kind & 3][position.min(16)][context.min(2)])
    }

    #[inline(always)]
    pub(super) fn start(&self, kind: usize, first: usize, context: usize) -> u32 {
        if context == 0 {
            u32::from(self.starts[kind & 3][first & 1])
        } else {
            0
        }
    }

    /// What a block costs whose levels' magnitudes `level` gives by
    /// position (in zigzag order) and of which bit `n` of `nonzero` says
    /// whether the one at position `n` is not zero.
    #[inline(always)]
    pub(super) fn block(
        &self,
        kind: usize,
        first: usize,
        context: usize,
        nonzero: u32,
        level: impl Fn(usize) -> usize,
    ) -> u32 {
        if nonzero == 0 {
            return self.end(kind, first, context);
        }
        let last = (31 - nonzero.leading_zeros()) as usize & 15;
        let tables = self.positions(kind);
        let mut total = self.start(kind, first, context);
        let mut context = context.min(2);
        for (position, table) in tables.iter().enumerate().take(last + 1).skip(first) {
            let level = level(position);
            total += u32::from(table[context][level.min(VARIABLE)])
                + u32::from(self.fixed[level & MOST_LEVEL as usize]);
            context = level.min(2);
        }
        total + self.end(kind, last + 1, context)
    }
}

/// How often each node of the tree of tokens was gone through, and with
/// which bit.
#[derive(Clone)]
pub(super) struct Counts(Vec<[u32; 2]>);

impl Counts {
    pub(super) fn new() -> Counts {
        Counts(vec![[0; 2]; 1056])
    }

    pub(super) fn add(&mut self, other: &Counts) {
        for (sum, count) in self.0.iter_mut().zip(&other.0) {
            sum[0] += count[0];
            sum[1] += count[1];
        }
    }

    /// The probabilities to write under: the default ones but where others
    /// save more than telling them costs.
    pub(super) fn probabilities(&self, bits: &BitCosts) -> [u8; 1056] {
        let mut out = COEFF_PROBS;
        for (index, ([zeros, ones], probability)) in self.0.iter().zip(&mut out).enumerate() {
            let total = u64::from(*zeros) + u64::from(*ones);
            if total == 0 {
                continue;
            }
            let suited = ((u64::from(*zeros) * 256 + total / 2) / total).clamp(1, 255) as u8;
            let cost = |probability: u8| {
                u64::from(*zeros) * u64::from(bits.of(false, probability))
                    + u64::from(*ones) * u64::from(bits.of(true, probability))
            };
            let update = COEFF_UPDATE_PROBS[index];
            let kept = cost(*probability) + u64::from(bits.of(false, update));
            let told = cost(suited) + u64::from(bits.of(true, update)) + 8 * 256;
            if told < kept {
                *probability = suited;
            }
        }
        out
    }

    /// The probabilities these counts suggest for later blocks: where there
    /// are few, near the ones given.
    pub(super) fn estimate(&self, before: &[u8; 1056]) -> [u8; 1056] {
        let mut out = *before;
        for ([zeros, ones], probability) in self.0.iter().zip(&mut out) {
            const WEIGHT: u64 = 16;
            let total = u64::from(*zeros) + u64::from(*ones) + WEIGHT;
            let zeros = u64::from(*zeros) * 256 + u64::from(*probability) * WEIGHT;
            *probability = ((zeros + total / 2) / total).clamp(1, 255) as u8;
        }
        out
    }
}

/// Bits to write, in order: the bit in the highest place, and below it the
/// place of its probability in the table or, with `FIXED`, itself.
#[derive(Default)]
pub(super) struct Tokens(Vec<u16>);

const SET: u16 = 1 << 15;
const FIXED: u16 = 1 << 14;

impl Tokens {
    pub(super) fn with_capacity(tokens: usize) -> Tokens {
        Tokens(Vec::with_capacity(tokens))
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    fn counted(&mut self, counts: &mut Counts, place: usize, bit: bool) {
        if let Some(count) = counts.0.get_mut(place) {
            count[usize::from(bit)] += 1;
        }
        self.0.push(place as u16 | if bit { SET } else { 0 });
    }

    #[inline(always)]
    fn fixed(&mut self, probability: u8, bit: bool) {
        self.0
            .push(FIXED | u16::from(probability) | if bit { SET } else { 0 });
    }

    /// Adds a block of levels in zigzag order from `first` on; whether any
    /// is not zero.
    pub(super) fn block(
        &mut self,
        counts: &mut Counts,
        kind: usize,
        first: usize,
        context: usize,
        levels: &[i16; 16],
    ) -> bool {
        let end = levels.iter().rposition(|level| *level != 0);
        let end = end.map_or(0, |last| last + 1);
        let mut at = place(kind, first, context);
        if end <= first {
            self.counted(counts, at, false);
            return false;
        }
        self.counted(counts, at, true);
        for (position, value) in levels.iter().enumerate().take(end).skip(first) {
            let level = usize::from(value.unsigned_abs());
            self.counted(counts, at + 1, level != 0);
            if level == 0 {
                at = place(kind, position + 1, 0);
                continue;
            }
            self.counted(counts, at + 2, level > 1);
            if level > 1 {
                for (node, bit) in level_nodes(level).0 {
                    self.counted(counts, at + usize::from(*node), *bit);
                }
                let (base, probabilities) = extra_bits(level);
                let extra = level - base;
                for (index, probability) in probabilities.iter().enumerate() {
                    let bit = (extra >> (probabilities.len() - 1 - index)) & 1 != 0;
                    self.fixed(*probability, bit);
                }
            }
            self.fixed(128, *value < 0);
            if position == 15 {
                break;
            }
            at = place(kind, position + 1, level.min(2));
            self.counted(counts, at, position + 1 < end);
        }
        true
    }

    pub(super) fn write(&self, out: &mut BoolEncoder, probabilities: &[u8; 1056]) {
        for token in &self.0 {
            let probability = if token & FIXED != 0 {
                *token as u8
            } else {
                probabilities[usize::from(token & 0x7ff).min(1055)]
            };
            out.put(token & SET != 0, probability);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bit_costs_the_logarithm_of_its_probability() {
        let bits = BitCosts::new();
        assert_eq!(bits.of(false, 128), 256);
        assert_eq!(bits.of(false, 64), 512);
        assert_eq!(bits.of(true, 192), 512);
        for probability in 1..=255u8 {
            let exact = -256.0 * (f64::from(probability) / 256.0).log2();
            let cost = f64::from(bits.of(false, probability));
            assert!(
                (cost - exact).abs() < 1.0,
                "{probability}: {cost}, not {exact}"
            );
        }
    }
}
