//! Pixel art as it is: every pixel a square of its own colour, squares of
//! one colour that share a side joined into one outline. Nothing is
//! looked for, nothing smoothed, and drawn again it is the picture.
//!
//! Art that was enlarged is told by its grid, which every change of colour
//! lies on, and drawn by the pixels it was made of. Saved as a JPEG it has
//! a grid still, but no two pixels alike: then most of what changes lies
//! on the grid, and a square is what the middle of it holds.

use crate::draw::geom::{Path, Point, Segment};
use crate::map::HashMap;

use super::Layer;
use super::raster::{Pixel, Raster};

/// The most corners drawn, in all: some ten megabytes of paths, past which
/// nothing opens the drawing. A photo of half a megapixel has them.
const MOST_CORNERS: usize = 1_000_000;

/// The colours past which pixels are not a palette's, but what blurring,
/// compression or a camera made.
const MOST_ART_COLORS: usize = 256;
/// The same of a picture in grays, which has no more than 256.
const MOST_ART_GRAYS: usize = 64;

/// The colours up to which a picture is never taken for a compressed one,
/// and how many times as many as were drawn compression makes of them.
const FEW_COLORS: usize = 64;
const WORN: usize = 4;

/// The least step in lightness taken for the side of a square in a picture
/// that was compressed, and the share of all such steps, by their height,
/// that is on its grid.
const STEP: u8 = 24;
const ON_GRID: f64 = 0.75;

/// The smallest squares looked for there: the pixels of smaller ones are
/// all beside an edge.
const LEAST_BLURRED: usize = 3;

/// How far a pixel in the middle of a square may be from the square's
/// colour, and the share of them that may be farther.
const OFF: u8 = 40;
const MOST_OFF: f64 = 0.002;

/// Compressed squares nearer than this in every part have one colour.
const ALIKE: u8 = 12;

/// No colour: transparent, or outside the picture.
const NONE: u32 = u32::MAX;

/// A picture's pixels with their own colours, not multiplied by alpha.
pub struct Source<'a> {
    pub raster: &'a Raster,
    /// How many pixels of the raster are a frame around the picture.
    pub inset: usize,
    /// The colours of the see-through pixels, in the order they come.
    pub faint: &'a [[u8; 3]],
}

/// The pixels a piece of art is made of.
pub struct Squares {
    pub columns: usize,
    pub rows: usize,
    /// How many of the picture's pixels a square is wide.
    pub size: usize,
    /// Whether the squares were guessed from what compression left.
    pub is_guessed: bool,
    cells: Vec<u32>,
    /// Each colour, and how many squares have it.
    colors: Vec<([u8; 4], usize)>,
}

fn divisor(first: usize, second: usize) -> usize {
    let (mut first, mut second) = (first, second);
    while second > 0 {
        (first, second) = (second, first % second);
    }
    first
}

impl Source<'_> {
    fn width(&self) -> usize {
        self.raster.width.saturating_sub(2 * self.inset)
    }

    fn height(&self) -> usize {
        self.raster.height.saturating_sub(2 * self.inset)
    }

    fn row(&self, row: usize) -> &[Pixel] {
        let start = (row + self.inset) * self.raster.width + self.inset;
        let end = start + self.width();
        self.raster.pixels.get(start..end).unwrap_or(&[])
    }

    /// Hands out the rows, colours not multiplied, until `each` has seen
    /// enough and says so with `false`.
    fn rows(&self, mut each: impl FnMut(usize, &[Pixel]) -> bool) {
        let mut faint = self.faint.iter();
        let mut line = Vec::with_capacity(self.width());
        for row in 0..self.height() {
            let held = self.row(row);
            let goes_on = if self.faint.is_empty() {
                each(row, held)
            } else {
                line.clear();
                line.extend(held.iter().map(|pixel| {
                    if matches!(pixel[3], 0 | 255) {
                        return *pixel;
                    }
                    let [red, green, blue] =
                        *faint.next().unwrap_or(&[pixel[0], pixel[1], pixel[2]]);
                    [red, green, blue, pixel[3]]
                }));
                each(row, &line)
            };
            if !goes_on {
                return;
            }
        }
    }

    /// The width of the widest squares that every change of colour lies
    /// between; 1 when there is none, or nothing changes.
    fn grid(&self) -> usize {
        let mut size = divisor(self.width(), self.height());
        let mut has_change = false;
        let mut above: Vec<Pixel> = Vec::new();
        self.rows(|row, line| {
            if row > 0 && above == line {
                return true;
            }
            if row > 0 {
                has_change = true;
                size = divisor(size, row);
            }
            for (column, pair) in (1..).zip(line.windows(2)) {
                if pair[0] != pair[1] {
                    has_change = true;
                    if column % size != 0 {
                        size = divisor(size, column);
                    }
                }
            }
            above.clear();
            above.extend_from_slice(line);
            size > 1
        });
        if has_change { size.max(1) } else { 1 }
    }

    /// The grid of art that was enlarged and then compressed, if it is.
    fn blurred_grid(&self) -> Option<usize> {
        let (width, height) = (self.width(), self.height());
        let light = |pixel: &Pixel| crate::image::luma_of(pixel[0], pixel[1], pixel[2]);
        let step = |one: &Pixel, other: &Pixel| {
            let lighter = light(one).abs_diff(light(other));
            let step = lighter.max(one[3].abs_diff(other[3]));
            if step < STEP { 0 } else { u64::from(step) }
        };
        let mut across = vec![0u64; width];
        let mut down = vec![0u64; height];
        for (row, down) in down.iter_mut().enumerate() {
            let line = self.row(row);
            for (count, pair) in across.iter_mut().skip(1).zip(line.windows(2)) {
                *count += step(&pair[0], &pair[1]);
            }
            if row > 0 {
                let above = self.row(row - 1);
                let changed = above.iter().zip(line);
                *down = changed.map(|(one, other)| step(one, other)).sum();
            }
        }
        let sum = |counts: &[u64], size: usize| -> f64 {
            let on_grid = counts.iter().step_by(size);
            on_grid.map(|count| *count as f64).sum()
        };
        let all = sum(&across, 1) + sum(&down, 1);
        if all == 0.0 {
            return None;
        }
        let common = divisor(width, height);
        let sizes = (LEAST_BLURRED..=common)
            .rev()
            .filter(|size| common % size == 0);
        let mut sizes =
            sizes.filter(|size| sum(&across, *size) + sum(&down, *size) >= ON_GRID * all);
        sizes.find(|size| self.is_even(*size))
    }

    /// The pixels in the middle of a square, where an edge's compression
    /// reaches least.
    fn middle(&self, column: usize, row: usize, size: usize) -> impl Iterator<Item = &Pixel> {
        let edge = size / 4;
        let rows = row * size + edge..(row + 1) * size - edge;
        rows.flat_map(move |row| &self.row(row)[column * size + edge..(column + 1) * size - edge])
    }

    /// The middle one of the values in the middle of a square, by part.
    fn typical(&self, column: usize, row: usize, size: usize) -> Pixel {
        let mut counts = [[0u32; 256]; 4];
        let mut count = 0;
        for pixel in self.middle(column, row, size) {
            count += 1;
            for (counts, part) in counts.iter_mut().zip(pixel) {
                counts[usize::from(*part)] += 1;
            }
        }
        counts.map(|counts| {
            let mut left = count / 2;
            let middle = counts.iter().position(|count| {
                let is_here = left < *count;
                left = left.saturating_sub(*count);
                is_here
            });
            middle.unwrap_or(0) as u8
        })
    }

    /// Whether squares of this size have one colour each.
    fn is_even(&self, size: usize) -> bool {
        let (columns, rows) = (self.width() / size, self.height() / size);
        let most = (MOST_OFF * (self.width() * self.height()) as f64) as usize;
        let mut off = 0;
        for row in 0..rows {
            for column in 0..columns {
                let color = self.typical(column, row, size);
                let middle = self.middle(column, row, size);
                off += middle.filter(|pixel| apart(pixel, &color) > OFF).count();
            }
            if off > most {
                return false;
            }
        }
        true
    }
}

/// The most two pixels differ by in any part.
fn apart(one: &Pixel, other: &Pixel) -> u8 {
    let parts = one.iter().zip(other);
    parts
        .map(|(one, other)| one.abs_diff(*other))
        .max()
        .unwrap_or(0)
}

impl Squares {
    /// None when there are more colours than are drawn.
    pub fn new(source: &Source) -> Option<Squares> {
        let size = source.grid();
        let exact = Squares::exact(source, size);
        let colors = exact
            .as_ref()
            .map_or(usize::MAX, |exact| exact.colors.len());
        if size > 1 || colors <= FEW_COLORS {
            return exact;
        }
        let guessed = source
            .blurred_grid()
            .and_then(|size| Squares::guessed(source, size));
        // A palette may have as many colours, but not so many so alike.
        let is_worn =
            |guessed: &Squares| colors > MOST_ART_COLORS || guessed.colors.len() * WORN <= colors;
        guessed.filter(is_worn).or(exact)
    }

    /// Whether there are more colours than anyone drew it in.
    fn is_worn(&self) -> bool {
        let is_gray = |([red, green, blue, _], _): &([u8; 4], usize)| red == green && green == blue;
        self.colors.len() > MOST_ART_COLORS
            || (self.colors.len() > MOST_ART_GRAYS && self.colors.iter().all(is_gray))
    }

    fn exact(source: &Source, size: usize) -> Option<Squares> {
        let (columns, rows) = (source.width() / size, source.height() / size);
        let mut cells = Vec::with_capacity(columns * rows);
        let mut colors: Vec<([u8; 4], usize)> = Vec::new();
        let mut known: HashMap<Pixel, u32> = HashMap::new();
        let mut last = ([0u8; 4], NONE);
        source.rows(|row, line| {
            if row % size != 0 {
                return true;
            }
            for pixel in line.iter().step_by(size) {
                if *pixel != last.0 {
                    let index = if pixel[3] == 0 {
                        NONE
                    } else {
                        *known.entry(*pixel).or_insert_with(|| {
                            colors.push((*pixel, 0));
                            colors.len() as u32 - 1
                        })
                    };
                    last = (*pixel, index);
                }
                if let Some((_, count)) = colors.get_mut(last.1 as usize) {
                    *count += 1;
                }
                cells.push(last.1);
            }
            // Each is one square at least.
            colors.len() <= MOST_CORNERS / 4
        });
        (cells.len() == columns * rows && colors.len() <= MOST_CORNERS / 4).then_some(Squares {
            columns,
            rows,
            size,
            is_guessed: false,
            cells,
            colors,
        })
    }

    /// The squares of art that was compressed, each colour one again;
    /// none when they have more colours than art has.
    fn guessed(source: &Source, size: usize) -> Option<Squares> {
        let (columns, rows) = (source.width() / size, source.height() / size);
        let mut pixels = Vec::with_capacity(columns * rows);
        for row in 0..rows {
            for column in 0..columns {
                pixels.push(source.typical(column, row, size));
            }
        }
        let small = Raster {
            width: columns,
            height: rows,
            pixels,
        };
        let shaded = Squares::exact(
            &Source {
                raster: &small,
                inset: 0,
                faint: &[],
            },
            1,
        )?;
        // The commonest first: the others are what became of them.
        let mut order: Vec<usize> = (0..shaded.colors.len()).collect();
        order.sort_by_key(|index| std::cmp::Reverse(shaded.colors[*index].1));
        let mut kept: Vec<(Pixel, [usize; 4], usize)> = Vec::new();
        let mut becomes = vec![NONE; shaded.colors.len()];
        for index in order {
            let (color, count) = shaded.colors[index];
            let near = kept.iter().enumerate();
            let near = near.map(|(place, (first, _, _))| (apart(first, &color), place));
            let near = near.min().filter(|(off, _)| *off <= ALIKE);
            let place = near.map_or(kept.len(), |(_, place)| place);
            if place == kept.len() {
                if place == MOST_ART_COLORS {
                    return None;
                }
                kept.push((color, [0; 4], 0));
            }
            let (_, sums, total) = &mut kept[place];
            for (sum, part) in sums.iter_mut().zip(color) {
                *sum += usize::from(part) * count;
            }
            *total += count;
            becomes[index] = place as u32;
        }
        let colors: Vec<([u8; 4], usize)> = kept
            .iter()
            .map(|(_, sums, total)| (plain(sums.map(|sum| (sum + total / 2) / total)), *total))
            .collect();
        let becomes = |cell: &u32| {
            let place = becomes.get(*cell as usize).copied().unwrap_or(NONE);
            let is_clear = colors
                .get(place as usize)
                .is_none_or(|(color, _)| color[3] == 0);
            if is_clear { NONE } else { place }
        };
        Some(Squares {
            size,
            is_guessed: true,
            cells: shaded.cells.iter().map(becomes).collect(),
            colors,
            ..shaded
        })
    }

    /// Whether the picture has the detail of a photo.
    pub fn is_photo(&self) -> bool {
        !self.is_guessed && self.size == 1 && self.is_worn()
    }

    fn at(&self, column: usize, row: usize) -> u32 {
        if column >= self.columns {
            return NONE;
        }
        let cell = self.cells.get(row * self.columns + column);
        cell.copied().unwrap_or(NONE)
    }

    /// The paths, in squares: a layer for each colour, the commonest
    /// first. When nothing is transparent that one is the whole picture's
    /// rectangle, and the others lie on it. None when they are too many.
    pub fn layers(&self) -> Option<Vec<Layer>> {
        let mut order: Vec<usize> = (0..self.colors.len())
            .filter(|index| self.colors[*index].0[3] > 0)
            .collect();
        order.sort_by_key(|index| std::cmp::Reverse(self.colors[*index].1));
        let is_solid = |cell: &u32| {
            let color = self.colors.get(*cell as usize);
            color.is_some_and(|(color, _)| color[3] == 255)
        };
        let ground = order
            .first()
            .filter(|_| self.cells.iter().all(is_solid))
            .copied();
        let mut paths: Vec<Path> = self.colors.iter().map(|_| Path::default()).collect();
        if let Some(ground) = ground {
            let (right, bottom) = (self.columns, self.rows);
            let corners = [(0, 0), (right, 0), (right, bottom), (0, bottom)];
            close(&mut paths[ground], corners.into_iter());
        }
        let ground = ground.map_or(NONE, |ground| ground as u32);
        let mut corners = Vec::new();
        let mut drawn = 0;
        // The upper sides already part of an outline: each outline has one,
        // around a hole too.
        let mut seen = vec![false; self.cells.len()];
        for row in 0..self.rows {
            for column in 0..self.columns {
                let color = self.at(column, row);
                let is_upper_side = row == 0 || self.at(column, row - 1) != color;
                let is_new = is_upper_side && !seen[row * self.columns + column];
                if !is_new || color == NONE || color == ground {
                    continue;
                }
                self.outline(column, row, color, &mut seen, &mut corners);
                drawn += corners.len();
                if drawn > MOST_CORNERS {
                    return None;
                }
                close(&mut paths[color as usize], corners.iter().copied());
            }
        }
        let layer = |index: usize| Layer {
            color: self.colors[index].0,
            path: std::mem::take(&mut paths[index]),
        };
        Some(order.into_iter().map(layer).collect())
    }

    /// The corners of the outline whose first is the upper left one of the
    /// square at `column` and `row`, its colour always on the right hand.
    /// Squares that touch at a corner only are not one shape.
    fn outline(
        &self,
        column: usize,
        row: usize,
        color: u32,
        seen: &mut [bool],
        corners: &mut Vec<(usize, usize)>,
    ) {
        corners.clear();
        let is = |column: Option<usize>, row: Option<usize>| match (column, row) {
            (Some(column), Some(row)) => self.at(column, row) == color,
            _ => false,
        };
        let start = (column, row);
        corners.push(start);
        let (mut column, mut row) = start;
        let mut heading = Heading::Right;
        loop {
            if heading == Heading::Right {
                seen[row * self.columns + column] = true;
            }
            match heading {
                Heading::Right => column += 1,
                Heading::Down => row += 1,
                Heading::Left => column -= 1,
                Heading::Up => row -= 1,
            }
            // The two squares ahead of the corner reached.
            let (left, above) = (column.checked_sub(1), row.checked_sub(1));
            let (right, below) = (Some(column), Some(row));
            let (on_right, on_left) = match heading {
                Heading::Right => (is(right, below), is(right, above)),
                Heading::Down => (is(left, below), is(right, below)),
                Heading::Left => (is(left, above), is(left, below)),
                Heading::Up => (is(right, above), is(left, above)),
            };
            let next = match (on_right, on_left) {
                (false, _) => heading.right(),
                (true, false) => heading,
                (true, true) => heading.left(),
            };
            if next == heading {
                continue;
            }
            if (column, row) == start && next == Heading::Right {
                return;
            }
            corners.push((column, row));
            heading = next;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Heading {
    Right,
    Down,
    Left,
    Up,
}

impl Heading {
    fn right(self) -> Heading {
        match self {
            Heading::Right => Heading::Down,
            Heading::Down => Heading::Left,
            Heading::Left => Heading::Up,
            Heading::Up => Heading::Right,
        }
    }

    fn left(self) -> Heading {
        self.right().right().right()
    }
}

/// Adds a closed outline to a path.
fn close(path: &mut Path, corners: impl Iterator<Item = (usize, usize)>) {
    let points = corners.map(|(column, row)| Point::new(column as f64, row as f64));
    for (index, point) in points.enumerate() {
        path.segments.push(if index == 0 {
            Segment::Move(point)
        } else {
            Segment::Line(point)
        });
    }
    path.segments.push(Segment::Close);
}

/// A colour without what compression did to its ends, and not multiplied
/// by its alpha.
fn plain(parts: [usize; 4]) -> [u8; 4] {
    let alpha = match parts[3] {
        0..8 => return [0; 4],
        248.. => 255,
        alpha => alpha,
    };
    let part = |part: usize| match (part * 255 / alpha).min(255) {
        0..4 => 0,
        252.. => 255,
        part => part as u8,
    };
    [part(parts[0]), part(parts[1]), part(parts[2]), alpha as u8]
}
