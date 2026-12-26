//! Chooses how each macroblock is predicted and quantized, by what it
//! costs and what it loses.

use super::super::lossy::{ZIGZAG, as_bmode, inverse_wht};
use super::dsp::{self, Around, Blocks, LANES, NONE};
use super::quant::Segment;
use super::tokens::{
    BitCosts, CHROMA, Costs, Counts, LUMA_AC, LUMA_DC, LUMA_WHOLE, ModeCosts, Tokens,
};

/// The planes of a picture, whole macroblocks.
#[derive(Default)]
pub(super) struct Picture {
    pub(super) wide: usize,
    pub(super) high: usize,
    pub(super) y: Vec<u8>,
    pub(super) u: Vec<u8>,
    pub(super) v: Vec<u8>,
}

/// Where the blocks along an edge of a macroblock were not all zeros.
#[derive(Clone, Copy, Default)]
struct Filled {
    y: [bool; 4],
    u: [bool; 2],
    v: [bool; 2],
    whole: bool,
}

/// What the macroblock below needs of one: its last row of samples, of 4x4
/// modes, and of blocks.
#[derive(Clone, Copy)]
pub(super) struct Edge {
    y: [u8; 16],
    u: [u8; 8],
    v: [u8; 8],
    modes: [u8; 4],
    filled: Filled,
}

/// What stands above the first row and to the left of the first column.
const ABOVE: u8 = 127;
const LEFT: u8 = 129;

impl Edge {
    pub(super) const NONE: Edge = Edge {
        y: [ABOVE; 16],
        u: [ABOVE; 8],
        v: [ABOVE; 8],
        modes: [0; 4],
        filled: Filled {
            y: [false; 4],
            u: [false; 2],
            v: [false; 2],
            whole: false,
        },
    };
}

/// How a macroblock is predicted, for the partition of modes.
#[derive(Clone, Copy)]
pub(super) struct Choice {
    pub(super) segment: u8,
    /// Every coefficient is zero.
    pub(super) skipped: bool,
    pub(super) split: bool,
    pub(super) luma: u8,
    pub(super) blocks: [u8; 16],
    pub(super) chroma: u8,
}

/// How much is tried.
#[derive(Clone, Copy, Default)]
pub(super) struct Search {
    /// How many of the four whole-block predictions are coded in full.
    pub(super) whole: usize,
    /// How many of the ten 4x4 predictions are coded in full; none are
    /// where a macroblock is always whole.
    pub(super) split: usize,
    pub(super) chroma: usize,
    /// A whole prediction whose score is worth no more than this many bits
    /// is taken without a look at the 4x4 ones, which cost about as much to
    /// say alone.
    pub(super) whole_enough: u32,
    /// How much worse than the first, in 64ths, a whole prediction may look
    /// and still be coded in full.
    pub(super) whole_reach: i64,
    /// Whether the coefficients chosen go through the trellis.
    pub(super) trellis: bool,
    /// Whether every prediction tried does.
    pub(super) trellis_all: bool,
    pub(super) trellis_chroma: bool,
    /// The most a macroblock's 4x4 predictions may cost to say, in 1/256
    /// of a bit.
    pub(super) most_split_bits: u32,
    /// Only the prediction that costs the least to say.
    pub(super) is_plain: bool,
}

/// What every row of macroblocks reads.
pub(super) struct Shared<'a> {
    pub(super) picture: &'a Picture,
    pub(super) segments: &'a [Segment],
    /// Each macroblock's segment.
    pub(super) map: &'a [u8],
    pub(super) costs: &'a Costs,
    pub(super) modes: &'a ModeCosts,
    pub(super) bits: &'a BitCosts,
    pub(super) search: Search,
}

/// The cost of saying each prediction of a whole macroblock, the bit that
/// says it is whole with it, and of its chroma.
struct WholeCosts {
    split: u32,
    luma: [u32; 4],
    chroma: [u32; 4],
}

impl WholeCosts {
    fn new(bits: &BitCosts) -> WholeCosts {
        let whole = bits.of(true, 145);
        let (plain, moving) = (bits.of(false, 156), bits.of(true, 156));
        let other = bits.of(true, 142);
        let last = other + bits.of(true, 114);
        WholeCosts {
            split: bits.of(false, 145),
            luma: [
                whole + plain + bits.of(false, 163),
                whole + plain + bits.of(true, 163),
                whole + moving + bits.of(false, 128),
                whole + moving + bits.of(true, 128),
            ],
            chroma: [
                bits.of(false, 142),
                other + bits.of(false, 114),
                last + bits.of(false, 183),
                last + bits.of(true, 183),
            ],
        }
    }
}

/// A macroblock's luma as it would be coded.
struct Luma {
    score: i64,
    mode: u8,
    blocks: [u8; 16],
    whole: [i16; 16],
    /// In rows of samples each, sixteen blocks.
    levels: [Blocks; 2],
    masks: [[u16; LANES]; 2],
    samples: [Blocks; 2],
}

struct Chroma {
    mode: u8,
    levels: Blocks,
    masks: [u16; LANES],
    samples: Blocks,
}

/// One row of macroblocks being coded.
pub(super) struct Row<'a> {
    shared: &'a Shared<'a>,
    whole_costs: WholeCosts,
    row: usize,
    /// The row above, as far as it is known.
    pub(super) above: Vec<Edge>,
    left: Edge,
    pub(super) choices: Vec<Choice>,
    pub(super) tokens: Tokens,
    pub(super) counts: Counts,
}

/// Where a lane's samples lie in the plane of a strip.
#[inline(always)]
fn load(plane: &[u8], stride: usize, x: usize, y: usize, out: &mut Blocks, lanes: [usize; 4]) {
    for (row, line) in plane[y * stride + x..].chunks(stride).take(8).enumerate() {
        for (block, lane) in lanes.iter().enumerate() {
            if *lane >= 4 {
                continue;
            }
            for step in 0..4 {
                out[(row & 3) * 4 + step][lane + (row >> 2) * 4] =
                    i16::from(line[block * 4 + step]);
            }
        }
    }
}

/// The places of the `count` least values.
fn least<const N: usize>(values: &[i64; N], count: usize) -> ([u8; N], usize) {
    let mut order = [0u8; N];
    let count = count.min(N);
    let mut taken = [false; N];
    for slot in order.iter_mut().take(count) {
        let mut best = (i64::MAX, 0);
        for (index, value) in values.iter().enumerate() {
            if !taken[index] && *value < best.0 {
                best = (*value, index);
            }
        }
        taken[best.1] = true;
        *slot = best.1 as u8;
    }
    (order, count)
}

fn lane_of(blocks: &Blocks, lane: usize) -> [i16; 16] {
    std::array::from_fn(|at| blocks[at][lane & 7])
}

fn set_lane(blocks: &mut Blocks, lane: usize, values: &[i16; 16]) {
    for (row, value) in blocks.iter_mut().zip(values) {
        row[lane & 7] = *value;
    }
}

impl<'a> Row<'a> {
    pub(super) fn new(shared: &'a Shared<'a>, row: usize) -> Row<'a> {
        let wide = shared.picture.wide;
        Row {
            shared,
            whole_costs: WholeCosts::new(shared.bits),
            row,
            above: vec![Edge::NONE; wide],
            left: Edge::NONE,
            choices: Vec::with_capacity(wide),
            tokens: Tokens::with_capacity(wide * 128),
            counts: Counts::new(),
        }
    }

    /// Codes the macroblock `column`; returns what the one below it needs.
    pub(super) fn code(&mut self, column: usize) -> Edge {
        let shared = self.shared;
        let picture = shared.picture;
        let map_index = self.row * picture.wide + column;
        let segment_index = shared.map.get(map_index).copied().unwrap_or(0);
        let segment = &shared.segments[usize::from(segment_index)];
        let stride = picture.wide * 16;
        let mut source = [NONE; 2];
        for (half, source) in source.iter_mut().enumerate() {
            let y = self.row * 16 + half * 8;
            load(&picture.y, stride, column * 16, y, source, [0, 1, 2, 3]);
        }
        let mut chroma_source = NONE;
        for (plane, first) in [(&picture.u, 0), (&picture.v, 2)] {
            let lanes = [first, first + 1, 9, 9];
            let (x, y) = (column * 8, self.row * 8);
            load(plane, stride / 2, x, y, &mut chroma_source, lanes);
        }
        if column == 0 {
            self.left = Edge {
                y: [LEFT; 16],
                u: [LEFT; 8],
                v: [LEFT; 8],
                ..Edge::NONE
            };
        }
        let above = self.above[column];
        let corner = |pick: fn(&Edge) -> u8| {
            if self.row == 0 {
                ABOVE
            } else if column == 0 {
                LEFT
            } else {
                pick(&self.above[column - 1])
            }
        };
        let corners = [
            corner(|edge| edge.y[15]),
            corner(|edge| edge.u[7]),
            corner(|edge| edge.v[7]),
        ];
        let (has_above, has_left) = (self.row > 0, column > 0);
        let around = |above: &'_ [u8], left: &'_ [u8], corner: u8| -> [u8; 33] {
            let mut out = [corner; 33];
            out[..above.len()].copy_from_slice(above);
            out[16..16 + left.len()].copy_from_slice(left);
            out
        };
        let sides = [
            around(&above.y, &self.left.y, corners[0]),
            around(&above.u, &self.left.u, corners[1]),
            around(&above.v, &self.left.v, corners[2]),
        ];
        let view = |side: usize| Around {
            above: &sides[side][..16],
            left: &sides[side][16..32],
            corner: corners[side],
            has_above,
            has_left,
        };

        let mut luma = self.whole_luma(segment, &source, &view(0), &above);
        let mut split = false;
        let enough = segment.lambda * i64::from(shared.search.whole_enough * 256);
        if shared.search.split > 0 && luma.score > enough {
            let mut beyond = [ABOVE; 4];
            if self.row > 0 {
                match self.above.get(column + 1) {
                    Some(next) => beyond.copy_from_slice(&next.y[..4]),
                    None => beyond = [above.y[15]; 4],
                }
            }
            let other = self.split_luma(segment, &source, &view(0), &above, beyond, luma.score);
            if let Some(other) = other {
                luma = other;
                split = true;
            }
        }
        let chroma = self.chroma(segment, &chroma_source, &view(1), &view(2), &above);

        let mut filled = above.filled;
        let mut left_filled = self.left.filled;
        let is_empty = |masks: &[u16; LANES]| masks.iter().all(|mask| *mask == 0);
        let skipped = is_empty(&luma.masks[0])
            && is_empty(&luma.masks[1])
            && is_empty(&chroma.masks)
            && (split || luma.whole == [0; 16]);
        if skipped {
            let whole = |filled: &Filled| Filled {
                whole: split && filled.whole,
                ..Filled::default()
            };
            filled = whole(&filled);
            left_filled = whole(&left_filled);
        } else {
            let (tokens, counts) = (&mut self.tokens, &mut self.counts);
            let zigzag = |levels: &Blocks, lane: usize| -> [i16; 16] {
                std::array::from_fn(|position| levels[ZIGZAG[position] & 15][lane & 7])
            };
            let (kind, first) = if split { (LUMA_WHOLE, 0) } else { (LUMA_AC, 1) };
            if !split {
                let context = usize::from(filled.whole) + usize::from(left_filled.whole);
                let levels = std::array::from_fn(|position| luma.whole[ZIGZAG[position] & 15]);
                let any = tokens.block(counts, LUMA_DC, 0, context, &levels);
                filled.whole = any;
                left_filled.whole = any;
            }
            for block in 0..16 {
                let (x, y) = (block % 4, block / 4);
                let context = usize::from(filled.y[x]) + usize::from(left_filled.y[y]);
                let levels = zigzag(&luma.levels[block / 8], block % 8);
                let any = tokens.block(counts, kind, first, context, &levels);
                filled.y[x] = any;
                left_filled.y[y] = any;
            }
            for plane in 0..2 {
                let (top, left) = if plane == 0 {
                    (&mut filled.u, &mut left_filled.u)
                } else {
                    (&mut filled.v, &mut left_filled.v)
                };
                for block in 0..4 {
                    let (x, y) = (block % 2, block / 2);
                    let context = usize::from(top[x]) + usize::from(left[y]);
                    let levels = zigzag(&chroma.levels, y * 4 + plane * 2 + x);
                    let any = tokens.block(counts, CHROMA, 0, context, &levels);
                    top[x] = any;
                    left[y] = any;
                }
            }
        }
        self.choices.push(Choice {
            segment: segment_index,
            skipped,
            split,
            luma: luma.mode,
            blocks: luma.blocks,
            chroma: chroma.mode,
        });

        let sample = |blocks: &Blocks, x: usize, y: usize, first: usize| -> u8 {
            blocks[(y & 3) * 4 + (x & 3)][((y >> 2) * 4 + (x >> 2) + first) & 7] as u8
        };
        self.left = Edge {
            y: std::array::from_fn(|y| sample(&luma.samples[y / 8], 15, y % 8, 0)),
            u: std::array::from_fn(|y| sample(&chroma.samples, 7, y, 0)),
            v: std::array::from_fn(|y| sample(&chroma.samples, 7, y, 2)),
            modes: std::array::from_fn(|y| luma.blocks[y * 4 + 3]),
            filled: left_filled,
        };
        Edge {
            y: std::array::from_fn(|x| sample(&luma.samples[1], x, 7, 0)),
            u: std::array::from_fn(|x| sample(&chroma.samples, x, 7, 0)),
            v: std::array::from_fn(|x| sample(&chroma.samples, x, 7, 2)),
            modes: std::array::from_fn(|x| luma.blocks[12 + x]),
            filled,
        }
    }

    /// The best of the predictions of a whole macroblock.
    fn whole_luma(
        &self,
        segment: &Segment,
        source: &[Blocks; 2],
        around: &Around,
        above: &Edge,
    ) -> Luma {
        let search = &self.shared.search;
        let predictions = dsp::predict_luma(around);
        let mut rough = [0i64; 4];
        for (mode, rough) in rough.iter_mut().enumerate() {
            let sum: i32 = (0..2)
                .map(|half| {
                    let sums = dsp::magnitudes(&source[half], &predictions[half][mode]);
                    sums.iter().sum::<i32>()
                })
                .sum();
            *rough = segment.rough(sum, self.whole_costs.luma[mode]);
        }
        let (mut order, mut count) = least(&rough, search.whole.max(1));
        if search.is_plain {
            (order, count) = ([0; 4], 1);
        }
        // One that looks a good deal worse than the first is not worth coding.
        let first = rough[usize::from(order[0]) & 3];
        let near = first + first * search.whole_reach / 64;
        while count > 1 && rough[usize::from(order[count - 1]) & 3] > near {
            count -= 1;
        }
        let mut best: Option<Luma> = None;
        for mode in &order[..count] {
            let index = usize::from(*mode) & 3;
            let predictions = [&predictions[0][index], &predictions[1][index]];
            let trellis = search.trellis_all || (search.trellis && count == 1);
            let mut luma = self.code_whole(segment, source, predictions, above, trellis);
            luma.mode = *mode;
            luma.score += segment.lambda * i64::from(self.whole_costs.luma[index]);
            if best.as_ref().is_none_or(|best| luma.score < best.score) {
                best = Some(luma);
            }
        }
        let mut best = best.unwrap_or_else(unreachable_luma);
        if search.trellis && !search.trellis_all && count > 1 {
            let index = usize::from(best.mode) & 3;
            let predictions = [&predictions[0][index], &predictions[1][index]];
            let mut luma = self.code_whole(segment, source, predictions, above, true);
            luma.score += segment.lambda * i64::from(self.whole_costs.luma[index]);
            luma.mode = best.mode;
            best = luma;
        }
        best.blocks = [as_bmode(best.mode); 16];
        best
    }

    fn code_whole(
        &self,
        segment: &Segment,
        source: &[Blocks; 2],
        predictions: [&Blocks; 2],
        above: &Edge,
        trellis: bool,
    ) -> Luma {
        let costs = self.shared.costs;
        let mut coefficients = [NONE; 2];
        let mut dcs = [0i16; 16];
        for half in 0..2 {
            coefficients[half] = dsp::forward(&dsp::subtract(&source[half], predictions[half]));
            dcs[half * 8..half * 8 + 8].copy_from_slice(&coefficients[half][0]);
        }
        let context = usize::from(above.filled.whole) + usize::from(self.left.filled.whole);
        let mut lanes = NONE;
        set_lane(&mut lanes, 0, &dsp::forward_wht(&dcs));
        let (whole_levels, whole_masks) = segment.whole.quantize(&lanes);
        let whole = lane_of(&whole_levels, 0);
        let mask = u32::from(whole_masks[0]);
        let mut rate = costs.block(LUMA_DC, 0, context, mask, |position| {
            usize::from(whole[ZIGZAG[position & 15] & 15].unsigned_abs())
        });
        let steps = &segment.whole.steps;
        let back: [i16; 16] = std::array::from_fn(|at| whole[at].wrapping_mul(steps[at]));
        let mut whole_samples = [0i16; 256];
        inverse_wht(&back, &mut whole_samples);

        let mut top = above.filled.y;
        let mut left = self.left.filled.y;
        let mut levels = [NONE; 2];
        let mut masks = [[0u16; LANES]; 2];
        let mut samples = [NONE; 2];
        let mut distortion = 0i64;
        for half in 0..2 {
            let (mut half_levels, mut half_masks) = segment.luma.quantize(&coefficients[half]);
            half_levels[0] = [0; LANES];
            for lane in 0..LANES {
                half_masks[lane] &= !1;
                let (x, y) = (lane % 4, half * 2 + lane / 4);
                let context = usize::from(top[x]) + usize::from(left[y]);
                let mut mask = u32::from(half_masks[lane]);
                if trellis && mask != 0 {
                    let (better, better_mask) = segment.luma.trellis(
                        &lane_of(&coefficients[half], lane),
                        costs,
                        (LUMA_AC, 1, context),
                        segment.lambda_trellis,
                        &segment.weights,
                    );
                    set_lane(&mut half_levels, lane, &better);
                    mask = better_mask;
                    half_masks[lane] = mask as u16;
                }
                rate += costs.block(LUMA_AC, 1, context, mask, |position| {
                    usize::from(half_levels[ZIGZAG[position & 15] & 15][lane].unsigned_abs())
                });
                top[x] = mask != 0;
                left[y] = mask != 0;
            }
            let mut back = segment.luma.dequantize(&half_levels);
            for lane in 0..LANES {
                back[0][lane] = whole_samples[(half * 8 + lane) * 16];
            }
            samples[half] = dsp::inverse(&back, predictions[half]);
            let squares = dsp::squares(&source[half], &samples[half]);
            distortion += i64::from(squares.iter().sum::<i32>()) * 256;
            levels[half] = half_levels;
            masks[half] = half_masks;
        }
        Luma {
            score: distortion + segment.lambda * i64::from(rate),
            mode: 0,
            blocks: [0; 16],
            whole,
            levels,
            masks,
            samples,
        }
    }

    /// The macroblock with a prediction for each 4x4 block, when that is
    /// better than `limit`.
    fn split_luma(
        &self,
        segment: &Segment,
        source: &[Blocks; 2],
        around: &Around,
        above: &Edge,
        beyond: [u8; 4],
        limit: i64,
    ) -> Option<Luma> {
        const STRIDE: usize = 32;
        let search = &self.shared.search;
        let costs = self.shared.costs;
        let mut work = [0u8; STRIDE * 17];
        work[0] = around.corner;
        work[1..17].copy_from_slice(&around.above[..16]);
        for (line, left) in work[STRIDE..].chunks_exact_mut(STRIDE).zip(around.left) {
            line[0] = *left;
        }
        for row in [0, 4, 8, 12] {
            work[row * STRIDE + 17..row * STRIDE + 21].copy_from_slice(&beyond);
        }
        let mut out = Luma {
            score: segment.lambda * i64::from(self.whole_costs.split),
            ..unreachable_luma()
        };
        let mut top = above.filled.y;
        let mut left = self.left.filled.y;
        let mut said = 0;
        for block in 0..16 {
            let (x, y) = (block % 4, block / 4);
            let at = (y * 4 + 1) * STRIDE + x * 4 + 1;
            let mut edge = [0u8; 13];
            for step in 0..4 {
                edge[step] = work[at + (3 - step) * STRIDE - 1];
            }
            edge[4..].copy_from_slice(&work[at - STRIDE - 1..at - STRIDE + 8]);
            let predictions = dsp::predict_blocks(&edge);
            let (half, lane) = (block / 8, block % 8);
            let wanted = lane_of(&source[half], lane);
            let mut wanted_lanes = NONE;
            for (lanes, value) in wanted_lanes.iter_mut().zip(&wanted) {
                *lanes = [*value; LANES];
            }
            let above_mode = if y == 0 {
                above.modes[x]
            } else {
                out.blocks[block - 4]
            };
            let left_mode = if x == 0 {
                self.left.modes[y]
            } else {
                out.blocks[block - 1]
            };
            let mode_costs = &self.shared.modes[usize::from(above_mode)][usize::from(left_mode)];
            let mut rough = [i64::MAX - 1; 10];
            for first in [0, 8] {
                let mut lanes = NONE;
                for (lanes, values) in lanes.iter_mut().zip(&predictions) {
                    lanes.copy_from_slice(&values[first..first + 8]);
                }
                let sums = dsp::magnitudes(&wanted_lanes, &lanes);
                for (index, sum) in sums.iter().enumerate().take(10 - first) {
                    let mode = first + index;
                    rough[mode] = segment.rough(*sum, u32::from(mode_costs[mode]));
                }
            }
            let (order, count) = least(&rough, search.split.min(LANES));
            let mut lanes = NONE;
            for (lanes, values) in lanes.iter_mut().zip(&predictions) {
                for (lane, mode) in lanes.iter_mut().zip(&order[..count]) {
                    *lane = values[usize::from(*mode) & 15];
                }
            }
            let coefficients = dsp::forward(&dsp::subtract(&wanted_lanes, &lanes));
            let (mut levels, mut masks) = segment.luma.quantize(&coefficients);
            let context = usize::from(top[x]) + usize::from(left[y]);
            let trellis = |lane: usize| {
                segment.luma.trellis(
                    &lane_of(&coefficients, lane),
                    costs,
                    (LUMA_WHOLE, 0, context),
                    segment.lambda_trellis,
                    &segment.weights,
                )
            };
            if search.trellis_all {
                for (lane, mask) in masks.iter_mut().enumerate().take(count) {
                    let (better, better_mask) = trellis(lane);
                    set_lane(&mut levels, lane, &better);
                    *mask = better_mask as u16;
                }
            }
            let mut samples = dsp::inverse(&segment.luma.dequantize(&levels), &lanes);
            let score = |levels: &Blocks, mask: u16, squares: i32, lane: usize| {
                let rate = costs.block(LUMA_WHOLE, 0, context, u32::from(mask), |position| {
                    usize::from(levels[ZIGZAG[position & 15] & 15][lane & 7].unsigned_abs())
                }) + u32::from(mode_costs[usize::from(order[lane])]);
                i64::from(squares) * 256 + segment.lambda * i64::from(rate)
            };
            let squares = dsp::squares(&wanted_lanes, &samples);
            let mut best = (i64::MAX, 0usize);
            for lane in 0..count {
                let score = score(&levels, masks[lane], squares[lane], lane);
                if score < best.0 {
                    best = (score, lane);
                }
            }
            let lane = best.1;
            if search.trellis && !search.trellis_all && masks[lane] != 0 {
                let (better, better_mask) = trellis(lane);
                set_lane(&mut levels, lane, &better);
                masks[lane] = better_mask as u16;
                samples = dsp::inverse(&segment.luma.dequantize(&levels), &lanes);
                let squares = dsp::squares(&wanted_lanes, &samples)[lane];
                best.0 = score(&levels, masks[lane], squares, lane);
            }
            out.score += best.0;
            said += u32::from(mode_costs[usize::from(order[lane])]);
            if out.score >= limit || said > search.most_split_bits {
                return None;
            }
            let chosen = lane_of(&samples, lane);
            for (row, values) in chosen.chunks_exact(4).enumerate() {
                for (step, value) in values.iter().enumerate() {
                    work[at + row * STRIDE + step] = *value as u8;
                }
            }
            let home = block % 8;
            set_lane(&mut out.samples[half], home, &chosen);
            set_lane(&mut out.levels[half], home, &lane_of(&levels, lane));
            out.masks[half][home] = masks[lane];
            out.blocks[block] = order[lane];
            top[x] = masks[lane] != 0;
            left[y] = masks[lane] != 0;
        }
        Some(out)
    }

    fn chroma(
        &self,
        segment: &Segment,
        source: &Blocks,
        u: &Around,
        v: &Around,
        above: &Edge,
    ) -> Chroma {
        let search = &self.shared.search;
        let costs = self.shared.costs;
        let predictions = dsp::predict_chroma(u, v);
        let mut rough = [0i64; 4];
        for ((rough, prediction), cost) in rough
            .iter_mut()
            .zip(&predictions)
            .zip(self.whole_costs.chroma)
        {
            let sum: i32 = dsp::magnitudes(source, prediction).iter().sum();
            *rough = segment.rough(sum, cost);
        }
        let (mut order, mut count) = least(&rough, search.chroma.max(1));
        if search.is_plain {
            (order, count) = ([0; 4], 1);
        }
        let mut best: Option<(i64, Chroma)> = None;
        for mode in &order[..count] {
            let prediction = &predictions[usize::from(*mode) & 3];
            let coefficients = dsp::forward(&dsp::subtract(source, prediction));
            let (mut levels, mut masks) = segment.chroma.quantize(&coefficients);
            let mut rate = self.whole_costs.chroma[usize::from(*mode) & 3];
            for plane in 0..2 {
                let (mut top, mut left) = if plane == 0 {
                    (above.filled.u, self.left.filled.u)
                } else {
                    (above.filled.v, self.left.filled.v)
                };
                for block in 0..4 {
                    let (x, y) = (block % 2, block / 2);
                    let lane = y * 4 + plane * 2 + x;
                    let context = usize::from(top[x]) + usize::from(left[y]);
                    if search.trellis_chroma && masks[lane] != 0 {
                        let (better, mask) = segment.chroma.trellis(
                            &lane_of(&coefficients, lane),
                            costs,
                            (CHROMA, 0, context),
                            segment.lambda_trellis_chroma,
                            &segment.weights,
                        );
                        set_lane(&mut levels, lane, &better);
                        masks[lane] = mask as u16;
                    }
                    let mask = u32::from(masks[lane]);
                    rate += costs.block(CHROMA, 0, context, mask, |position| {
                        usize::from(levels[ZIGZAG[position & 15] & 15][lane].unsigned_abs())
                    });
                    top[x] = mask != 0;
                    left[y] = mask != 0;
                }
            }
            let samples = dsp::inverse(&segment.chroma.dequantize(&levels), prediction);
            let squares: i32 = dsp::squares(source, &samples).iter().sum();
            let score = i64::from(squares) * 256 + segment.lambda_chroma * i64::from(rate);
            if best.as_ref().is_none_or(|best| score < best.0) {
                let chroma = Chroma {
                    mode: *mode,
                    levels,
                    masks,
                    samples,
                };
                best = Some((score, chroma));
            }
        }
        best.map_or(
            Chroma {
                mode: 0,
                levels: NONE,
                masks: [0; LANES],
                samples: predictions[0],
            },
            |best| best.1,
        )
    }
}

/// A macroblock's luma before anything is chosen.
fn unreachable_luma() -> Luma {
    Luma {
        score: 0,
        mode: 0,
        blocks: [0; 16],
        whole: [0; 16],
        levels: [NONE; 2],
        masks: [[0; LANES]; 2],
        samples: [NONE; 2],
    }
}
