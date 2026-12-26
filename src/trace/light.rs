//! Paper that the light falls on unevenly: a photo of a page with a hand's
//! shadow over it, a scan darker towards the spine. No one threshold parts
//! its ink from its paper, so the light is found all over the page and
//! divided out, and what is left is ink and paper as they are.
//!
//! The light is what the paper around a place shows: the picture in cells,
//! dark things narrower than a window filled from their surroundings (a
//! closing). What is wider is a shadow or a solid shape. Ink reflects a
//! sixth of what paper does and a shadow seldom takes that much, nor does
//! it change the colour: a step deeper than a shadow's, or into a colour
//! of its own, starts a shape, which takes the light of the paper round it.

use std::collections::VecDeque;

use super::raster::Raster;

/// Cells along the longer side: finer than the edge of a shadow.
const CELLS: usize = 256;

/// Dark things up to twice this and one cell wide are filled by the closing.
const REACH: usize = 5;

/// How far a cell looks for the paper it may be a step down from.
const STEP_REACH: usize = 3;

/// What is darker than this share of the paper beside it is no shadow, by
/// the values of the picture (a seventh of the light).
const DEEPEST: f32 = 0.38;

/// The farthest a cell's red or blue, to its lightness, may be from the
/// paper's.
const COLORED: f32 = 0.3;

/// The same of paper itself, which may be yellow, to gray: farther, it is
/// a door or the sky.
const TINTED: f32 = 0.6;

/// The value the paper has once the light is divided out.
const PAPER: f32 = 200.0;

/// The picture's side below which the light is not looked for unasked.
const LEAST_SIDE: usize = 200;

/// The darkest light on a page to the brightest: nearer, it is even, and
/// farther, what is dark is no shadow.
const EVEN: f32 = 0.85;
const TOO_DARK: f32 = 0.2;

/// The most of a page that solid shapes take.
const MOST_SOLID: f64 = 0.6;

/// The least of a page that is either paper or ink, and the most ink: a
/// photo of anything else has much between.
const LEAST_TOLD: f64 = 0.88;
const MOST_INK: f64 = 0.5;

/// Paper has a grain, and a camera noise, all over; a drawing has neither,
/// though it may have shades, and compression leaves some only beside its
/// edges. A tile, so many pixels wide, is grained when that many pixels lie
/// so far off the line between the two beside them; the least share of the
/// tiles without an edge that are, and how many are looked at, about.
const TILE: usize = 8;
const GRAINS: usize = 3;
const GRAIN: i32 = 2;
const LEAST_GRAINED: f64 = 0.58;
const TILES: usize = 2000;

/// The most the values of a tile without an edge differ, to the greatest,
/// and what that is at least: in the dark nothing shows.
const NO_EDGE: f32 = 0.22;
const DARK: u8 = 40;

/// The widest spread of the paper's values, as a share of its own.
const WIDEST_SPREAD: f32 = 0.08;

/// The light on a page, by cells.
struct Light {
    /// The side of a cell in pixels.
    side: usize,
    columns: usize,
    rows: usize,
    paper: Vec<f32>,
    /// The paper's red and blue, to its lightness.
    tint: (f32, f32),
    /// The cells inside solid shapes.
    solid: Vec<bool>,
}

/// The lightness of the picture (`light`, by pixel) on evenly lit paper,
/// moved so that ink is black, paper white, and what lies halfway between
/// them 127 or 128. None when no paper is found, or, unless it is asked
/// for, when the picture is not a page or the light on it is even.
pub fn evened(raster: &Raster, light: &[u8], is_asked: bool) -> Option<Vec<u8>> {
    let longest = raster.width.max(raster.height);
    if longest == 0 || (!is_asked && longest < LEAST_SIDE) {
        return None;
    }
    // First what costs least and tells a drawing.
    if !is_asked && !is_grained(light, raster.width) {
        return None;
    }
    let field = Light::new(raster, light)?;
    if !is_asked && !field.is_uneven() {
        return None;
    }
    let mut values = field.divided(raster.width, light);
    let levels = Levels::new(&values);
    if !is_asked && !levels.is_page() {
        return None;
    }
    let table = levels.table();
    for value in &mut values {
        *value = table[usize::from(*value)];
    }
    Some(values)
}

/// Whether what lies between the edges has a grain, from tiles all over.
fn is_grained(light: &[u8], width: usize) -> bool {
    let tiles = light.len() / (TILE * TILE);
    let mut apart = 1;
    while tiles / (apart * apart) > TILES {
        apart += 1;
    }
    let (mut grained, mut plain) = (0u64, 0u64);
    for band in light.chunks_exact(TILE * width).step_by(apart) {
        for tile in (0..width / TILE).step_by(apart) {
            let across = tile * TILE..(tile + 1) * TILE;
            let rows = || band.chunks_exact(width).map(|row| &row[across.clone()]);
            let (least, most) = rows().flatten().fold((u8::MAX, 0), |(least, most), value| {
                (least.min(*value), most.max(*value))
            });
            if most < DARK || f32::from(most - least) > NO_EDGE * f32::from(most) {
                continue;
            }
            let threes = rows().flat_map(|row| row.windows(3));
            let grains = threes.filter(|three| {
                let [before, own, after] = [0, 1, 2].map(|at| i32::from(three[at]));
                (before + after - 2 * own).abs() >= GRAIN
            });
            plain += 1;
            grained += u64::from(grains.count() >= GRAINS);
        }
    }
    plain > 0 && grained as f64 >= LEAST_GRAINED * plain as f64
}

/// The value a share of `values` is below.
fn quantile(values: &mut [f32], share: f32) -> Option<f32> {
    let place = (values.len() as f32 * share) as usize;
    let place = place.min(values.len().checked_sub(1)?);
    let (_, value, _) = values.select_nth_unstable_by(place, f32::total_cmp);
    Some(*value)
}

fn larger(one: f32, other: f32) -> f32 {
    if one > other { one } else { other }
}

fn smaller(one: f32, other: f32) -> f32 {
    if one < other { one } else { other }
}

impl Light {
    fn new(raster: &Raster, light: &[u8]) -> Option<Light> {
        let side = raster.width.max(raster.height).div_ceil(CELLS).max(1);
        let columns = raster.width.div_ceil(side);
        let rows = raster.height.div_ceil(side);
        let (means, colored) = cells(raster, light, side, columns);
        let tint = tint(&means, &colored);
        let open: Vec<f32> = means
            .iter()
            .zip(&colored)
            .map(|(mean, colored)| {
                let (red, blue) = shares(*mean, *colored);
                let is_colored = (red - tint.0).abs().max((blue - tint.1).abs()) > COLORED;
                if is_colored { 0.0 } else { *mean }
            })
            .collect();
        let widened = spread(&open, columns, REACH, larger);
        let paper = spread(&widened, columns, REACH, smaller);
        let mut around = spread(&paper, columns, STEP_REACH, larger);
        let mut field = Light {
            side,
            columns,
            rows,
            solid: paper
                .iter()
                .zip(&around)
                .map(|(paper, around)| *paper <= 0.0 || *paper < DEEPEST * around)
                .collect(),
            paper,
            tint,
        };
        if field.solid.iter().all(|is_solid| *is_solid) {
            return None;
        }
        field.fill(&mut around);
        field.clear_edges();
        Some(field)
    }

    fn beside(&self, cell: usize) -> impl Iterator<Item = usize> + use<> {
        let (columns, rows) = (self.columns, self.rows);
        let (column, row) = (cell % columns, cell / columns);
        let down = row.saturating_sub(1)..(row + 2).min(rows);
        down.flat_map(move |row| {
            let across = column.saturating_sub(1)..(column + 2).min(columns);
            across.map(move |column| row * columns + column)
        })
        .filter(move |other| *other != cell)
    }

    /// Gives the cells of solid shapes the light of the paper round them,
    /// from their edges inwards. `around` is the paper each may be a step
    /// down from; the inside of a wide shape is found so on the way.
    fn fill(&mut self, around: &mut [f32]) {
        let mut is_known: Vec<bool> = self.solid.iter().map(|is_solid| !is_solid).collect();
        let mut is_queued = vec![false; is_known.len()];
        let mut queue = VecDeque::new();
        for cell in 0..self.paper.len() {
            let least = 0.5 * around[cell];
            let is_edge = self.solid[cell]
                && self
                    .beside(cell)
                    .any(|other| is_known[other] && self.paper[other] >= least);
            if is_edge {
                queue.push_back(cell);
                is_queued[cell] = true;
            }
        }
        // A cell is queued once, so this ends.
        while let Some(cell) = queue.pop_front() {
            let known = || {
                let beside = self.beside(cell).filter(|other| is_known[*other]);
                beside.map(|other| self.paper[other])
            };
            // The inside of the shape may still pass for paper.
            let least = 0.5 * known().fold(0.0, f32::max);
            let (sum, count) = known()
                .filter(|paper| *paper >= least)
                .fold((0.0, 0.0), |(sum, count), paper| (sum + paper, count + 1.0));
            let paper = if count > 0.0 {
                sum / count
            } else {
                around[cell]
            };
            self.paper[cell] = paper;
            is_known[cell] = true;
            for other in self.beside(cell) {
                if !self.solid[other] && self.paper[other] < DEEPEST * paper {
                    self.solid[other] = true;
                    is_known[other] = false;
                    around[other] = paper;
                }
                let is_next = !is_known[other] && !is_queued[other];
                if is_next && paper >= 0.5 * around[other] {
                    queue.push_back(other);
                    is_queued[other] = true;
                }
            }
        }
        for (cell, is_known) in is_known.iter().enumerate() {
            if !is_known {
                self.paper[cell] = around[cell];
            }
        }
    }

    /// Cells on the edge of a solid shape are part ink, and a light found
    /// from them would move the edge: they take the paper's from beyond
    /// it, and the inside of the shape from them.
    fn clear_edges(&mut self) {
        let mut is_known: Vec<bool> = (0..self.solid.len())
            .map(|cell| !self.solid[cell] && !self.beside(cell).any(|other| self.solid[other]))
            .collect();
        let mut queue: VecDeque<usize> =
            (0..is_known.len()).filter(|cell| is_known[*cell]).collect();
        if queue.len() == is_known.len() {
            return;
        }
        while let Some(cell) = queue.pop_front() {
            for other in self.beside(cell) {
                if is_known[other] {
                    continue;
                }
                let known = self.beside(other).filter(|near| is_known[*near]);
                let (sum, count) = known.fold((0.0, 0.0), |(sum, count), near| {
                    (sum + self.paper[near], count + 1.0)
                });
                self.paper[other] = sum / f32::max(count, 1.0);
                is_known[other] = true;
                queue.push_back(other);
            }
        }
    }

    /// Whether a page's light would differ so, from one place to another.
    fn is_uneven(&self) -> bool {
        if (self.tint.0 - 1.0).abs().max((self.tint.1 - 1.0).abs()) > TINTED {
            return false;
        }
        let open = self.paper.iter().zip(&self.solid);
        let mut open: Vec<f32> = open
            .filter(|(_, is_solid)| !**is_solid)
            .map(|(paper, _)| *paper)
            .collect();
        let solid = self.paper.len() - open.len();
        if solid as f64 > MOST_SOLID * self.paper.len() as f64 {
            return false;
        }
        let least = quantile(&mut open, 0.05).unwrap_or(0.0);
        let most = quantile(&mut open, 0.95).unwrap_or(0.0);
        (TOO_DARK * most..=EVEN * most).contains(&least)
    }

    /// Each pixel to the paper there, whose value becomes `PAPER`.
    fn divided(&self, width: usize, light: &[u8]) -> Vec<u8> {
        // Between the middles of the cells the light changes evenly.
        let between = |place: usize, count: usize| {
            let at = (place as f32 + 0.5) / self.side as f32 - 0.5;
            let at = at.clamp(0.0, (count - 1) as f32);
            let first = at as usize;
            (first, (first + 1).min(count - 1), at - first as f32)
        };
        let across: Vec<_> = (0..width)
            .map(|column| between(column, self.columns))
            .collect();
        let mut line = vec![0.0; self.columns];
        let mut values = Vec::with_capacity(light.len());
        for (row, pixels) in light.chunks_exact(width).enumerate() {
            let (above, below, share) = between(row, self.rows);
            let above = &self.paper[above * self.columns..];
            let below = &self.paper[below * self.columns..];
            for ((paper, above), below) in line.iter_mut().zip(above).zip(below) {
                // As a factor, so that a pixel is not divided.
                *paper = PAPER / (above + (below - above) * share).max(8.0);
            }
            values.extend(
                pixels
                    .iter()
                    .zip(&across)
                    .map(|(pixel, (left, right, share))| {
                        let (left, right) = (line[*left], line[*right]);
                        (f32::from(*pixel) * (left + (right - left) * share) + 0.5) as u8
                    }),
            );
        }
        values
    }
}

/// The mean lightness of each cell, and its mean red and blue.
fn cells(
    raster: &Raster,
    light: &[u8],
    side: usize,
    columns: usize,
) -> (Vec<f32>, Vec<(f32, f32)>) {
    let mut means = Vec::new();
    let mut colored = Vec::new();
    let mut sums = vec![[0u32; 4]; columns];
    let width = raster.width;
    let bands = raster.pixels.chunks(side * width);
    for (pixels, light) in bands.zip(light.chunks(side * width)) {
        sums.fill([0; 4]);
        for (pixels, light) in pixels.chunks_exact(width).zip(light.chunks_exact(width)) {
            let blocks = pixels.chunks(side).zip(light.chunks(side));
            for (sum, (pixels, light)) in sums.iter_mut().zip(blocks) {
                for (pixel, light) in pixels.iter().zip(light) {
                    sum[0] += u32::from(*light);
                    sum[1] += u32::from(pixel[0]);
                    sum[2] += u32::from(pixel[2]);
                }
                sum[3] += pixels.len() as u32;
            }
        }
        for sum in &sums {
            let [light, red, blue, count] = sum.map(|part| part as f32);
            let count = count.max(1.0);
            means.push(light / count);
            colored.push((red / count, blue / count));
        }
    }
    (means, colored)
}

/// A cell's red and blue to its lightness: the same in any light. Of the
/// dark only noise is left to tell them by.
fn shares(mean: f32, (red, blue): (f32, f32)) -> (f32, f32) {
    let mean = mean.max(24.0);
    (red / mean, blue / mean)
}

/// The `shares` of the paper: the middle ones of the lighter half.
fn tint(means: &[f32], colored: &[(f32, f32)]) -> (f32, f32) {
    let middle = quantile(&mut means.to_vec(), 0.5).unwrap_or(0.0);
    let bright = means.iter().zip(colored);
    let bright = bright.filter(|(mean, _)| **mean >= middle);
    let (mut reds, mut blues): (Vec<f32>, Vec<f32>) = bright
        .map(|(mean, colored)| shares(*mean, *colored))
        .unzip();
    (
        quantile(&mut reds, 0.5).unwrap_or(1.0),
        quantile(&mut blues, 0.5).unwrap_or(1.0),
    )
}

/// Each cell the most (or whatever `pick` picks) of those within `reach`
/// of it, in a square.
fn spread(
    cells: &[f32],
    columns: usize,
    reach: usize,
    pick: impl Fn(f32, f32) -> f32 + Copy,
) -> Vec<f32> {
    let gather = |into: &mut [f32], from: &[f32]| {
        for (cell, near) in into.iter_mut().zip(from) {
            *cell = pick(*cell, *near);
        }
    };
    // Whole lines at a time, each moved by as much as it reaches.
    let mut across = cells.to_vec();
    for (into, from) in across
        .chunks_exact_mut(columns)
        .zip(cells.chunks_exact(columns))
    {
        for step in 1..=reach.min(columns - 1) {
            gather(into, &from[step..]);
            gather(&mut into[step..], from);
        }
    }
    let rows = cells.len() / columns;
    let mut spread = across.clone();
    for step in 1..=reach.min(rows.saturating_sub(1)) {
        gather(&mut spread, &across[step * columns..]);
        gather(&mut spread[step * columns..], &across);
    }
    spread
}

/// What paper and ink are once the light is divided out.
struct Levels {
    paper: f32,
    /// How far the paper's own values lie from it.
    spread: f32,
    ink: f32,
    middle: f32,
    counts: [u64; 256],
}

impl Levels {
    fn new(values: &[u8]) -> Levels {
        let mut counts = [0u64; 256];
        for value in values {
            counts[usize::from(*value)] += 1;
        }
        // The value below which a share of those in a range lie.
        let share_of = |from: usize, to: usize, share: f64| {
            let all: u64 = counts[from..to].iter().sum();
            let mut left = (all as f64 * share) as u64;
            let place = counts[from..to].iter().position(|count| {
                let is_here = left < *count;
                left = left.saturating_sub(*count);
                is_here
            });
            place.map(|place| (from + place) as f32)
        };
        let lit = (0.8 * PAPER) as usize;
        let paper = share_of(lit, 256, 0.5).unwrap_or(PAPER);
        // Upwards, since below the paper are the edges of the ink.
        let spread = share_of(lit, 256, 0.84).unwrap_or(PAPER) - paper;
        let spread = spread.max(0.004 * PAPER);
        let faintest = paper - (5.0 * spread).max(0.1 * PAPER);
        // Of thin lines most pixels are half paper: the darker ones tell.
        let ink = share_of(0, faintest.max(1.0) as usize, 0.2).unwrap_or(0.3 * PAPER);
        let middle = ((paper + ink) / 2.0).min(paper - 5.0 * spread).max(1.0);
        Levels {
            paper,
            spread,
            ink: ink.min(middle - 1.0),
            middle,
            counts,
        }
    }

    /// Whether the picture is one of a page: paper, ink, and little else.
    fn is_page(&self) -> bool {
        if self.spread > WIDEST_SPREAD * PAPER {
            return false;
        }
        let near = (3.0 * self.spread).max(0.06 * PAPER);
        let (mut paper, mut ink) = (0, 0);
        for (value, count) in self.counts.iter().enumerate() {
            let value = value as f32;
            if value < self.middle {
                ink += count;
            } else if (value - self.paper).abs() < near {
                paper += count;
            }
        }
        let all = self.counts.iter().sum::<u64>() as f64;
        ink as f64 <= MOST_INK * all && (paper + ink) as f64 >= LEAST_TOLD * all
    }

    /// What each value becomes: ink black, paper with its grain white.
    fn table(&self) -> [u8; 256] {
        let white = (self.paper - 2.0 * self.spread).max(self.middle + 1.0);
        let mut table = [0; 256];
        for (value, entry) in table.iter_mut().enumerate() {
            let value = value as f32;
            let toned = if value < self.middle {
                (value - self.ink) / (self.middle - self.ink) * 127.5
            } else {
                127.5 + (value - self.middle) / (white - self.middle) * 127.5
            };
            *entry = toned.round().clamp(0.0, 255.0) as u8;
        }
        table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `pixel` over a picture of 400 by 300, with whether it is a page
    /// under uneven light.
    fn is_lit(pixel: impl Fn(usize, usize, f32) -> f32) -> bool {
        let mut state = 5u32;
        let mut light = Vec::new();
        for row in 0..300 {
            for column in 0..400 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let grain = (state >> 16) as f32 / 65_536.0 - 0.5;
                light.push(pixel(column, row, grain) as u8);
            }
        }
        let raster = Raster {
            width: 400,
            height: 300,
            pixels: light
                .iter()
                .map(|gray| [*gray, *gray, *gray, 255])
                .collect(),
        };
        assert!(evened(&raster, &light, true).is_some());
        evened(&raster, &light, false).is_some()
    }

    fn page(column: usize, row: usize) -> f32 {
        if row % 40 < 4 && column % 90 > 20 {
            45.0
        } else {
            235.0
        }
    }

    /// Only a page under uneven light is taken for one: not a page under
    /// an even one, nor a drawing in shades, however it is asked.
    #[test]
    fn only_paper_is_taken_for_paper() {
        let shade = |column: usize| 1.0 - column as f32 / 800.0;
        assert!(is_lit(|column, row, grain| {
            (page(column, row) + 12.0 * grain) * shade(column)
        }));
        assert!(!is_lit(
            |column, row, grain| page(column, row) + 12.0 * grain
        ));
        assert!(!is_lit(|column, row, _| page(column, row) * shade(column)));
        // Shades from black to white, as a photo has.
        assert!(!is_lit(|column, row, grain| {
            let wave = (column as f32 / 9.0).sin() * (row as f32 / 11.0).cos();
            120.0 + 100.0 * wave + 12.0 * grain
        }));
    }

    #[test]
    fn odd_pictures_have_no_light() {
        for (width, height) in [(0, 0), (1, 1), (3, 900), (900, 1)] {
            let count = width * height;
            let raster = Raster {
                width,
                height,
                pixels: vec![[0, 0, 0, 255]; count],
            };
            assert!(evened(&raster, &vec![0; count], true).is_none());
            let raster = Raster {
                pixels: vec![[255; 4]; count],
                ..raster
            };
            let white = evened(&raster, &vec![255; count], true);
            assert!(white.is_none_or(|white| white.iter().all(|value| *value == 255)));
        }
    }
}
