//! Coverage of polygons on the pixel grid, anti-aliased by area.
//!
//! Each edge adds, to every cell it crosses, the signed area it covers
//! there and, to the cell after, the rest of its height (the accumulation
//! rasterizer of font-rs and stb_truetype). Summed along a row, the cells
//! give the winding number weighted by how much of each pixel lies inside,
//! and the fill rule turns that into coverage: nonzero clamps it to 1,
//! even-odd folds it. Exact for a single edge per pixel; where edges meet
//! inside one pixel the areas add, as in every area rasterizer.

use super::geom::{Point, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

/// A line of a polygon in device pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub from: [f32; 2],
    pub to: [f32; 2],
}

/// Polygon edges, with their vertical extent, sorted by their tops so a
/// band of rows finds its edges without scanning the rest.
#[derive(Debug, Clone, Default)]
pub struct Edges {
    lines: Vec<Line>,
    /// Each line's top, ascending: a band stops at the first line whose
    /// top is below it.
    tops: Vec<f32>,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Edges {
    /// Edges from closed polygons (each polygon's last point joins its first).
    pub fn from_polygons(polygons: &[Vec<Point>]) -> Edges {
        let mut edges = Edges::default();
        edges.clear();
        for polygon in polygons {
            edges.add_polygon(polygon.iter().copied());
        }
        edges.finish();
        edges
    }

    /// Empties the edges for reuse, keeping their memory.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.tops.clear();
        self.left = f32::INFINITY;
        self.top = f32::INFINITY;
        self.right = f32::NEG_INFINITY;
        self.bottom = f32::NEG_INFINITY;
    }

    /// Adds a closed polygon: its points in order, the last joining the
    /// first. Points that are not finite are skipped.
    pub fn add_polygon(&mut self, points: impl Iterator<Item = Point>) {
        let mut first: Option<[f32; 2]> = None;
        let mut previous: Option<[f32; 2]> = None;
        for point in points {
            let at = [point.x as f32, point.y as f32];
            if !(at[0].is_finite() && at[1].is_finite()) {
                continue;
            }
            self.left = self.left.min(at[0]);
            self.right = self.right.max(at[0]);
            self.top = self.top.min(at[1]);
            self.bottom = self.bottom.max(at[1]);
            if let Some(from) = previous
                && from[1] != at[1]
            {
                self.lines.push(Line { from, to: at });
            }
            first.get_or_insert(at);
            previous = Some(at);
        }
        if let (Some(from), Some(to)) = (previous, first)
            && from[1] != to[1]
        {
            self.lines.push(Line { from, to });
        }
    }

    /// Sorts the lines by their tops, ready to draw.
    pub fn finish(&mut self) {
        self.lines.sort_unstable_by(|first, second| {
            let a = first.from[1].min(first.to[1]);
            let b = second.from[1].min(second.to[1]);
            a.total_cmp(&b)
        });
        self.tops.clear();
        self.tops
            .extend(self.lines.iter().map(|line| line.from[1].min(line.to[1])));
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// The bounds of the points added, empty when none were.
    pub fn bounds(&self) -> Rect {
        if self.left > self.right {
            return Rect::EMPTY;
        }
        Rect {
            left: f64::from(self.left),
            top: f64::from(self.top),
            right: f64::from(self.right),
            bottom: f64::from(self.bottom),
        }
    }
}

/// A rectangle of whole pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Region {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
}

impl Region {
    pub fn right(&self) -> i32 {
        self.left + self.width as i32
    }

    pub fn bottom(&self) -> i32 {
        self.top + self.height as i32
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// The pixels both regions hold.
    pub fn intersect(&self, other: &Region) -> Region {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= left || bottom <= top {
            return Region::default();
        }
        Region {
            left,
            top,
            width: (right - left) as usize,
            height: (bottom - top) as usize,
        }
    }

    /// The whole pixels a box in device space touches.
    pub fn around(left: f64, top: f64, right: f64, bottom: f64) -> Region {
        if !(right > left && bottom > top) || !left.is_finite() || !top.is_finite() {
            return Region::default();
        }
        let x0 = left.floor().max(-1e6) as i32;
        let y0 = top.floor().max(-1e6) as i32;
        let x1 = right.ceil().min(1e6) as i32;
        let y1 = bottom.ceil().min(1e6) as i32;
        if x1 <= x0 || y1 <= y0 {
            return Region::default();
        }
        Region {
            left: x0,
            top: y0,
            width: (x1 - x0) as usize,
            height: (y1 - y0) as usize,
        }
    }
}

/// Reusable buffers for one rasterization at a time.
#[derive(Default)]
pub struct Rasterizer {
    /// Zero between fills.
    accumulation: Vec<f32>,
    /// The first cell and the one past the last that a line touched, by
    /// row, in the last fill.
    touched: Vec<(usize, usize)>,
}

impl Rasterizer {
    /// Writes the coverage of `edges` over `region` into `coverage`, one
    /// value from 0 to 1 per pixel, rows of `region.width`, and into
    /// `spans` the part of each row that is not zero (its first pixel and
    /// the one past its last). Returns about how many pixels the lines
    /// cross, and stops short once they are more than `most`.
    pub fn fill(
        &mut self,
        edges: &Edges,
        rule: FillRule,
        region: Region,
        most: u64,
        coverage: &mut Vec<f32>,
        spans: &mut Vec<(usize, usize)>,
    ) -> usize {
        coverage.clear();
        coverage.resize(region.width * region.height, 0.0);
        spans.clear();
        spans.resize(region.height, (0, 0));
        if region.is_empty() || edges.is_empty() {
            return 0;
        }
        let stride = region.width + 2;
        if self.accumulation.len() < stride * region.height {
            self.accumulation.resize(stride * region.height, 0.0);
        }
        self.touched.clear();
        self.touched.resize(region.height, (usize::MAX, 0));
        let mut band = Band {
            cells: &mut self.accumulation,
            touched: &mut self.touched,
            stride,
            width: region.width as f32,
            height: region.height as f32,
        };
        let offset_x = region.left as f32;
        let offset_y = region.top as f32;
        let band_bottom = region.bottom() as f32;
        let band_top = region.top as f32;
        let end = edges.tops.partition_point(|top| *top < band_bottom);
        let mut crossed = 0.0f64;
        for line in &edges.lines[..end] {
            if line.from[1].max(line.to[1]) <= band_top {
                continue;
            }
            let across = (line.to[0] - line.from[0]).abs().min(band.width);
            let down = (line.to[1] - line.from[1]).abs().min(band.height);
            crossed += f64::from(across + down);
            if crossed > most as f64 {
                break;
            }
            band.add(
                [line.from[0] - offset_x, line.from[1] - offset_y],
                [line.to[0] - offset_x, line.to[1] - offset_y],
            );
        }
        for (row, (first, past)) in self.touched.iter().copied().enumerate() {
            if first >= past {
                continue;
            }
            let cells = &mut self.accumulation[row * stride + first..row * stride + past];
            let out = &mut coverage[row * region.width..(row + 1) * region.width];
            let shown = past.min(region.width);
            let mut sum = 0.0f32;
            let covered = |sum: f32| match rule {
                FillRule::NonZero => sum.abs().min(1.0),
                FillRule::EvenOdd => {
                    // Pairs of windings taken off: a remainder by whole
                    // numbers, which `%` would call the C library for.
                    let turns = sum.abs() * 0.5;
                    let folded = (turns - turns as u32 as f32) * 2.0;
                    if folded > 1.0 { 2.0 - folded } else { folded }
                }
            };
            for (cell, value) in cells.iter().zip(&mut out[first.min(shown)..shown]) {
                sum += cell;
                *value = covered(sum);
            }
            cells.fill(0.0);
            // Past the last line a row is even: inside when the lines that
            // close it lie beyond the region, and empty but for rounding
            // when they do not.
            let rest = covered(sum);
            let end = if rest > 1e-3 {
                out[shown..].fill(rest);
                region.width
            } else {
                shown
            };
            spans[row] = (first.min(end), end);
        }
        crossed.ceil() as usize
    }
}

/// The accumulation cells of a band, in its own coordinates.
struct Band<'a> {
    cells: &'a mut [f32],
    touched: &'a mut [(usize, usize)],
    stride: usize,
    width: f32,
    height: f32,
}

impl Band<'_> {
    /// Clips a line to the band's rows and columns and accumulates it.
    /// Left of the band a line still winds the pixels to its right, so it
    /// becomes a vertical line on the left edge; right of the band it
    /// winds nothing the band shows, and is dropped.
    fn add(&mut self, from: [f32; 2], to: [f32; 2]) {
        let (mut p0, mut p1) = (from, to);
        // Rows first.
        let (low, high) = if p0[1] < p1[1] {
            (p0[1], p1[1])
        } else {
            (p1[1], p0[1])
        };
        if high <= 0.0 || low >= self.height || low == high {
            return;
        }
        let at_y = |p0: [f32; 2], p1: [f32; 2], y: f32| -> [f32; 2] {
            let t = (y - p0[1]) / (p1[1] - p0[1]);
            [p0[0] + (p1[0] - p0[0]) * t, y]
        };
        if p0[1] < 0.0 {
            p0 = at_y(p0, p1, 0.0);
        } else if p0[1] > self.height {
            p0 = at_y(p0, p1, self.height);
        }
        if p1[1] < 0.0 {
            p1 = at_y(from, p1, 0.0);
        } else if p1[1] > self.height {
            p1 = at_y(from, p1, self.height);
        }
        // Then columns: split where the line crosses each side.
        let width = self.width;
        let mut cuts = [0.0f32, 1.0, 1.0, 1.0];
        let mut count = 1;
        let dx = p1[0] - p0[0];
        if dx != 0.0 {
            for side in [0.0, width] {
                let t = (side - p0[0]) / dx;
                if t > 0.0 && t < 1.0 {
                    cuts[count] = t;
                    count += 1;
                }
            }
        }
        cuts[count] = 1.0;
        cuts[..=count].sort_by(f32::total_cmp);
        for piece in 0..count {
            let (t0, t1) = (cuts[piece], cuts[piece + 1]);
            if t1 <= t0 {
                continue;
            }
            let a = [p0[0] + dx * t0, p0[1] + (p1[1] - p0[1]) * t0];
            let b = [p0[0] + dx * t1, p0[1] + (p1[1] - p0[1]) * t1];
            let middle = (a[0] + b[0]) * 0.5;
            if middle >= width {
                continue;
            }
            if middle <= 0.0 {
                self.line([0.0, a[1]], [0.0, b[1]]);
            } else {
                self.line(
                    [a[0].clamp(0.0, width), a[1]],
                    [b[0].clamp(0.0, width), b[1]],
                );
            }
        }
    }

    /// Accumulates a line already inside the band.
    fn line(&mut self, p0: [f32; 2], p1: [f32; 2]) {
        if p0[1] == p1[1] {
            return;
        }
        let (direction, p0, p1) = if p0[1] < p1[1] {
            (1.0f32, p0, p1)
        } else {
            (-1.0, p1, p0)
        };
        let dxdy = (p1[0] - p0[0]) / (p1[1] - p0[1]);
        let mut x = p0[0];
        let first_row = p0[1].max(0.0) as usize;
        let last_row = (p1[1].ceil() as usize).min(self.height as usize);
        for row in first_row..last_row {
            let row_top = row as f32;
            let dy = (row_top + 1.0).min(p1[1]) - row_top.max(p0[1]);
            if dy <= 0.0 {
                continue;
            }
            // Clamped: rounding must not carry a long line past the band.
            let x_next = (x + dxdy * dy).clamp(0.0, self.width);
            let delta = dy * direction;
            let (x0, x1) = if x < x_next { (x, x_next) } else { (x_next, x) };
            let start = row * self.stride;
            // Neither is below 0, so a cast rounds down (and `floor` would
            // be a call on processors without the instruction).
            let x0_index = x0 as usize;
            let x0_floor = x0_index as f32;
            let x1_index = x1 as usize + usize::from(x1 > x1 as usize as f32);
            let x1_ceil = x1_index as f32;
            let cells = &mut self.cells[start..start + self.stride];
            let touched = &mut self.touched[row];
            touched.0 = touched.0.min(x0_index);
            touched.1 = touched.1.max((x1_index + 1).max(x0_index + 2));
            if x1_index <= x0_index + 1 {
                // Within one cell: the area left of the line's middle.
                let middle = 0.5 * (x + x_next) - x0_floor;
                cells[x0_index] += delta - delta * middle;
                cells[x0_index + 1] += delta * middle;
            } else {
                let slope = (x1 - x0).recip();
                let x0_fraction = x0 - x0_floor;
                let first_area = 0.5 * slope * (1.0 - x0_fraction) * (1.0 - x0_fraction);
                let x1_fraction = x1 - x1_ceil + 1.0;
                let last_area = 0.5 * slope * x1_fraction * x1_fraction;
                cells[x0_index] += delta * first_area;
                if x1_index == x0_index + 2 {
                    cells[x0_index + 1] += delta * (1.0 - first_area - last_area);
                } else {
                    let second = slope * (1.5 - x0_fraction);
                    cells[x0_index + 1] += delta * (second - first_area);
                    for cell in &mut cells[x0_index + 2..x1_index - 1] {
                        *cell += delta * slope;
                    }
                    let before_last = second + (x1_index - x0_index - 3) as f32 * slope;
                    cells[x1_index - 1] += delta * (1.0 - before_last - last_area);
                }
                cells[x1_index] += delta * last_area;
            }
            x = x_next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(left: f64, top: f64, size: f64) -> Vec<Point> {
        vec![
            Point::new(left, top),
            Point::new(left + size, top),
            Point::new(left + size, top + size),
            Point::new(left, top + size),
        ]
    }

    fn cover(polygons: &[Vec<Point>], rule: FillRule, region: Region) -> Vec<f32> {
        let edges = Edges::from_polygons(polygons);
        let mut out = Vec::new();
        Rasterizer::default().fill(&edges, rule, region, u64::MAX, &mut out, &mut Vec::new());
        out
    }

    #[test]
    fn a_pixel_aligned_square_covers_its_pixels_exactly() {
        let region = Region {
            left: 0,
            top: 0,
            width: 4,
            height: 4,
        };
        let coverage = cover(&[square(1.0, 1.0, 2.0)], FillRule::NonZero, region);
        for y in 0..4 {
            for x in 0..4 {
                let inside = (1..3).contains(&x) && (1..3).contains(&y);
                assert_eq!(
                    coverage[y * 4 + x],
                    if inside { 1.0 } else { 0.0 },
                    "{x},{y}"
                );
            }
        }
    }

    #[test]
    fn half_pixel_edges_give_half_coverage() {
        let region = Region {
            left: 0,
            top: 0,
            width: 3,
            height: 3,
        };
        let coverage = cover(&[square(0.5, 0.5, 2.0)], FillRule::NonZero, region);
        assert!((coverage[0] - 0.25).abs() < 1e-6);
        assert!((coverage[1] - 0.5).abs() < 1e-6);
        assert!((coverage[4] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_diagonal_halves_its_pixels() {
        let region = Region {
            left: 0,
            top: 0,
            width: 4,
            height: 4,
        };
        let triangle = vec![
            Point::new(0.0, 0.0),
            Point::new(4.0, 4.0),
            Point::new(0.0, 4.0),
        ];
        let coverage = cover(&[triangle], FillRule::NonZero, region);
        for index in 0..4 {
            assert!((coverage[index * 4 + index] - 0.5).abs() < 1e-5);
        }
        let total: f32 = coverage.iter().sum();
        assert!((total - 8.0).abs() < 1e-4);
    }

    #[test]
    fn even_odd_cuts_a_hole_and_nonzero_does_not() {
        let region = Region {
            left: 0,
            top: 0,
            width: 6,
            height: 6,
        };
        // The same direction twice: nonzero fills the middle, even-odd does not.
        let polygons = [square(0.0, 0.0, 6.0), square(2.0, 2.0, 2.0)];
        let nonzero = cover(&polygons, FillRule::NonZero, region);
        let even_odd = cover(&polygons, FillRule::EvenOdd, region);
        assert_eq!(nonzero[2 * 6 + 2], 1.0);
        assert_eq!(even_odd[2 * 6 + 2], 0.0);
        assert_eq!(even_odd[0], 1.0);
    }

    #[test]
    fn shapes_beyond_the_region_still_wind_it() {
        // A square much larger than the region, offset: the region is inside.
        let region = Region {
            left: 10,
            top: 10,
            width: 4,
            height: 4,
        };
        let coverage = cover(&[square(-100.0, -100.0, 300.0)], FillRule::NonZero, region);
        assert!(coverage.iter().all(|value| *value == 1.0));
        // One whose left part is off the region.
        let region = Region {
            left: 0,
            top: 0,
            width: 4,
            height: 2,
        };
        let coverage = cover(&[square(-2.0, 0.0, 4.0)], FillRule::NonZero, region);
        assert_eq!(&coverage[..4], &[1.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn a_band_sees_only_its_rows() {
        let edges = Edges::from_polygons(&[square(0.0, 0.0, 8.0)]);
        let mut out = Vec::new();
        let mut rasterizer = Rasterizer::default();
        rasterizer.fill(
            &edges,
            FillRule::NonZero,
            Region {
                left: 0,
                top: 4,
                width: 8,
                height: 2,
            },
            u64::MAX,
            &mut out,
            &mut Vec::new(),
        );
        assert!(out.iter().all(|value| *value == 1.0));
        rasterizer.fill(
            &edges,
            FillRule::NonZero,
            Region {
                left: 0,
                top: 8,
                width: 8,
                height: 2,
            },
            u64::MAX,
            &mut out,
            &mut Vec::new(),
        );
        assert!(out.iter().all(|value| *value == 0.0));
    }
}
