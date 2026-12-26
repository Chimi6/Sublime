//! Quantizing: a segment's steps and rounding, plain and by trellis.

use super::super::lossy::ZIGZAG;
use super::super::tables::{AC_QUANT, DC_QUANT};
use super::dsp::{Blocks, LANES, NONE};
use super::tokens::{Costs, MOST_LEVEL};

const FIX: u32 = 17;

/// One kind of block's steps, and how it rounds.
pub(super) struct Matrix {
    pub(super) steps: [i16; 16],
    inverses: [u16; 16],
    /// Added before the division, in 1 / 2^17: less than a half, since a
    /// smaller level is cheaper.
    bias: [u32; 16],
}

impl Matrix {
    /// `bias` as `LUMA_BIAS` has it.
    fn new(dc: i32, ac: i32, bias: [u32; 3]) -> Matrix {
        let mut matrix = Matrix {
            steps: [ac as i16; 16],
            inverses: [((1i32 << FIX) / ac) as u16; 16],
            bias: std::array::from_fn(|at| {
                (bias[1] - bias[2] * (at % 4 + at / 4) as u32) << (FIX - 8)
            }),
        };
        matrix.steps[0] = dc as i16;
        matrix.inverses[0] = ((1i32 << FIX) / dc) as u16;
        matrix.bias[0] = bias[0] << (FIX - 8);
        matrix
    }

    /// Levels of eight blocks, in rows; bit `n` of a lane's mask says that
    /// the level at zigzag position `n` is not zero.
    pub(super) fn quantize(&self, coefficients: &Blocks) -> (Blocks, [u16; LANES]) {
        let mut levels = NONE;
        let mut masks = [0u16; LANES];
        for (position, at) in ZIGZAG.iter().enumerate() {
            let at = *at & 15;
            let (inverse, bias) = (u32::from(self.inverses[at]), self.bias[at]);
            let bit = 1u16 << position;
            let mut magnitudes = [0i16; LANES];
            for (level, value) in magnitudes.iter_mut().zip(&coefficients[at]) {
                let magnitude = (*value).max(value.wrapping_neg()) as u16;
                let level_wide = (u32::from(magnitude) * inverse + bias) >> FIX;
                *level = (level_wide as i16).min(MOST_LEVEL as i16);
            }
            for (mask, level) in masks.iter_mut().zip(&magnitudes) {
                *mask |= if *level != 0 { bit } else { 0 };
            }
            let signed = levels[at].iter_mut().zip(&magnitudes);
            for ((out, level), value) in signed.zip(&coefficients[at]) {
                let sign = *value >> 15;
                *out = (*level ^ sign).wrapping_sub(sign);
            }
        }
        (levels, masks)
    }

    pub(super) fn dequantize(&self, levels: &Blocks) -> Blocks {
        let mut out = NONE;
        for ((out, levels), step) in out.iter_mut().zip(levels).zip(&self.steps) {
            for (out, level) in out.iter_mut().zip(levels) {
                *out = level.wrapping_mul(*step);
            }
        }
        out
    }

    /// The levels of one block with the least sum of its distortion and,
    /// by `lambda`, its cost: at each position the level below, the one
    /// above or none, whichever the ones after it make best of. In rows,
    /// and which positions are not zero.
    pub(super) fn trellis(
        &self,
        coefficients: &[i16; 16],
        costs: &Costs,
        (kind, first, context): (usize, usize, usize),
        lambda: i64,
        weights: &[i64; 16],
    ) -> ([i16; 16], u32) {
        let mut levels = [0i16; 16];
        // Past the last coefficient that could be worth a level of one, all
        // are zero.
        let mut last = None;
        let mut errors = [0i64; 17];
        for position in (first..16).rev() {
            let at = ZIGZAG[position] & 15;
            let magnitude = i64::from(coefficients[at].unsigned_abs());
            errors[position] = errors[position + 1] + magnitude * magnitude * weights[at];
            if last.is_none() && magnitude * 2 > i64::from(self.steps[at]) {
                last = Some(position);
            }
        }
        let Some(last) = last else {
            return (levels, 0);
        };
        const FAR: i64 = i64::MAX / 4;
        let tables = costs.positions(kind);
        // The best way to each context (how large the level before was),
        // and its last level and context before.
        let mut best = [FAR; 3];
        best[context.min(2)] = lambda * i64::from(costs.start(kind, first, context));
        let mut ways = [[(0u16, 0u8); 3]; 16];
        let mut ended = (
            errors[first] + lambda * i64::from(costs.end(kind, first, context)),
            usize::MAX,
            0usize,
        );
        for position in first..=last {
            let at = ZIGZAG[position] & 15;
            let magnitude = i64::from(coefficients[at].unsigned_abs());
            let step = i64::from(self.steps[at]);
            let below = (magnitude * i64::from(self.inverses[at])) >> FIX;
            let below = below.min(i64::from(MOST_LEVEL) - 1);
            let rest = magnitude - below * step;
            let mut next = [FAR; 3];
            let way = &mut ways[position];
            let mut consider = |level: i64| {
                let error = magnitude - level * step;
                let distortion = error * error * weights[at];
                let level = level as usize;
                let mut least = (FAR, 0u8);
                for (context, before) in best.iter().enumerate() {
                    let cost = costs.table(&tables[position], context, level);
                    let score = before + lambda * i64::from(cost);
                    if score < least.0 {
                        least = (score, context as u8);
                    }
                }
                let score = least.0 + distortion;
                let context = level.min(2);
                if score < next[context] {
                    next[context] = score;
                    way[context] = (level as u16, least.1);
                }
            };
            if below > 0 {
                consider(below);
            }
            if rest * 3 > step {
                consider(below + 1);
            }
            if below < 2 {
                consider(0);
            }
            for (context, next) in next.iter().enumerate().skip(1) {
                let end = costs.end(kind, position + 1, context);
                let score = next + errors[position + 1] + lambda * i64::from(end);
                if score < ended.0 {
                    ended = (score, position, context);
                }
            }
            best = next;
        }
        let (_, mut position, mut context) = ended;
        let mut mask = 0;
        if position == usize::MAX {
            return (levels, 0);
        }
        loop {
            let (level, before) = ways[position][context];
            let at = ZIGZAG[position] & 15;
            if level != 0 {
                mask |= 1 << position;
                let level = level as i16;
                levels[at] = if coefficients[at] < 0 { -level } else { level };
            }
            if position == first {
                break;
            }
            position -= 1;
            context = usize::from(before);
        }
        (levels, mask)
    }
}

/// What a unit of squared error is in the trellis.
const WHOLE: i64 = 64;

/// What each frequency of a block's error counts for in the trellis, in
/// 1/`WHOLE`: less the higher it is, as the eye has it.
const fn weights() -> [i64; 16] {
    let mut out = [0; 16];
    let mut at = 0;
    while at < 16 {
        let along = (at % 4 + at / 4) as i64;
        out[at] = WHOLE - WHOLE * 8 * along / 60;
        at += 1;
    }
    out
}

/// How a level is rounded: what is added before the division for a DC, and
/// for the others, in 1/256, and how much less each step up in frequency
/// has. Set by trial on photographs, as is `weights`.
const LUMA_BIAS: [u32; 3] = [110, 98, 8];
const WHOLE_BIAS: [u32; 3] = [128, 128, 0];
const CHROMA_BIAS: [u32; 3] = [120, 122, 0];

/// What bits are worth beside errors, as shares of the squared step.
const LUMA_RATE: f64 = 0.02;
const CHROMA_RATE: f64 = 0.012;
const TRELLIS_RATE: f64 = 0.012;
const CHROMA_TRELLIS_RATE: f64 = 0.004;
/// The same beside a sum of magnitudes, as a share of the step.
const ROUGH_RATE: f64 = 0.6;

/// How a segment's macroblocks are quantized and weighed.
pub(super) struct Segment {
    pub(super) luma: Matrix,
    pub(super) whole: Matrix,
    pub(super) chroma: Matrix,
    /// What a 256th of a bit is worth, in 256ths of a squared difference.
    pub(super) lambda: i64,
    pub(super) lambda_chroma: i64,
    /// The same for the trellis, whose errors are in `WHOLE`ths.
    pub(super) lambda_trellis: i64,
    pub(super) lambda_trellis_chroma: i64,
    rough_rate: i64,
    pub(super) weights: [i64; 16],
}

/// What the quantizer's index is moved by for chroma's DC and AC.
#[derive(Clone, Copy, Default)]
pub(super) struct ChromaShift {
    pub(super) dc: i32,
    pub(super) ac: i32,
}

impl Segment {
    pub(super) fn new(index: i32, shift: ChromaShift) -> Segment {
        let dc = |index: i32| DC_QUANT[index.clamp(0, 127) as usize];
        let ac = |index: i32| AC_QUANT[index.clamp(0, 127) as usize];
        let luma_step = ac(index);
        let chroma_steps = [dc((index + shift.dc).min(117)), ac(index + shift.ac)];
        let whole_ac = ((ac(index) * 101_581) >> 16).max(8);
        let lambda =
            |step: i32, rate: f64| -> i64 { (f64::from(step * step) * rate).max(1.0) as i64 };
        Segment {
            luma: Matrix::new(dc(index), luma_step, LUMA_BIAS),
            whole: Matrix::new(dc(index) * 2, whole_ac, WHOLE_BIAS),
            chroma: Matrix::new(chroma_steps[0], chroma_steps[1], CHROMA_BIAS),
            lambda: lambda(luma_step, LUMA_RATE),
            lambda_chroma: lambda(chroma_steps[1], CHROMA_RATE),
            lambda_trellis: lambda(luma_step, TRELLIS_RATE),
            lambda_trellis_chroma: lambda(chroma_steps[1], CHROMA_TRELLIS_RATE),
            rough_rate: (f64::from(luma_step) * ROUGH_RATE) as i64,
            weights: weights(),
        }
    }
}

impl Segment {
    /// A first estimate of what a prediction is worth: the magnitudes of
    /// its transformed error, and what saying it costs.
    #[inline(always)]
    pub(super) fn rough(&self, magnitudes: i32, cost: u32) -> i64 {
        i64::from(magnitudes) * 256 + self.rough_rate * i64::from(cost)
    }
}
