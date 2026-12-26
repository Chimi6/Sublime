//! The arithmetic of the lossy encoder on eight 4x4 blocks at once: the
//! transforms and their inverses, the measures of distortion, and the
//! predictions.
//!
//! Eight blocks lie side by side as lanes: `Blocks[position][lane]`, the
//! sixteen positions of a block in rows. Every loop's inner loop goes over
//! the lanes, which is a vector's width of 16-bit numbers. The eight are
//! two rows of four neighbours in a macroblock (a `strip`: half its luma,
//! or its U and its V beside each other), or one block under eight
//! predictions.

use super::super::lossy::{avg2, avg3};

pub(super) const LANES: usize = 8;
pub(super) type Lane = [i16; LANES];
pub(super) type Blocks = [Lane; 16];

pub(super) const NONE: Blocks = [[0; LANES]; 16];

#[inline(always)]
fn each(map: impl Fn(usize) -> i16) -> Lane {
    let mut out = [0i16; LANES];
    for (lane, value) in out.iter_mut().enumerate() {
        *value = map(lane);
    }
    out
}

#[inline(always)]
fn plus(one: &Lane, other: &Lane) -> Lane {
    each(|lane| one[lane].wrapping_add(other[lane]))
}

#[inline(always)]
fn minus(one: &Lane, other: &Lane) -> Lane {
    each(|lane| one[lane].wrapping_sub(other[lane]))
}

/// `one * by + other * with + round`, shifted right by `shift`.
#[inline(always)]
fn rotate(one: &Lane, by: i16, other: &Lane, with: i16, round: i32, shift: u32) -> Lane {
    each(|lane| {
        let sum = i32::from(one[lane]) * i32::from(by) + i32::from(other[lane]) * i32::from(with);
        ((sum + round) >> shift) as i16
    })
}

pub(super) fn subtract(source: &Blocks, prediction: &Blocks) -> Blocks {
    let mut out = NONE;
    for ((out, source), prediction) in out.iter_mut().zip(source).zip(prediction) {
        *out = minus(source, prediction);
    }
    out
}

/// The forward transform the decoder's `add_idct` undoes, at eight times
/// the samples' scale over the block's side.
pub(super) fn forward(samples: &Blocks) -> Blocks {
    let mut rows = NONE;
    for row in 0..4 {
        let at = |column: usize| &samples[row * 4 + column];
        let outer_sum = plus(at(0), at(3));
        let inner_sum = plus(at(1), at(2));
        let inner = minus(at(1), at(2));
        let outer = minus(at(0), at(3));
        rows[row * 4] = each(|lane| (outer_sum[lane].wrapping_add(inner_sum[lane])) << 3);
        rows[row * 4 + 1] = rotate(&inner, 2217, &outer, 5352, 1812, 9);
        rows[row * 4 + 2] = each(|lane| (outer_sum[lane].wrapping_sub(inner_sum[lane])) << 3);
        rows[row * 4 + 3] = rotate(&outer, 2217, &inner, -5352, 937, 9);
    }
    let mut out = NONE;
    for column in 0..4 {
        let at = |row: usize| &rows[row * 4 + column];
        let outer_sum = plus(at(0), at(3));
        let inner_sum = plus(at(1), at(2));
        let inner = minus(at(1), at(2));
        let outer = minus(at(0), at(3));
        out[column] = each(|lane| (outer_sum[lane].wrapping_add(inner_sum[lane])) >> 4);
        out[4 + column] = rotate(&inner, 2217, &outer, 5352, 12_000, 16);
        out[8 + column] = each(|lane| (outer_sum[lane].wrapping_sub(inner_sum[lane])) >> 4);
        out[12 + column] = rotate(&outer, 2217, &inner, -5352, 51_000, 16);
    }
    out
}

/// `a * 20091 / 65536 + a`, as the decoder's `mul1`.
#[inline(always)]
fn mul1(value: i16) -> i16 {
    (((i32::from(value) * 20_091) >> 16) as i16).wrapping_add(value)
}

/// `a * 35468 / 65536`, as the decoder's `mul2`: the factor is past 16
/// bits, so the value is taken off and added again.
#[inline(always)]
fn mul2(value: i16) -> i16 {
    (((i32::from(value) * (35_468 - 65_536)) >> 16) as i16).wrapping_add(value)
}

/// The decoder's inverse transform of each block, added to its prediction:
/// the same samples, for coefficients an encoder can make.
pub(super) fn inverse(coefficients: &Blocks, prediction: &Blocks) -> Blocks {
    let mut columns = NONE;
    for index in 0..4 {
        let at = |row: usize| &coefficients[row * 4 + index];
        let sum = plus(at(0), at(2));
        let difference = minus(at(0), at(2));
        let (one, three) = (at(1), at(3));
        let low = each(|lane| mul2(one[lane]).wrapping_sub(mul1(three[lane])));
        let high = each(|lane| mul1(one[lane]).wrapping_add(mul2(three[lane])));
        columns[index] = plus(&sum, &high);
        columns[4 + index] = plus(&difference, &low);
        columns[8 + index] = minus(&difference, &low);
        columns[12 + index] = minus(&sum, &high);
    }
    let mut out = NONE;
    for row in 0..4 {
        let at = |column: usize| &columns[row * 4 + column];
        let rounded = each(|lane| at(0)[lane].wrapping_add(4));
        let sum = plus(&rounded, at(2));
        let difference = minus(&rounded, at(2));
        let (one, three) = (at(1), at(3));
        let low = each(|lane| mul2(one[lane]).wrapping_sub(mul1(three[lane])));
        let high = each(|lane| mul1(one[lane]).wrapping_add(mul2(three[lane])));
        let residuals = [
            plus(&sum, &high),
            plus(&difference, &low),
            minus(&difference, &low),
            minus(&sum, &high),
        ];
        for (column, residual) in residuals.iter().enumerate() {
            let prediction = &prediction[row * 4 + column];
            out[row * 4 + column] =
                each(|lane| (prediction[lane].wrapping_add(residual[lane] >> 3)).clamp(0, 255));
        }
    }
    out
}

/// The transform of the sixteen blocks' DC coefficients.
pub(super) fn forward_wht(input: &[i16; 16]) -> [i16; 16] {
    let mut rows = [0i32; 16];
    for row in 0..4 {
        let at = |column: usize| i32::from(input[row * 4 + column]);
        let a0 = at(0) + at(2);
        let a1 = at(1) + at(3);
        let a2 = at(1) - at(3);
        let a3 = at(0) - at(2);
        rows[row * 4] = a0 + a1;
        rows[row * 4 + 1] = a3 + a2;
        rows[row * 4 + 2] = a3 - a2;
        rows[row * 4 + 3] = a0 - a1;
    }
    let mut out = [0i16; 16];
    for column in 0..4 {
        let at = |row: usize| rows[row * 4 + column];
        let a0 = at(0) + at(2);
        let a1 = at(1) + at(3);
        let a2 = at(1) - at(3);
        let a3 = at(0) - at(2);
        out[column] = ((a0 + a1) >> 1) as i16;
        out[4 + column] = ((a3 + a2) >> 1) as i16;
        out[8 + column] = ((a3 - a2) >> 1) as i16;
        out[12 + column] = ((a0 - a1) >> 1) as i16;
    }
    out
}

/// The sum of squared differences of each block.
pub(super) fn squares(one: &Blocks, other: &Blocks) -> [i32; LANES] {
    let mut sums = [0i32; LANES];
    for (one, other) in one.iter().zip(other) {
        for ((sum, one), other) in sums.iter_mut().zip(one).zip(other) {
            let difference = i32::from(one.wrapping_sub(*other));
            *sum += difference * difference;
        }
    }
    sums
}

#[inline(always)]
fn hadamard(samples: &Blocks) -> Blocks {
    let mut rows = NONE;
    for row in 0..4 {
        let at = |column: usize| &samples[row * 4 + column];
        let a0 = plus(at(0), at(2));
        let a1 = plus(at(1), at(3));
        let a2 = minus(at(1), at(3));
        let a3 = minus(at(0), at(2));
        rows[row * 4] = plus(&a0, &a1);
        rows[row * 4 + 1] = plus(&a3, &a2);
        rows[row * 4 + 2] = minus(&a3, &a2);
        rows[row * 4 + 3] = minus(&a0, &a1);
    }
    let mut out = NONE;
    for column in 0..4 {
        let at = |row: usize| &rows[row * 4 + column];
        let a0 = plus(at(0), at(2));
        let a1 = plus(at(1), at(3));
        let a2 = minus(at(1), at(3));
        let a3 = minus(at(0), at(2));
        out[column] = plus(&a0, &a1);
        out[4 + column] = plus(&a3, &a2);
        out[8 + column] = minus(&a3, &a2);
        out[12 + column] = minus(&a0, &a1);
    }
    out
}

/// The sum of the magnitudes of each block's transformed difference.
pub(super) fn magnitudes(source: &Blocks, prediction: &Blocks) -> [i32; LANES] {
    let transformed = hadamard(&subtract(source, prediction));
    let mut sums = [0u16; LANES];
    for values in &transformed {
        for (sum, value) in sums.iter_mut().zip(values) {
            *sum = sum.wrapping_add((*value).max(value.wrapping_neg()) as u16);
        }
    }
    sums.map(i32::from)
}

// ---------------------------------------------------------- predictions

/// The samples around a strip or macroblock plane: above, to the left, and
/// the corner between.
pub(super) struct Around<'a> {
    pub(super) above: &'a [u8],
    pub(super) left: &'a [u8],
    pub(super) corner: u8,
    pub(super) has_above: bool,
    pub(super) has_left: bool,
}

/// The DC prediction of a plane of `size` a side.
fn dc(around: &Around, size: usize) -> i16 {
    let sum = |samples: &[u8]| -> u32 { samples[..size].iter().map(|v| u32::from(*v)).sum() };
    let shift = size.trailing_zeros();
    let half = size as u32 / 2;
    let value = match (around.has_above, around.has_left) {
        (true, true) => (sum(around.above) + sum(around.left) + size as u32) >> (shift + 1),
        (true, false) => (sum(around.above) + half) >> shift,
        (false, true) => (sum(around.left) + half) >> shift,
        (false, false) => 0x80,
    };
    value as i16
}

/// The four predictions (DC, vertical, horizontal, true motion) of the
/// lanes `lanes` of a strip, whose samples start at `(x, y)` of the plane
/// `around` is around; `wide` lanes make a row of blocks.
#[inline(always)]
fn predict_lanes(
    out: &mut [Blocks; 4],
    around: &Around,
    dc: i16,
    lanes: std::ops::Range<usize>,
    y: usize,
    wide: usize,
) {
    let mut above = [[0i16; LANES]; 4];
    let mut left = [[0i16; LANES]; 4];
    let first = lanes.start;
    for lane in lanes.clone() {
        let block = lane - first;
        for step in 0..4 {
            above[step][lane] = i16::from(around.above[(block % wide) * 4 + step]);
            left[step][lane] = i16::from(around.left[y + (lane / 4) * 4 + step]);
        }
    }
    let corner = i16::from(around.corner);
    for row in 0..4 {
        for column in 0..4 {
            let at = row * 4 + column;
            for lane in lanes.clone() {
                let (above, left) = (above[column][lane], left[row][lane]);
                out[0][at][lane] = dc;
                out[1][at][lane] = above;
                out[2][at][lane] = left;
                out[3][at][lane] = (above + left - corner).clamp(0, 255);
            }
        }
    }
}

/// The four predictions of a macroblock's luma, two strips each.
pub(super) fn predict_luma(around: &Around) -> [[Blocks; 4]; 2] {
    let dc = dc(around, 16);
    let mut out = [[NONE; 4]; 2];
    for (half, out) in out.iter_mut().enumerate() {
        predict_lanes(out, around, dc, 0..LANES, half * 8, 4);
    }
    out
}

/// The four predictions of a macroblock's chroma: U in the first two
/// lanes of each row of blocks, V in the others.
pub(super) fn predict_chroma(u: &Around, v: &Around) -> [Blocks; 4] {
    let mut out = [NONE; 4];
    for (plane, around) in [u, v].into_iter().enumerate() {
        let dc = dc(around, 8);
        for half in 0..2 {
            let first = half * 4 + plane * 2;
            predict_lanes(&mut out, around, dc, first..first + 2, 0, 2);
        }
    }
    out
}

/// Where each sample of each 4x4 prediction but true motion comes from
/// among `Edge`'s values: `[position][mode]`.
const SOURCES: [[u8; 10]; 16] = sources();

/// Places in the values of `predict_blocks`: the thirteen samples around a
/// block from the lowest on the left up over the corner to the last above
/// right; then each smoothed with its two neighbours (from 16), and
/// averaged with the next (from 32).
const CORNER: usize = 4;
const SMOOTH: usize = 16;
const PAIR: usize = 32;
const DC: usize = 48;

const fn sources() -> [[u8; 10]; 16] {
    let mut table = [[DC as u8; 10]; 16];
    let mut at = 0;
    while at < 16 {
        let (x, y) = (at % 4, at / 4);
        // Vertical and horizontal, smoothed.
        table[at][2] = (SMOOTH + CORNER + 1 + x) as u8;
        table[at][3] = (SMOOTH + CORNER - 1 - y) as u8;
        // Down left, down right: the smoothed edge along a diagonal.
        table[at][4] = (SMOOTH + CORNER + 2 + x + y) as u8;
        table[at][5] = (SMOOTH + CORNER + x - y) as u8;
        // Vertical right.
        table[at][6] = if x >= y / 2 {
            let along = x - y / 2;
            if y % 2 == 0 {
                (PAIR + CORNER + along) as u8
            } else {
                (SMOOTH + CORNER + along) as u8
            }
        } else {
            (SMOOTH + CORNER + 1 - y) as u8
        };
        // Vertical left, whose last two samples break the pattern.
        table[at][7] = if at == 11 {
            (SMOOTH + CORNER + 6) as u8
        } else if at == 15 {
            (SMOOTH + CORNER + 7) as u8
        } else if y % 2 == 0 {
            (PAIR + CORNER + 1 + x + y / 2) as u8
        } else {
            (SMOOTH + CORNER + 2 + x + y / 2) as u8
        };
        // Horizontal down.
        table[at][8] = if y >= x / 2 {
            let along = y - x / 2;
            if x % 2 == 0 {
                (PAIR + CORNER - 1 - along) as u8
            } else {
                (SMOOTH + CORNER - along) as u8
            }
        } else {
            (SMOOTH + CORNER + x - 1) as u8
        };
        // Horizontal up.
        let along = x + 2 * y;
        table[at][9] = if along > 5 {
            0
        } else if along == 5 {
            SMOOTH as u8
        } else if along % 2 == 0 {
            (PAIR + CORNER - 2 - along / 2) as u8
        } else {
            (SMOOTH + CORNER - 2 - along / 2) as u8
        };
        at += 1;
    }
    table
}

/// The ten predictions of a 4x4 block from the samples around it, the
/// lowest on the left first, up over the corner and along the eight above:
/// `[position][mode]`.
pub(super) fn predict_blocks(edge: &[u8; 13]) -> [[i16; 16]; 16] {
    let mut values = [0u8; 64];
    values[..13].copy_from_slice(edge);
    for at in 1..12 {
        values[SMOOTH + at] = avg3(edge[at - 1], edge[at], edge[at + 1]);
    }
    values[SMOOTH] = avg3(edge[1], edge[0], edge[0]);
    values[SMOOTH + 12] = avg3(edge[11], edge[12], edge[12]);
    for at in 0..12 {
        values[PAIR + at] = avg2(edge[at], edge[at + 1]);
    }
    let around = edge[..4].iter().chain(&edge[5..9]);
    let sum: u32 = around.map(|value| u32::from(*value)).sum();
    values[DC] = ((sum + 4) >> 3) as u8;
    let mut out = [[0i16; 16]; 16];
    let corner = i16::from(edge[CORNER]);
    for (at, (out, sources)) in out.iter_mut().zip(&SOURCES).enumerate() {
        for (value, source) in out.iter_mut().zip(sources) {
            *value = i16::from(values[usize::from(*source) & 63]);
        }
        let above = i16::from(edge[CORNER + 1 + at % 4]);
        let left = i16::from(edge[CORNER - 1 - at / 4]);
        out[1] = (above + left - corner).clamp(0, 255);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::super::lossy;
    use super::*;

    fn random(seed: &mut u32) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed
    }

    #[test]
    fn predictions_are_the_decoders() {
        let mut seed = 7;
        for _ in 0..500 {
            let mut edge = [0u8; 13];
            for value in &mut edge {
                *value = random(&mut seed) as u8;
            }
            let ours = predict_blocks(&edge);
            for mode in 0..10u8 {
                let mut buffer = [0u8; 32 * 5];
                buffer[..9].copy_from_slice(&edge[4..]);
                for row in 0..4 {
                    buffer[(row + 1) * 32] = edge[3 - row];
                }
                lossy::predict_4x4(&mut buffer, 33, mode);
                for at in 0..16 {
                    let theirs = buffer[33 + (at / 4) * 32 + at % 4];
                    let ours = ours[at][usize::from(mode)];
                    assert_eq!(i16::from(theirs), ours, "mode {mode} at {at}");
                }
            }
        }
    }

    #[test]
    fn whole_predictions_are_the_decoders() {
        let mut seed = 9;
        for round in 0..64 {
            let mut above = [0u8; 16];
            let mut left = [0u8; 16];
            for value in above.iter_mut().chain(&mut left) {
                *value = random(&mut seed) as u8;
            }
            let around = Around {
                above: &above,
                left: &left,
                corner: random(&mut seed) as u8,
                has_above: round & 1 != 0,
                has_left: round & 2 != 0,
            };
            let luma = predict_luma(&around);
            let chroma = predict_chroma(&around, &around);
            for mode in 0..4u8 {
                for size in [16usize, 8] {
                    let mut buffer = [0u8; 32 * 17];
                    buffer[0] = around.corner;
                    buffer[1..17].copy_from_slice(&above);
                    for row in 0..16 {
                        buffer[(row + 1) * 32] = left[row];
                    }
                    let (has_above, has_left) = (around.has_above, around.has_left);
                    lossy::predict_block(&mut buffer, 33, 32, size, mode, has_above, has_left);
                    for y in 0..size {
                        for x in 0..size {
                            let at = (y % 4) * 4 + x % 4;
                            let lane = (y / 4 % 2) * 4 + x / 4;
                            let theirs = i16::from(buffer[33 + y * 32 + x]);
                            if size == 16 {
                                let ours = luma[y / 8][usize::from(mode)][at][lane];
                                assert_eq!(ours, theirs);
                            } else {
                                assert_eq!(chroma[usize::from(mode)][at][lane], theirs);
                                assert_eq!(chroma[usize::from(mode)][at][lane + 2], theirs);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn inverse_is_the_decoders() {
        let mut seed = 5;
        for round in 0..2000 {
            let mut coefficients = NONE;
            let mut prediction = NONE;
            for at in 0..16 {
                for lane in 0..LANES {
                    let spread = [20, 200, 2100][round % 3];
                    if random(&mut seed) % 3 == 0 {
                        let value = random(&mut seed) % (2 * spread);
                        coefficients[at][lane] = (value as i32 - spread as i32) as i16;
                    }
                    prediction[at][lane] = (random(&mut seed) & 255) as i16;
                }
            }
            let ours = inverse(&coefficients, &prediction);
            for lane in 0..LANES {
                let input: [i16; 16] = std::array::from_fn(|at| coefficients[at][lane]);
                let mut buffer: [u8; 16] = std::array::from_fn(|at| prediction[at][lane] as u8);
                lossy::add_idct(&input, &mut buffer, 0, 4);
                for at in 0..16 {
                    assert_eq!(ours[at][lane], i16::from(buffer[at]));
                }
            }
        }
    }
}
