//! The wavelet levels put together into samples (annex F): the 5/3
//! transform in whole numbers and the 9/7 one in real ones.

/// A subband: its area, which it is (1 high across, 2 high down, 3 both,
/// 0 neither), and its number.
pub struct Band {
    pub area: [usize; 4],
    pub kind: usize,
    pub index: usize,
}

pub trait Sample: Copy + Default {
    /// Undoes the transform of a line whose even places hold the low
    /// half, `line` starting at an odd place when `is_odd`.
    fn lift(line: &mut [Self], is_odd: bool);
    /// A line of one sample at an odd place.
    fn alone(self) -> Self;
}

/// Runs `step` on each place of one parity with its two neighbours,
/// mirrored at the ends.
#[inline(always)]
fn each<T: Copy>(line: &mut [T], first: usize, step: impl Fn(T, T, T) -> T) {
    let count = line.len();
    let mut at = first;
    while at < count {
        let before = if at > 0 { line[at - 1] } else { line[1] };
        let after = if at + 1 < count {
            line[at + 1]
        } else {
            line[at - 1]
        };
        line[at] = step(line[at], before, after);
        at += 2;
    }
}

impl Sample for i32 {
    fn lift(line: &mut [i32], is_odd: bool) {
        let even = usize::from(is_odd);
        each(line, even, |value, before, after| {
            value.wrapping_sub((before.wrapping_add(after).wrapping_add(2)) >> 2)
        });
        each(line, 1 - even, |value, before, after| {
            value.wrapping_add(before.wrapping_add(after) >> 1)
        });
    }

    fn alone(self) -> i32 {
        self / 2
    }
}

impl Sample for f32 {
    fn lift(line: &mut [f32], is_odd: bool) {
        const STEPS: [f32; 4] = [0.443_506_85, 0.882_911_1, -0.052_980_12, -1.586_134_3];
        const SCALE: f32 = 1.230_174_1;
        let even = usize::from(is_odd);
        for (at, value) in line.iter_mut().enumerate() {
            *value *= if (at + even) % 2 == 0 {
                SCALE
            } else {
                1.0 / SCALE
            };
        }
        for (index, weight) in STEPS.iter().enumerate() {
            let first = if index % 2 == 0 { even } else { 1 - even };
            each(line, first, |value, before, after| {
                value - weight * (before + after)
            });
        }
    }

    fn alone(self) -> f32 {
        self / 2.0
    }
}

/// How many columns are lifted side by side.
const LANES: usize = 16;

/// Puts together a component's levels: `areas` the area of each, `levels`
/// the bands that come in at each, `of` a band's coefficients.
pub fn rebuild<T: Sample>(
    areas: &[[usize; 4]],
    levels: &[Vec<Band>],
    of: &dyn Fn(usize) -> Vec<T>,
) -> Vec<T> {
    let mut picture = match levels.first().and_then(|bands| bands.first()) {
        Some(band) => of(band.index),
        None => return Vec::new(),
    };
    for (level, bands) in levels.iter().enumerate().skip(1) {
        let area = areas[level];
        let (wide, high) = (area[2] - area[0], area[3] - area[1]);
        let mut whole = vec![T::default(); wide * high];
        let mut spread = |samples: &[T], from: [usize; 4], kind: usize| {
            let across = from[2] - from[0];
            if across == 0 {
                return;
            }
            for (row, line) in samples.chunks_exact(across).enumerate() {
                let y = 2 * (from[1] + row) + (kind >> 1) - area[1];
                let x = 2 * from[0] + (kind & 1) - area[0];
                let into = &mut whole[y * wide + x..(y + 1) * wide];
                for (slot, sample) in into.iter_mut().step_by(2).zip(line) {
                    *slot = *sample;
                }
            }
        };
        spread(&picture, areas[level - 1], 0);
        for band in bands {
            spread(&of(band.index), band.area, band.kind);
        }
        if wide > 0 && high > 0 {
            let is_odd = area[0] % 2 == 1;
            for line in whole.chunks_exact_mut(wide) {
                if wide > 1 {
                    T::lift(line, is_odd);
                } else if is_odd {
                    line[0] = line[0].alone();
                }
            }
            columns(&mut whole, wide, high, area[1] % 2 == 1);
        }
        picture = whole;
    }
    picture
}

/// The same down the columns, some at a time for the cache's sake.
fn columns<T: Sample>(whole: &mut [T], wide: usize, high: usize, is_odd: bool) {
    if high == 1 {
        if is_odd {
            for sample in whole {
                *sample = sample.alone();
            }
        }
        return;
    }
    let mut lines = vec![T::default(); high * LANES];
    for first in (0..wide).step_by(LANES) {
        let count = LANES.min(wide - first);
        for (row, line) in whole.chunks_exact(wide).enumerate() {
            for (lane, sample) in line[first..first + count].iter().enumerate() {
                lines[lane * high + row] = *sample;
            }
        }
        for line in lines.chunks_exact_mut(high).take(count) {
            T::lift(line, is_odd);
        }
        for (row, line) in whole.chunks_exact_mut(wide).enumerate() {
            for (lane, sample) in line[first..first + count].iter_mut().enumerate() {
                *sample = lines[lane * high + row];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_of_nothing_but_its_low_half_is_even() {
        let mut line = [8, 0, 8, 0, 8];
        i32::lift(&mut line, false);
        assert_eq!(line, [8; 5]);
        let mut line = [8.0f32, 0.0, 8.0, 0.0, 8.0];
        f32::lift(&mut line, false);
        assert!(
            line.iter().all(|value| (value - 8.0).abs() < 0.01),
            "{line:?}"
        );
    }
}
