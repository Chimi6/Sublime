//! Where an edge truly runs, more finely than a pixel. The pixels an edge
//! crosses are part one colour and part the other; summed along a line
//! across the edge, the parts say how far along it the edge crosses, and
//! for a straight edge exactly.

use crate::draw::geom::Point;

use super::color::Mixed;
use super::labels::Labels;
use super::raster::Raster;
use super::regions::{OUTSIDE, Side};

/// How many pixels each side of an edge are read across it.
const REACH: usize = 4;

/// A pixel covered this far counts as wholly covered.
const WHOLE: f32 = 0.985;

/// The farthest an edge is moved from between the pixels it parts.
const FARTHEST: f32 = 1.6;

/// Where a side's edge crosses.
#[derive(Debug, Clone, Copy)]
pub struct Crossing {
    /// How far outward from the side.
    pub shift: f32,
    /// Whether the pixels say nothing finer than the side itself: both
    /// colours are whole up to it.
    pub is_plain: bool,
}

pub struct Reader<'a> {
    pub raster: &'a Raster,
    pub labels: &'a Labels,
}

/// Up to `REACH` pixels of one label in a row from a side, away from it.
struct Row {
    colors: [Mixed; REACH],
    count: usize,
    /// The label that ends the run, if it ended within reach.
    next: Option<u8>,
    /// The third pixel's colour, whichever its label: near where another
    /// shade of the same thing begins, a truer one than the drawing's.
    beyond: Option<Mixed>,
}

impl Reader<'_> {
    fn label(&self, column: i32, row: i32) -> u8 {
        self.labels.labels[row as usize * self.labels.width + column as usize]
    }

    fn row(&self, start: (i32, i32), step: (i32, i32)) -> Row {
        let (width, height) = (self.raster.width as i32, self.raster.height as i32);
        let label = self.label(start.0, start.1);
        let mut row = Row {
            colors: [Mixed::default(); REACH],
            count: 0,
            next: None,
            beyond: None,
        };
        let third = (start.0 + 2 * step.0, start.1 + 2 * step.1);
        if third.0 >= 0 && third.1 >= 0 && third.0 < width && third.1 < height {
            let pixel = self.raster.at(third.0 as usize, third.1 as usize);
            row.beyond = Some(pixel.into());
        }
        let (mut column, mut line) = start;
        while row.count < REACH && column >= 0 && line >= 0 && column < width && line < height {
            let found = self.label(column, line);
            if found != label {
                row.next = Some(found);
                break;
            }
            let pixel = self.raster.at(column as usize, line as usize);
            row.colors[row.count] = pixel.into();
            row.count += 1;
            column += step.0;
            line += step.1;
        }
        row
    }

    /// Where the edge along `side` is.
    pub fn crossing(&self, side: &Side) -> Crossing {
        let plain = Crossing {
            shift: 0.0,
            is_plain: true,
        };
        if side.other == OUTSIDE {
            return plain;
        }
        let (inner_column, inner_row) = side.heading.inner();
        let inner = (
            side.column as i32 + inner_column,
            side.row as i32 + inner_row,
        );
        let out = side.heading.left().step();
        let outer = (inner.0 + out.0, inner.1 + out.1);
        // The commonest case first: both sides whole.
        let inside = self.row(inner, (-out.0, -out.1));
        let outside = self.row(outer, out);
        let inner_label = self.label(inner.0, inner.1);
        let outer_label = self.label(outer.0, outer.1);
        let inner_color = self.labels.palette[usize::from(inner_label)];
        let outer_color = self.labels.palette[usize::from(outer_label)];
        // The colours as they are here, when the picture has more shades
        // than the drawing.
        let mut start = inner_color;
        let mut end = outer_color;
        let apart = inner_color.distance(outer_color);
        let mut is_read = true;
        for (shade, row) in [(&mut start, &inside), (&mut end, &outside)] {
            if row.count >= 3 {
                *shade = row.colors[row.count - 1];
            } else if let Some(beyond) = row.beyond
                && beyond.distance(*shade) < 0.35 * apart
            {
                *shade = beyond;
            } else {
                is_read = false;
            }
        }
        // Colours that pass slowly from one to the other. Where the shades
        // could not be read, by the step: across an edge the two pixels
        // beside it are most of the way apart.
        let step = inside.colors[0].distance(outside.colors[0]);
        let is_slow = start.distance(end) < 0.4 * apart || (!is_read && step < 0.12 * apart);
        if is_slow {
            return self.where_half(&inside, &outside, inner_color, outer_color);
        }
        // How much of each pixel the inner colour covers.
        let covered = |color: Mixed| 1.0 - color.between(start, end).0;
        let mut inner_sum = 0.0;
        let mut is_whole = false;
        for color in &inside.colors[..inside.count] {
            let share = covered(*color);
            if share >= WHOLE {
                is_whole = true;
                break;
            }
            inner_sum += share;
        }
        let inner_missing = |count: usize| count as f32 - inner_sum;
        let mut outer_sum = 0.0;
        let mut outer_read = 0;
        let mut outer_whole = false;
        for color in &outside.colors[..outside.count] {
            let share = covered(*color);
            if share <= 1.0 - WHOLE {
                outer_whole = true;
                break;
            }
            outer_sum += share;
            outer_read += 1;
        }
        let mut inner_read = 0;
        for color in &inside.colors[..inside.count] {
            if covered(*color) >= WHOLE {
                break;
            }
            inner_read += 1;
        }
        let is_plain = inner_read == 0 && outer_read == 0;
        let mut shift = outer_sum - inner_missing(inner_read);
        if !is_whole && inside.count < 3 && inside.next == Some(outer_label) {
            // A line too thin for a whole pixel: as wide as all its parts
            // together, about where they balance.
            shift = self.thin(&inside, &outside, inner, out, &covered);
        } else if !outer_whole && outside.count < 3 && outside.next == Some(inner_label) {
            let uncovered = |color: Mixed| 1.0 - covered(color);
            let back = (-out.0, -out.1);
            shift = -self.thin(&outside, &inside, outer, back, &uncovered);
        }
        Crossing {
            shift: shift.clamp(-FARTHEST, FARTHEST),
            is_plain,
        }
    }

    /// The far edge, outward, of a line `inside` crosses in fewer than
    /// three pixels, the first of them at `inner`.
    fn thin(
        &self,
        inside: &Row,
        outside: &Row,
        inner: (i32, i32),
        out: (i32, i32),
        covered: &dyn Fn(Mixed) -> f32,
    ) -> f32 {
        let mut sum = 0.0;
        let mut moment = 0.0;
        let mut add = |share: f32, place: f32| {
            sum += share;
            moment += share * place;
        };
        for (index, color) in inside.colors[..inside.count].iter().enumerate() {
            add(covered(*color), -(index as f32 + 0.5));
        }
        for (index, color) in outside.colors[..outside.count.min(2)].iter().enumerate() {
            let share = covered(*color);
            if share <= 1.0 - WHOLE {
                break;
            }
            add(share, index as f32 + 0.5);
        }
        let count = inside.count as i32;
        let beyond = (inner.0 - out.0 * count, inner.1 - out.1 * count);
        let other_side = self.row(beyond, (-out.0, -out.1));
        for (index, color) in other_side.colors[..other_side.count.min(2)]
            .iter()
            .enumerate()
        {
            let share = covered(*color);
            if share <= 1.0 - WHOLE {
                break;
            }
            add(share, -(count as f32 + index as f32 + 0.5));
        }
        if sum <= 0.0 {
            return 0.0;
        }
        moment / sum + sum / 2.0
    }

    /// Where the colour is halfway between the two, for one that changes
    /// too slowly to have an edge.
    fn where_half(&self, inside: &Row, outside: &Row, start: Mixed, end: Mixed) -> Crossing {
        let inner = inside.colors[0].between(end, start).0;
        let outer = outside.colors[0].between(end, start).0;
        let shift = if inner - outer > 0.01 {
            ((inner - 0.5) / (inner - outer)).clamp(0.0, 1.0) - 0.5
        } else {
            0.0
        };
        Crossing {
            shift,
            is_plain: false,
        }
    }

    /// The point of the edge a side stands for.
    pub fn point(side: &Side, shift: f32) -> Point {
        let (across, down) = side.heading.step();
        let out = side.heading.left().step();
        let shift = f64::from(shift);
        Point::new(
            f64::from(side.column) + f64::from(across) * 0.5 + f64::from(out.0) * shift,
            f64::from(side.row) + f64::from(down) * 0.5 + f64::from(out.1) * shift,
        )
    }
}
