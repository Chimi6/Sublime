//! Tiling patterns, and which pattern a shape is painted with. A pattern
//! a few of whose cells show is drawn cell by cell, sharp wherever each
//! falls; one of many cells is drawn once as pixels and repeated.

use std::rc::Rc;

use super::function::numbers;
use super::interpret::{Color, Painter, Resources, State, box_path};
use crate::draw::compose::{DrawError, render_items};
use crate::draw::geom::{Point, Rect, Transform};
use crate::draw::list::{Clip, Group, Item, bounds_of};
use crate::draw::paint::{Paint, Pattern};
use crate::draw::raster::FillRule;
use crate::draw::shape::Shape;
use crate::io::pdf::object::{Dictionary, Object};
use crate::limits;

/// Bytes of a cell's content run, over all its copies, before it is
/// drawn as pixels instead.
const COPIED: usize = 1 << 20;

/// The longest side of a cell drawn as pixels.
const SIDE: f64 = 3000.0;

impl Painter<'_, '_> {
    /// What paints a shape with a pattern.
    pub fn patterned(
        &mut self,
        shape: Shape,
        rule: FillRule,
        pattern: &Object,
        color: &Color,
        alpha: f32,
        state: &State,
    ) -> Vec<Item> {
        let Ok(resolved) = self.document.resolve(pattern) else {
            return Vec::new();
        };
        let Some(dictionary) = resolved.as_dictionary() else {
            return Vec::new();
        };
        let matrix = match numbers(self.document, dictionary.get(b"Matrix"))[..] {
            [a, b, c, d, e, f] => Transform::new(a, b, c, d, e, f),
            _ => Transform::IDENTITY,
        };
        let placed = self.base.then(&matrix);
        if dictionary.get(b"PatternType").and_then(Object::as_integer) == Some(2) {
            let Some(shading) = dictionary.get(b"Shading") else {
                return Vec::new();
            };
            return self.shaded(shape, rule, shading, &placed, alpha, true, state);
        }
        let area = shape
            .bounds
            .intersect(&state.clip_box)
            .intersect(&self.canvas);
        match self.tiles(pattern, dictionary, &placed, &area, color, alpha) {
            Some(Tiles::Copies(items)) => {
                let bounds = bounds_of(&items);
                let group = Group {
                    bounds: bounds.intersect(&shape.bounds),
                    items,
                    opacity: alpha,
                    blend: Default::default(),
                    clip: Some(Rc::new(Clip::to_shape(shape, rule))),
                    mask: None,
                    isolated: true,
                };
                if group.bounds.is_empty() {
                    return Vec::new();
                }
                vec![Item::Group(group)]
            }
            Some(Tiles::Pixels(paint)) => {
                vec![super::interpret::filled(shape, rule, paint)]
            }
            None => Vec::new(),
        }
    }

    fn tiles(
        &mut self,
        pattern: &Object,
        dictionary: &Dictionary,
        placed: &Transform,
        area: &Rect,
        color: &Color,
        alpha: f32,
    ) -> Option<Tiles> {
        let content = self.document.whole_stream(pattern)?;
        let number = |key: &[u8]| {
            let value = self.document.resolve(dictionary.get(key)?).ok()?;
            value.as_number()
        };
        let [x0, y0, x1, y1] = numbers(self.document, dictionary.get(b"BBox"))[..] else {
            return None;
        };
        let cell = Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
        let step = |key: &[u8], side: f64| match number(key) {
            Some(step) if step != 0.0 && step.is_finite() => step.abs(),
            _ => side,
        };
        let across = step(b"XStep", cell.width());
        let up = step(b"YStep", cell.height());
        if cell.is_empty() || !(across > 0.0 && up > 0.0) || area.is_empty() {
            return None;
        }
        let inverse = placed.invert()?;
        let seen = area.transformed(&inverse);
        let range = |low: f64, high: f64, first: f64, last: f64, step: f64| {
            (
                ((low - last) / step).ceil(),
                ((high - first) / step).floor(),
            )
        };
        let columns = range(seen.left, seen.right, cell.left, cell.right, across);
        let rows = range(seen.top, seen.bottom, cell.top, cell.bottom, up);
        let count = (columns.1 - columns.0 + 1.0).max(0.0) * (rows.1 - rows.0 + 1.0).max(0.0);
        if !count.is_finite() || count < 1.0 {
            return None;
        }
        let is_uncolored = dictionary.get(b"PaintType").and_then(Object::as_integer) == Some(2);
        let resources = dictionary
            .get(b"Resources")
            .and_then(|object| self.document.resolve(object).ok())
            .and_then(|object| object.as_dictionary().cloned())
            .map(Resources::new);
        let run = |painter: &mut Self, placed: Transform| {
            let mut state = State::new(placed, painter.canvas);
            if is_uncolored {
                let plain = Color {
                    pattern: None,
                    is_nothing: false,
                    ..color.clone()
                };
                state.fill = plain.clone();
                state.stroke = plain;
            }
            let path = Rc::new(box_path(x0, y0, x1, y1));
            painter.clip_to(&path, FillRule::NonZero, &mut state);
            let base = std::mem::replace(&mut painter.base, placed);
            painter.run_apart(&content, resources.clone(), state, is_uncolored);
            painter.base = base;
        };
        if count <= 4.0 || count * content.len().max(64) as f64 <= COPIED as f64 {
            let items = self.captured(|painter| {
                for row in 0..=(rows.1 - rows.0) as usize {
                    for column in 0..=(columns.1 - columns.0) as usize {
                        let shift = Transform::translate(
                            (columns.0 + column as f64) * across,
                            (rows.0 + row as f64) * up,
                        );
                        if painter.failed.is_none() {
                            run(painter, placed.then(&shift));
                        }
                    }
                }
            });
            return Some(Tiles::Copies(items));
        }
        // One step of the pattern as pixels, as fine as the device's.
        let side = |x: f64, y: f64| {
            let start = placed.apply(Point::new(0.0, 0.0));
            let length = placed.apply(Point::new(x, y)).minus(start).length();
            length.round().clamp(1.0, SIDE)
        };
        let (width, height) = (side(across, 0.0), side(0.0, up));
        if !self.spend_drawing((width * height) as u64) {
            return None;
        }
        let to_tile = Transform::scale(width / across, height / up)
            .then(&Transform::translate(-cell.left, -cell.top));
        let canvas = std::mem::replace(&mut self.canvas, Rect::new(0.0, 0.0, width, height));
        // Neighbours reach into the cell where it is larger than its step.
        let reach = |side: f64, step: f64| ((side / step - 1e-6).floor()).clamp(0.0, 4.0) as i32;
        let (left, down) = (reach(cell.width(), across), reach(cell.height(), up));
        let items = self.captured(|painter| {
            for row in -down..=0 {
                for column in -left..=0 {
                    let shift =
                        Transform::translate(f64::from(column) * across, f64::from(row) * up);
                    run(painter, to_tile.then(&shift));
                }
            }
        });
        self.canvas = canvas;
        let (width, height) = (width as usize, height as usize);
        let drawn = render_items(&items, width, height, &mut self.draw, limits::DRAW_HELD / 4);
        match drawn {
            Ok(pixels) => Some(Tiles::Pixels(Paint::Pattern(Pattern {
                pixels: Rc::new(pixels),
                width,
                height,
                inverse: to_tile.then(&inverse),
                opacity: alpha,
            }))),
            Err(DrawError::TooMuch | DrawError::Io(_)) => {
                self.fail(super::interpret::TOO_MUCH);
                None
            }
        }
    }
}

enum Tiles {
    Copies(Vec<Item>),
    Pixels(Paint),
}
