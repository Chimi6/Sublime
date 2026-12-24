//! The areas of one colour a picture falls into, and their outlines along
//! the edges between pixels.
//!
//! Pixels that touch by a side are one area. Where four meet with one
//! colour on a diagonal, that colour is taken to run through; when both
//! diagonals are of one colour each, the pixels' own colours say which.

use super::color::Mixed;
use super::labels::Labels;
use super::raster::Raster;

/// No area: outside the picture.
pub const OUTSIDE: u32 = u32::MAX;

/// An area of one colour.
#[derive(Debug, Clone, Copy, Default)]
pub struct Region {
    pub label: u8,
    pub area: u32,
}

/// The areas, and which one each pixel is in.
#[derive(Clone)]
pub struct Regions {
    pub width: usize,
    pub height: usize,
    pub regions: Vec<Region>,
    pub of: Vec<u32>,
}

/// Which diagonal runs through a corner where four pixels meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Through {
    /// Upper left to lower right.
    Falling,
    /// Lower left to upper right.
    Rising,
    Neither,
}

struct Run {
    start: u32,
    end: u32,
    region: u32,
}

/// What each area is part of: itself, or another by its number.
struct Joined(Vec<u32>);

impl Joined {
    fn root(&mut self, mut index: u32) -> u32 {
        while self.0[index as usize] != index {
            let parent = self.0[index as usize];
            self.0[index as usize] = self.0[parent as usize];
            index = parent;
        }
        index
    }

    fn join(&mut self, first: u32, second: u32) {
        let (first, second) = (self.root(first), self.root(second));
        let (low, high) = (first.min(second), first.max(second));
        self.0[high as usize] = low;
    }
}

/// How the pixels around the corner at (`column`, `row`), which has four,
/// join across it.
pub fn through(raster: &Raster, labels: &Labels, column: usize, row: usize) -> Through {
    let width = labels.width;
    let upper = (row - 1) * width + column - 1;
    let lower = upper + width;
    let falling = (labels.labels[upper], labels.labels[lower + 1]);
    let rising = (labels.labels[lower], labels.labels[upper + 1]);
    if falling.0 == rising.0 && falling.0 == falling.1 {
        return Through::Neither;
    }
    match (falling.0 == falling.1, rising.0 == rising.1) {
        (false, false) => Through::Neither,
        (true, false) => Through::Falling,
        (false, true) => Through::Rising,
        (true, true) => {
            let first = labels.palette[usize::from(falling.0)];
            let second = labels.palette[usize::from(rising.0)];
            // A thin line runs through what lies around it.
            let (mut own, mut other) = (0, 0);
            for row in row.saturating_sub(3)..(row + 3).min(labels.height) {
                let line = &labels.labels[row * width..(row + 1) * width];
                for label in &line[column.saturating_sub(3)..(column + 3).min(width)] {
                    own += u32::from(*label == falling.0);
                    other += u32::from(*label == rising.0);
                }
            }
            if 5 * own < 2 * (own + other) {
                return Through::Falling;
            }
            if 5 * other < 2 * (own + other) {
                return Through::Rising;
            }
            let share: f32 = [upper, upper + 1, lower, lower + 1]
                .into_iter()
                .map(|index| Mixed::from(raster.pixels[index]).between(first, second).0)
                .sum();
            let is_rarer =
                labels.counts[usize::from(falling.0)] < labels.counts[usize::from(rising.0)];
            if share < 1.9 || (share < 2.1 && is_rarer) {
                Through::Falling
            } else {
                Through::Rising
            }
        }
    }
}

impl Regions {
    pub fn new(raster: &Raster, labels: &Labels) -> Regions {
        let (width, height) = (labels.width, labels.height);
        let mut runs: Vec<Run> = Vec::new();
        let mut joined = Joined(Vec::new());
        let mut before = 0..0;
        for row in 0..height {
            let line = &labels.labels[row * width..(row + 1) * width];
            let first = runs.len();
            let mut start = 0;
            for piece in line.chunk_by(|left, right| left == right) {
                let region = joined.0.len() as u32;
                joined.0.push(region);
                runs.push(Run {
                    start: start as u32,
                    end: (start + piece.len()) as u32,
                    region,
                });
                start += piece.len();
            }
            let mut above = before.start;
            let mut below = first;
            while above < before.end && below < runs.len() {
                // The two always share a side here.
                let (upper, lower) = (&runs[above], &runs[below]);
                let label = |run: &Run, row: usize| labels.labels[row * width + run.start as usize];
                if label(upper, row - 1) == label(lower, row) {
                    joined.join(upper.region, lower.region);
                }
                let (upper_end, lower_end) = (upper.end, lower.end);
                if upper_end < lower_end {
                    above += 1;
                } else if lower_end < upper_end {
                    below += 1;
                } else {
                    // Both end here: each next run meets the other's last
                    // at the corner.
                    let next_above = above + 1 < before.end;
                    let next_below = below + 1 < runs.len();
                    if next_above && next_below {
                        let corner = upper_end as usize;
                        match through(raster, labels, corner, row) {
                            Through::Falling => {
                                joined.join(runs[above].region, runs[below + 1].region);
                            }
                            Through::Rising => {
                                joined.join(runs[below].region, runs[above + 1].region);
                            }
                            Through::Neither => {}
                        }
                    }
                    above += 1;
                    below += 1;
                }
            }
            before = first..runs.len();
        }
        let mut numbers = vec![OUTSIDE; joined.0.len()];
        let mut regions: Vec<Region> = Vec::new();
        let mut of = Vec::with_capacity(width * height);
        for run in &runs {
            let root = joined.root(run.region) as usize;
            if numbers[root] == OUTSIDE {
                numbers[root] = regions.len() as u32;
                regions.push(Region {
                    label: labels.labels[of.len()],
                    area: 0,
                });
            }
            let number = numbers[root];
            let length = run.end - run.start;
            regions[number as usize].area += length;
            of.resize(of.len() + length as usize, number);
        }
        Regions {
            width,
            height,
            regions,
            of,
        }
    }

    /// Whether each area fits in `side` pixels each way.
    pub fn within(&self, side: u32) -> Vec<bool> {
        let none = (usize::MAX, 0, usize::MAX, 0);
        let mut bounds = vec![none; self.regions.len()];
        for (index, region) in self.of.iter().enumerate() {
            let (column, row) = (index % self.width, index / self.width);
            let (left, right, top, bottom) = &mut bounds[*region as usize];
            *left = column.min(*left);
            *right = column.max(*right);
            *top = row.min(*top);
            *bottom = row.max(*bottom);
        }
        let side = side as usize;
        bounds
            .iter()
            .map(|(left, right, top, bottom)| right - left < side && bottom - top < side)
            .collect()
    }

    /// Gives every area of fewer than `least` pixels to the neighbour it
    /// shares most of its edge with, of those near its colour first.
    /// Whether any was.
    pub fn despeckle(&self, labels: &mut Labels, least: u32) -> bool {
        let small = |region: u32| self.regions[region as usize].area < least;
        if least <= 1 || !(0..self.regions.len() as u32).any(small) {
            return false;
        }
        // Every side a small area shares with another,
        // the small one's number above the other's in a word, which sorts
        // as the two would.
        let mut sides: Vec<u64> = Vec::new();
        for row in 0..self.height {
            for column in 0..self.width {
                let index = row * self.width + column;
                let own = self.of[index];
                let mut meet = |other: u32| {
                    if own == other {
                        return;
                    }
                    if small(own) {
                        sides.push(u64::from(own) << 32 | u64::from(other));
                    }
                    if small(other) {
                        sides.push(u64::from(other) << 32 | u64::from(own));
                    }
                };
                if column + 1 < self.width {
                    meet(self.of[index + 1]);
                }
                if row + 1 < self.height {
                    meet(self.of[index + self.width]);
                }
            }
        }
        sides.sort_unstable();
        let mut joins: Vec<(u32, u32, u32)> = Vec::new();
        for piece in sides.chunk_by(|left, right| left >> 32 == right >> 32) {
            let own = (piece[0] >> 32) as u32;
            let seen = labels.seen[usize::from(self.regions[own as usize].label)];
            let mut best: Option<(f32, u32)> = None;
            for shared in piece.chunk_by(|left, right| left == right) {
                let other = shared[0] as u32;
                let color = labels.seen[usize::from(self.regions[other as usize].label)];
                let mut score = shared.len() as f32 / (0.1 + seen.distance(color));
                if small(other) {
                    score *= 0.25;
                }
                if best.is_none_or(|(most, _)| score > most) {
                    best = Some((score, other));
                }
            }
            if let Some((_, other)) = best {
                joins.push((self.regions[own as usize].area, own, other));
            }
        }
        // The smallest first, each into what its neighbour has become.
        crate::order::sort(&mut joins);
        let mut became = Joined((0..self.regions.len() as u32).collect());
        let mut area: Vec<u32> = self.regions.iter().map(|region| region.area).collect();
        for (_, own, other) in joins {
            if area[own as usize] >= least {
                continue;
            }
            let end = became.root(other);
            if end != own {
                became.0[own as usize] = end;
                area[end as usize] += area[own as usize];
            }
        }
        let new_label: Vec<u8> = (0..self.regions.len() as u32)
            .map(|region| self.regions[became.root(region) as usize].label)
            .collect();
        for (label, region) in labels.labels.iter_mut().zip(&self.of) {
            let new = new_label[*region as usize];
            if new != *label {
                labels.counts[usize::from(*label)] -= 1;
                labels.counts[usize::from(new)] += 1;
                *label = new;
            }
        }
        true
    }
}

/// One side of a pixel, on the outline of the area to its right.
#[derive(Debug, Clone, Copy)]
pub struct Side {
    /// The corner it starts from.
    pub column: u32,
    pub row: u32,
    pub heading: Heading,
    /// The area to its left.
    pub other: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heading {
    East,
    South,
    West,
    North,
}

impl Heading {
    pub fn right(self) -> Heading {
        match self {
            Heading::East => Heading::South,
            Heading::South => Heading::West,
            Heading::West => Heading::North,
            Heading::North => Heading::East,
        }
    }

    pub fn left(self) -> Heading {
        self.right().right().right()
    }

    /// One step this way.
    pub fn step(self) -> (i32, i32) {
        match self {
            Heading::East => (1, 0),
            Heading::South => (0, 1),
            Heading::West => (-1, 0),
            Heading::North => (0, -1),
        }
    }

    /// The pixel to the right of a side that starts at a corner, from
    /// that corner.
    pub fn inner(self) -> (i32, i32) {
        match self {
            Heading::East => (0, 0),
            Heading::South => (-1, 0),
            Heading::West => (-1, -1),
            Heading::North => (0, -1),
        }
    }
}

impl Side {
    pub fn end(&self) -> (u32, u32) {
        let (across, down) = self.heading.step();
        (
            self.column.wrapping_add_signed(across),
            self.row.wrapping_add_signed(down),
        )
    }

    pub fn is_horizontal(&self) -> bool {
        matches!(self.heading, Heading::East | Heading::West)
    }
}

/// A closed outline: around an area, or around a hole in it.
#[derive(Debug, Clone)]
pub struct Outline {
    pub region: u32,
    pub is_hole: bool,
    pub sides: std::ops::Range<usize>,
}

/// Every area's outlines, the area to the right of each side.
pub struct Outlines {
    pub sides: Vec<Side>,
    pub outlines: Vec<Outline>,
}

impl Outlines {
    pub fn new(raster: &Raster, labels: &Labels, regions: &Regions) -> Outlines {
        let (width, height) = (regions.width, regions.height);
        let mut sides: Vec<Side> = Vec::new();
        let mut outlines = Vec::new();
        // The upper sides already on an outline.
        let mut walked = vec![false; width * height];
        for row in 0..height {
            for column in 0..width {
                let index = row * width + column;
                let region = regions.of[index];
                let is_side = row == 0 || regions.of[index - width] != region;
                if !is_side || walked[index] {
                    continue;
                }
                let first = sides.len();
                let mut doubled_area = 0i64;
                let (mut at_column, mut at_row) = (column as u32, row as u32);
                let mut heading = Heading::East;
                loop {
                    let (across, down) = heading.left().step();
                    let (inner_column, inner_row) = heading.inner();
                    let inner = (at_column as i32 + inner_column, at_row as i32 + inner_row);
                    let other = regions.at(inner.0 + across, inner.1 + down);
                    let side = Side {
                        column: at_column,
                        row: at_row,
                        heading,
                        other,
                    };
                    if heading == Heading::East {
                        walked[inner.1 as usize * width + inner.0 as usize] = true;
                    }
                    let end = side.end();
                    doubled_area += i64::from(at_column) * i64::from(end.1)
                        - i64::from(end.0) * i64::from(at_row);
                    sides.push(side);
                    (at_column, at_row) = end;
                    let (across, down) = heading.step();
                    let ahead_right = regions.at(inner.0 + across, inner.1 + down);
                    let (left, left_down) = heading.left().step();
                    let ahead_left =
                        regions.at(inner.0 + across + left, inner.1 + down + left_down);
                    heading = if ahead_right == region {
                        if ahead_left == region {
                            heading.left()
                        } else {
                            heading
                        }
                    } else if ahead_left == region
                        && through(raster, labels, at_column as usize, at_row as usize)
                            == diagonal(heading)
                    {
                        heading.left()
                    } else {
                        heading.right()
                    };
                    let is_closed = heading == Heading::East
                        && at_column as usize == column
                        && at_row as usize == row;
                    if is_closed {
                        break;
                    }
                }
                outlines.push(Outline {
                    region,
                    is_hole: doubled_area < 0,
                    sides: first..sides.len(),
                });
            }
        }
        Outlines { sides, outlines }
    }
}

/// The diagonal a side's own pixel and the one ahead on its left are on.
fn diagonal(heading: Heading) -> Through {
    match heading {
        Heading::East | Heading::West => Through::Rising,
        Heading::South | Heading::North => Through::Falling,
    }
}

impl Regions {
    /// The area of the pixel at a place that may be outside.
    pub fn at(&self, column: i32, row: i32) -> u32 {
        let is_inside = column >= 0
            && row >= 0
            && (column as usize) < self.width
            && (row as usize) < self.height;
        if is_inside {
            self.of[row as usize * self.width + column as usize]
        } else {
            OUTSIDE
        }
    }
}
