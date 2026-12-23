//! Paint servers: gradients and patterns resolved, through their `href`
//! templates, to paints in device space.

use std::rc::Rc;

use super::document::Node;
use super::scene::Builder;
use super::style::{
    Axis, Context, PaintSpec, about, along, fraction, transform_origin, view_box,
    view_box_transform,
};
use super::values::{self, Length, Unit};
use crate::draw::compose::{DrawError, render_items};
use crate::draw::geom::{Point, Rect, Transform};
use crate::draw::list::{Clip, Group, Item, bounds_of};
use crate::draw::paint::{
    Color, Gradient, Paint, Pattern, Ramp, Spread, Stop, premultiply, ramp_table,
};
use crate::draw::raster::FillRule;
use crate::draw::shape::Shape;

/// The longest chain of `href` templates followed.
const MAX_TEMPLATES: usize = 16;

/// A pattern this few of whose tiles show is drawn as that many copies of
/// its content, sharp at any size; more are drawn once and repeated.
const MAX_COPIES: f64 = 16.0;

/// A pattern's tile as pixels: no more of them than this on a side.
const MAX_TILE_SIDE: f64 = 2048.0;

/// What a pattern is once its templates are followed.
struct Tiles {
    /// The element whose children are drawn.
    owner: usize,
    /// The tile, in the pattern's own space.
    tile: Rect,
    /// From the pattern's own space to the device.
    to_device: Transform,
    /// From the content's space to the pattern's.
    content: Transform,
    clipped: bool,
}

/// What a pattern paints with.
pub enum PatternPaint {
    Paint(Paint),
    /// The tiles as drawings, to be clipped to the shape.
    Copies(Vec<Item>),
}

impl Node<'_> {
    /// A gradient's or pattern's own transform, when it has one that reads.
    fn server_transform(&self, name: &str) -> Option<Transform> {
        let text = self
            .css_property("transform")
            .or_else(|| self.attribute(name).filter(|text| text.trim() != "none"))?;
        values::transform_list(text)
    }
}

/// A gradient's transform about its `transform-origin`: in the viewport's
/// units, or the bounding box's (a unit square).
fn about_origin(
    transform: Transform,
    origin: Option<&str>,
    context: &Context,
    unit_box: bool,
) -> Transform {
    let Some(origin) = origin else {
        return transform;
    };
    let mut space = context.clone();
    if unit_box {
        space.viewport = (1.0, 1.0);
    }
    about(transform_origin(origin, &space), transform)
}

impl Builder<'_, '_> {
    /// The element and the templates its `href` names, itself first.
    fn templates(&self, index: usize, is_kind: fn(&str) -> bool) -> Vec<usize> {
        let mut chain = vec![index];
        let mut current = index;
        while chain.len() < MAX_TEMPLATES {
            let next = self.node(current).href();
            let Some(next) = next.and_then(|href| self.document.reference(href)) else {
                break;
            };
            if chain.contains(&next) || !is_kind(&self.node(next).name) {
                break;
            }
            chain.push(next);
            current = next;
        }
        chain
    }

    /// A paint in device space, `None` when nothing is to be drawn.
    /// `bounds` is the painted element's box; a pattern draws as `None`
    /// here and is asked for by `pattern`.
    pub fn paint(
        &mut self,
        spec: &PaintSpec,
        opacity: f32,
        bounds: Rect,
        context: &Context,
    ) -> Option<Paint> {
        match spec {
            PaintSpec::None => None,
            PaintSpec::Color(color) => Some(Paint::Solid(premultiply(*color, opacity))),
            PaintSpec::CurrentColor => {
                Some(Paint::Solid(premultiply(context.style.color, opacity)))
            }
            // With no element to take it from, nothing.
            PaintSpec::ContextFill | PaintSpec::ContextStroke => None,
            PaintSpec::Url(reference, fallback) => {
                let target = self.document.reference(reference);
                let paint = target.and_then(|target| match self.node(target).name.as_ref() {
                    "linearGradient" | "radialGradient" => {
                        self.gradient(target, opacity, bounds, context)
                    }
                    _ => None,
                });
                match (paint, fallback) {
                    (Some(paint), _) => Some(paint),
                    (None, Some(fallback)) => self.paint(fallback, opacity, bounds, context),
                    (None, None) => None,
                }
            }
        }
    }

    /// The pattern a paint names, when it names one that can be drawn.
    pub fn pattern_of(&self, spec: &PaintSpec) -> Option<usize> {
        let PaintSpec::Url(reference, _) = spec else {
            return None;
        };
        let target = self.document.reference(reference)?;
        (self.node(target).name == "pattern" && !self.active.contains(&target)).then_some(target)
    }

    /// A stop's colour. `currentColor` is the `color` of the stop or its
    /// ancestors (the gradient's, not the painted element's), and
    /// `inherit` looks to the parent's `stop-color`.
    fn stop_color(&self, index: usize) -> Color {
        let mut current = Some(index);
        while let Some(at) = current {
            let node = self.node(at);
            let value = node
                .property("stop-color")
                .filter(|value| *value != "inherit" && values::color(value).is_none())
                .and(node.attribute("stop-color"))
                .or_else(|| node.property("stop-color"));
            match value {
                Some("inherit") => current = node.parent,
                Some(value) if value.eq_ignore_ascii_case("currentcolor") => {
                    return self.inherited_color(at);
                }
                Some(value) => return values::color(value).unwrap_or(Color::BLACK),
                None => return Color::BLACK,
            }
        }
        Color::BLACK
    }

    /// The `color` an element inherits: its own, or the nearest ancestor's.
    pub fn inherited_color(&self, index: usize) -> Color {
        let mut current = Some(index);
        while let Some(at) = current {
            let node = self.node(at);
            if let Some(color) = node.property("color").and_then(values::color) {
                return color;
            }
            current = node.parent;
        }
        Color::BLACK
    }

    /// The stops `owner` holds, read once however many shapes they paint.
    fn stops(&mut self, owner: usize) -> Rc<Vec<Stop>> {
        if let Some(stops) = self.stops.get(&owner) {
            return Rc::clone(stops);
        }
        let stops = Rc::new(self.read_stops(owner));
        self.stops.insert(owner, Rc::clone(&stops));
        stops
    }

    fn read_stops(&self, owner: usize) -> Vec<Stop> {
        let mut stops: Vec<Stop> = Vec::new();
        for child in &self.node(owner).children {
            let stop = self.node(*child);
            if stop.name != "stop" {
                continue;
            }
            let offset = stop.property("offset").and_then(fraction).unwrap_or(0.0);
            let offset = stops.last().map_or(offset, |last| offset.max(last.offset));
            let mut color = self.stop_color(*child);
            color.alpha *= stop
                .property("stop-opacity")
                .and_then(fraction)
                .unwrap_or(1.0);
            stops.push(Stop { offset, color });
        }
        stops
    }

    fn gradient(
        &mut self,
        index: usize,
        opacity: f32,
        bounds: Rect,
        context: &Context,
    ) -> Option<Paint> {
        let chain = self.templates(index, |name| name.ends_with("Gradient"));
        let document = self.document;
        let kind = self.node(index).name.as_ref();
        // A template of the other kind lends only what both kinds have.
        let shared =
            |name: &str| matches!(name, "gradientUnits" | "gradientTransform" | "spreadMethod");
        let attribute = |name: &str| -> Option<&str> {
            chain
                .iter()
                .map(|link| &document.nodes[*link])
                .filter(|link| link.name == kind || shared(name))
                .find_map(|link| link.attribute(name))
        };
        let user_space = attribute("gradientUnits") == Some("userSpaceOnUse");
        let owner = chain.iter().copied().find(|link| {
            let children = &self.node(*link).children;
            children
                .iter()
                .any(|child| self.node(*child).name == "stop")
        })?;
        let stops = self.stops(owner);
        let last = stops.last()?;
        if stops.len() == 1 {
            return Some(Paint::Solid(premultiply(last.color, opacity)));
        }
        let base = if user_space {
            Transform::IDENTITY
        } else {
            if bounds.is_flat() {
                return None;
            }
            bounds.unit_square()
        };
        // A transform that cannot be inverted is ignored (resvg's rule).
        // What does not parse is not there: a template's stands.
        let own_transform = chain
            .iter()
            .find_map(|link| self.node(*link).server_transform("gradientTransform"))
            .filter(|transform| transform.determinant().abs() > 1e-12)
            .unwrap_or(Transform::IDENTITY);
        let own_transform = about_origin(
            own_transform,
            self.node(index).property("transform-origin"),
            context,
            !user_space,
        );
        let to_device = context.transform.then(&base).then(&own_transform);
        let inverse = to_device.invert()?;
        let given = |name: &str, axis: Axis| -> Option<f64> {
            let length = chain
                .iter()
                .map(|link| &document.nodes[*link])
                .filter(|link| link.name == kind)
                .find_map(|link| link.attribute(name).and_then(values::length))?;
            Some(match length.unit {
                Unit::Percent if !user_space => length.value / 100.0,
                _ if !user_space => length.value,
                _ => context.resolve(length, axis),
            })
        };
        let coordinate = |name: &str, axis: Axis, default: f64| -> f64 {
            let whole = if user_space {
                along(axis, context.viewport)
            } else {
                1.0
            };
            given(name, axis).unwrap_or(default * whole)
        };
        let spread = match attribute("spreadMethod") {
            Some("reflect") => Spread::Reflect,
            Some("repeat") => Spread::Repeat,
            _ => Spread::Pad,
        };
        let shape = if kind == "linearGradient" {
            let point = |x: &str, y: &str, default: f64| {
                Point::new(coordinate(x, Axis::X, default), coordinate(y, Axis::Y, 0.0))
            };
            Ramp::Linear {
                start: point("x1", "y1", 0.0),
                end: point("x2", "y2", 1.0),
            }
        } else {
            let center = Point::new(
                coordinate("cx", Axis::X, 0.5),
                coordinate("cy", Axis::Y, 0.5),
            );
            let radius = coordinate("r", Axis::Diagonal, 0.5);
            if radius.is_nan() || radius <= 0.0 {
                // A zero radius paints with the last stop.
                return Some(Paint::Solid(premultiply(last.color, opacity)));
            }
            Ramp::Radial {
                center,
                radius,
                focal: Point::new(
                    given("fx", Axis::X).unwrap_or(center.x),
                    given("fy", Axis::Y).unwrap_or(center.y),
                ),
                focal_radius: given("fr", Axis::Diagonal).unwrap_or(0.0).max(0.0),
            }
        };
        let linear = std::iter::successors(Some(index), |at| self.node(*at).parent)
            .find_map(|at| self.node(at).property("color-interpolation"))
            .is_some_and(|value| value.eq_ignore_ascii_case("linearRGB"));
        // Every element a gradient paints at one opacity shares its table.
        if !self.tables.contains_key(&(index, opacity.to_bits())) {
            // Each of its colours is looked for among the stops.
            self.spend(32 * stops.len() as u64);
        }
        let table = Rc::clone(
            self.tables
                .entry((index, opacity.to_bits()))
                .or_insert_with(|| ramp_table(&stops, opacity, linear)),
        );
        Some(Paint::Gradient(Gradient::with_table(
            inverse, shape, spread, table,
        )))
    }

    /// A pattern as the paint of a shape whose box is `bounds` (in user
    /// space) and that covers `area` of the device.
    pub fn pattern(
        &mut self,
        index: usize,
        opacity: f32,
        bounds: Rect,
        area: Rect,
        context: &Context,
    ) -> Option<PatternPaint> {
        let tiles = self.pattern_tiles(index, bounds, context)?;
        let area = area.intersect(&self.canvas);
        let shown = area.transformed(&tiles.to_device.invert()?);
        if shown.is_empty() {
            return None;
        }
        let tile = tiles.tile;
        let first = |low: f64, origin: f64, size: f64| ((low - origin) / size).floor();
        let columns = (
            first(shown.left, tile.left, tile.width()),
            first(shown.right, tile.left, tile.width()),
        );
        let rows = (
            first(shown.top, tile.top, tile.height()),
            first(shown.bottom, tile.top, tile.height()),
        );
        let count = (columns.1 - columns.0 + 1.0) * (rows.1 - rows.0 + 1.0);
        self.active.push(index);
        let painted = if count <= MAX_COPIES {
            let mut copies = Vec::new();
            for row in 0..=(rows.1 - rows.0) as i32 {
                for column in 0..=(columns.1 - columns.0) as i32 {
                    let shift = Transform::translate(
                        (columns.0 + f64::from(column)) * tile.width(),
                        (rows.0 + f64::from(row)) * tile.height(),
                    );
                    let placed = tiles.to_device.then(&shift);
                    let items = self.tile_items(&tiles, &placed, context);
                    if !tiles.clipped {
                        copies.extend(items);
                        continue;
                    }
                    let edge = Clip::to_shape(Shape::rect(tile, &placed), FillRule::NonZero);
                    copies.extend(Group::clipped(items, edge).map(Item::Group));
                }
            }
            if opacity < 1.0 {
                let bounds = bounds_of(&copies);
                copies = vec![Item::Group(Group {
                    items: copies,
                    opacity,
                    blend: Default::default(),
                    clip: None,
                    mask: None,
                    bounds,
                    isolated: true,
                })];
            }
            Some(PatternPaint::Copies(copies))
        } else {
            self.pattern_pixels(&tiles, opacity, context)
                .map(PatternPaint::Paint)
        };
        self.active.pop();
        painted
    }

    /// The content of one tile, `placed` mapping the pattern's space.
    fn tile_items(&mut self, tiles: &Tiles, placed: &Transform, context: &Context) -> Vec<Item> {
        let inner = Context {
            transform: placed.then(&tiles.content),
            viewport: context.viewport,
            style: self.ancestry_style(tiles.owner, context),
        };
        let mut items = Vec::new();
        self.children(tiles.owner, &inner, &mut items);
        items
    }

    fn pattern_pixels(&mut self, tiles: &Tiles, opacity: f32, context: &Context) -> Option<Paint> {
        let tile = tiles.tile;
        // The tile's size in device pixels, rounded up to whole ones.
        let side = |x: f64, y: f64, size: f64| (size * x.hypot(y)).ceil().clamp(1.0, MAX_TILE_SIDE);
        let to_device = &tiles.to_device;
        let wide = side(to_device.a, to_device.b, tile.width());
        let high = side(to_device.c, to_device.d, tile.height());
        let to_tile = Transform::scale(wide / tile.width(), high / tile.height())
            .then(&Transform::translate(-tile.left, -tile.top));
        let canvas = std::mem::replace(&mut self.canvas, Rect::new(0.0, 0.0, wide, high));
        let items = self.tile_items(tiles, &to_tile, context);
        self.canvas = canvas;
        let (width, height) = (wide as usize, high as usize);
        self.spend((width * height) as u64);
        if self.failed() {
            return None;
        }
        let drawn = {
            let mut ledger = self.sources.ledger.borrow_mut();
            let held = ledger.tiles.take((width * height) as u64);
            let floats = ledger.floats();
            held.map_err(|_| DrawError::TooMuch)
                .and_then(|()| render_items(&items, width, height, &mut ledger.draw, floats))
        };
        let pixels = match drawn {
            Ok(pixels) => pixels,
            Err(_) => {
                self.fail(super::scene::TOO_MUCH);
                return None;
            }
        };
        Some(Paint::Pattern(Pattern {
            pixels: Rc::new(pixels),
            width,
            height,
            inverse: to_device.then(&to_tile.invert()?).invert()?,
            opacity,
        }))
    }

    fn pattern_tiles(&self, index: usize, bounds: Rect, context: &Context) -> Option<Tiles> {
        let chain = self.templates(index, |name| name == "pattern");
        let attribute = |name: &str| -> Option<&str> {
            chain
                .iter()
                .find_map(|link| self.node(*link).attribute(name))
        };
        let in_box = attribute("patternUnits") != Some("userSpaceOnUse");
        let content_in_box = attribute("patternContentUnits") == Some("objectBoundingBox");
        let fitted = chain.iter().find_map(|link| view_box(self.node(*link)));
        if (in_box || content_in_box) && bounds.is_flat() {
            return None;
        }
        let part = |name: &str, axis: Axis| -> f64 {
            let length = attribute(name)
                .and_then(values::length)
                .unwrap_or(Length::ZERO);
            super::style::in_units(length, axis, in_box.then_some(bounds), context)
        };
        let mut tile = Rect::new(
            part("x", Axis::X),
            part("y", Axis::Y),
            part("width", Axis::X),
            part("height", Axis::Y),
        );
        if in_box {
            tile = tile.transformed(&bounds.unit_square());
        }
        if tile.is_empty() || !tile.is_finite() {
            return None;
        }
        let own_transform = chain
            .iter()
            .find_map(|link| self.node(*link).server_transform("patternTransform"))
            .filter(|transform| transform.determinant().abs() > 1e-12)
            .unwrap_or(Transform::IDENTITY);
        let own_transform = about_origin(
            own_transform,
            self.node(index).property("transform-origin"),
            context,
            false,
        );
        let corner = Transform::translate(tile.left, tile.top);
        let content = match fitted {
            Some(rect) => corner.then(&view_box_transform(
                rect,
                attribute("preserveAspectRatio"),
                tile.width(),
                tile.height(),
            )),
            // The content's units are the element's box when
            // `patternContentUnits` says so; its origin is the tile's.
            None if content_in_box => {
                corner.then(&Transform::scale(bounds.width(), bounds.height()))
            }
            None => corner,
        };
        let owner = chain
            .iter()
            .copied()
            .find(|link| !self.node(*link).children.is_empty())
            .unwrap_or(index);
        Some(Tiles {
            owner,
            tile,
            to_device: context.transform.then(&own_transform),
            content,
            clipped: attribute("overflow") != Some("visible"),
        })
    }
}
