//! The document walked into a display list in device pixels: fills (a
//! shape's interior or its stroke, as edges with a paint), pictures, and
//! groups that composite their contents with an opacity, a clip, or a
//! mask. Styles are computed and inherited, references (`use`, paints,
//! clips, masks) resolved, and every coordinate mapped, here; drawing the
//! list is `compose`'s.

use std::collections::BTreeMap;
use std::rc::Rc;

use super::document::{Document, Node};
use super::geom::{Path, Point, Rect, Transform};
use super::paint::{Gradient, Paint, Shape, Spread, Stop, premultiply};
use super::raster::{Edges, FillRule};
use super::stroke::{LineCap, LineJoin, StrokeStyle, stroke};
use super::values::{self, Color, Length, Unit};
use crate::image::Image;

/// How far a flattened curve may stray from the true one, in device pixels.
const TOLERANCE: f64 = 0.05;

/// The deepest `use` and reference nesting followed.
const MAX_DEPTH: usize = 32;

pub enum Item {
    Fill(Fill),
    Picture(Picture),
    Group(Group),
}

pub struct Fill {
    pub edges: Edges,
    pub rule: FillRule,
    pub paint: Paint,
}

pub struct Picture {
    /// Straight RGBA, eight bits a channel.
    pub image: Rc<Image>,
    /// From device pixels to the picture's pixels.
    pub inverse: Transform,
    /// Where the picture is drawn: its rectangle, mapped.
    pub area: Edges,
    pub opacity: f32,
    pub smooth: bool,
}

pub struct Group {
    pub items: Vec<Item>,
    pub opacity: f32,
    pub clip: Option<Rc<Clip>>,
    pub mask: Option<Rc<Mask>>,
    pub bounds: Rect,
}

/// The union of shapes, each with its clip rule (and its own clip, when
/// a shape in the clip path has one), cut by an outer clip.
pub struct Clip {
    pub shapes: Vec<ClipShape>,
    pub clip: Option<Rc<Clip>>,
}

pub struct ClipShape {
    pub edges: Edges,
    pub rule: FillRule,
    pub clip: Option<Rc<Clip>>,
}

pub struct Mask {
    pub items: Vec<Item>,
    /// The mask's region: nothing outside it shows.
    pub region: Edges,
    pub luminance: bool,
    pub mask: Option<Rc<Mask>>,
}

impl Item {
    pub fn bounds(&self) -> Rect {
        match self {
            Item::Fill(fill) => edges_rect(&fill.edges),
            Item::Picture(picture) => edges_rect(&picture.area),
            Item::Group(group) => group.bounds,
        }
    }
}

fn edges_rect(edges: &Edges) -> Rect {
    if edges.is_empty() {
        return Rect::EMPTY;
    }
    Rect {
        left: f64::from(edges.left),
        top: f64::from(edges.top),
        right: f64::from(edges.right),
        bottom: f64::from(edges.bottom),
    }
}

/// What the drawing left out, for the conversion's report.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Notes {
    pub text: usize,
    pub filters: usize,
    pub patterns: usize,
    pub markers: usize,
    pub external_images: usize,
    pub unreadable_images: usize,
    /// Elements drawn as nothing, by name, with how many.
    pub skipped: BTreeMap<String, usize>,
}

pub struct Scene {
    pub width: u32,
    pub height: u32,
    pub items: Vec<Item>,
    pub notes: Notes,
}

/// Decodes a raster picture's bytes (PNG, JPEG, ...) into an image.
pub type Decoder<'a> = &'a dyn Fn(&[u8]) -> Option<Image>;

#[derive(Debug, Clone, PartialEq)]
pub enum SceneError {
    /// The root's size is zero, negative, or too large.
    Size(String),
}

#[derive(Debug, Clone, PartialEq)]
enum PaintSpec {
    None,
    Color(Color),
    CurrentColor,
    Url(String, Option<Box<PaintSpec>>),
}

/// The inherited properties, computed.
#[derive(Debug, Clone)]
struct Style {
    fill: PaintSpec,
    fill_opacity: f32,
    fill_rule: FillRule,
    stroke: PaintSpec,
    stroke_width: f64,
    stroke_opacity: f32,
    cap: LineCap,
    join: LineJoin,
    miter_limit: f64,
    dashes: Option<Vec<f64>>,
    dash_offset: f64,
    color: Color,
    visible: bool,
    font_size: f64,
    clip_rule: FillRule,
    stroke_first: bool,
    smooth_images: bool,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            fill: PaintSpec::Color(Color::BLACK),
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            stroke: PaintSpec::None,
            stroke_width: 1.0,
            stroke_opacity: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            dashes: None,
            dash_offset: 0.0,
            color: Color::BLACK,
            visible: true,
            font_size: 16.0,
            clip_rule: FillRule::NonZero,
            stroke_first: false,
            smooth_images: true,
        }
    }
}

/// Where an element is drawn: the map to device pixels, the viewport its
/// percentages refer to, and its parent's style.
#[derive(Clone)]
struct Context {
    transform: Transform,
    viewport: (f64, f64),
    style: Style,
}

/// How a length is measured: across, down, or along the diagonal.
#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
    Diagonal,
}

impl Context {
    fn resolve(&self, length: Length, axis: Axis, font_size: f64) -> f64 {
        let value = length.value;
        match length.unit {
            Unit::None | Unit::Px => value,
            Unit::Pt => value * 4.0 / 3.0,
            Unit::Pc => value * 16.0,
            Unit::Mm => value * 96.0 / 25.4,
            Unit::Cm => value * 96.0 / 2.54,
            Unit::In => value * 96.0,
            Unit::Em => value * font_size,
            Unit::Ex => value * font_size / 2.0,
            Unit::Percent => {
                let (width, height) = self.viewport;
                let base = match axis {
                    Axis::X => width,
                    Axis::Y => height,
                    Axis::Diagonal => ((width * width + height * height) / 2.0).sqrt(),
                };
                value / 100.0 * base
            }
        }
    }

    fn length_of(&self, node: &Node, name: &str, axis: Axis, default: f64) -> f64 {
        match node.attribute(name).and_then(values::length) {
            Some(length) => self.resolve(length, axis, self.style.font_size),
            None => default,
        }
    }
}

struct Builder<'d> {
    document: &'d Document,
    decode: Decoder<'d>,
    notes: Notes,
    /// Elements being instantiated by `use`, and the masks being built,
    /// to stop a cycle.
    active: Vec<usize>,
    /// The clip paths being built: a reference back to one is dropped.
    active_clips: Vec<usize>,
}

/// Builds the scene, the root drawn `width` pixels across when given
/// (the height following its aspect), at its own size otherwise.
pub fn build(
    document: &Document,
    width: Option<u32>,
    decode: Decoder<'_>,
) -> Result<Scene, SceneError> {
    let root = &document.nodes[document.root];
    let view_box = view_box(root);
    let initial = Context {
        transform: Transform::IDENTITY,
        viewport: (100.0, 100.0),
        style: Style::default(),
    };
    // A missing or percentage size takes the view box's (resvg and the
    // browsers' rule for a standalone file); with neither, the drawing's
    // own extent from the origin, measured by drawing it once at scale 1.
    let size_of = |name: &str, fallback: f64| -> f64 {
        match root.attribute(name).and_then(values::length) {
            Some(length) if length.unit == Unit::Percent => fallback * length.value / 100.0,
            Some(length) => initial.resolve(length, Axis::X, 16.0),
            None => fallback,
        }
    };
    let sized = root.attribute("width").is_some() || root.attribute("height").is_some();
    let extent = if view_box.is_none() && !sized {
        let mut measure = Builder {
            document,
            decode,
            notes: Notes::default(),
            active: Vec::new(),
            active_clips: Vec::new(),
        };
        let context = Context {
            style: compute_style(root, &initial.style, &initial),
            ..initial.clone()
        };
        let mut items = Vec::new();
        measure.children(document.root, &context, &mut items);
        let mut bounds = Rect::EMPTY;
        for item in &items {
            bounds = bounds.union(&item.bounds());
        }
        if bounds.is_empty() || !(bounds.right > 0.0 && bounds.bottom > 0.0) {
            (100.0, 100.0)
        } else {
            (bounds.right.ceil(), bounds.bottom.ceil())
        }
    } else {
        (100.0, 100.0)
    };
    let natural_width = size_of("width", view_box.map_or(extent.0, |rect| rect.width()));
    let natural_height = size_of("height", view_box.map_or(extent.1, |rect| rect.height()));
    if !(natural_width > 0.0 && natural_height > 0.0)
        || !natural_width.is_finite()
        || !natural_height.is_finite()
    {
        return Err(SceneError::Size(format!(
            "the SVG's size is {natural_width} by {natural_height}"
        )));
    }
    let (out_width, out_height) = match width {
        Some(width) => {
            let height = (natural_height * f64::from(width) / natural_width)
                .round()
                .max(1.0);
            (f64::from(width), height)
        }
        None => (natural_width.ceil(), natural_height.ceil()),
    };
    if out_width * out_height > 400_000_000.0 {
        return Err(SceneError::Size(format!(
            "{out_width} by {out_height} pixels is larger than the 400 megapixels drawn at most"
        )));
    }
    let scale = Transform::scale(out_width / natural_width, out_height / natural_height);
    let mapping = match view_box {
        Some(rect) => view_box_transform(
            rect,
            root.attribute("preserveAspectRatio"),
            natural_width,
            natural_height,
        ),
        None => Transform::IDENTITY,
    };
    let viewport = view_box.map_or((natural_width, natural_height), |rect| {
        (rect.width(), rect.height())
    });
    let style = compute_style(root, &initial.style, &initial);
    // The root's own transform applies to its viewport after the view
    // box, about its centre unless `transform-origin` says otherwise.
    let viewport_context = Context {
        transform: Transform::IDENTITY,
        viewport: (natural_width, natural_height),
        style: style.clone(),
    };
    let own = transform_of(
        root,
        &viewport_context,
        Point::new(natural_width / 2.0, natural_height / 2.0),
    );
    let context = Context {
        transform: scale.then(&own).then(&mapping),
        viewport,
        style,
    };
    let mut builder = Builder {
        document,
        decode,
        notes: Notes::default(),
        active: Vec::new(),
        active_clips: Vec::new(),
    };
    let mut items = Vec::new();
    // The root's own opacity, clip, and mask apply as on any element.
    if root.property("display") != Some("none") {
        let mut children = Vec::new();
        builder.children(document.root, &context, &mut children);
        builder.wrap(document.root, &context, children, &mut items);
    }
    Ok(Scene {
        width: out_width as u32,
        height: out_height as u32,
        items,
        notes: builder.notes,
    })
}

fn view_box(node: &Node) -> Option<Rect> {
    let numbers = values::numbers(node.attribute("viewBox")?);
    match numbers.as_slice() {
        [x, y, width, height] if *width > 0.0 && *height > 0.0 => {
            Some(Rect::new(*x, *y, *width, *height))
        }
        _ => None,
    }
}

/// The map from a view box to a viewport `width` by `height` at the origin.
fn view_box_transform(view_box: Rect, aspect: Option<&str>, width: f64, height: f64) -> Transform {
    let scale_x = width / view_box.width();
    let scale_y = height / view_box.height();
    let mut words = aspect.unwrap_or("xMidYMid meet").split_whitespace();
    let mut align = words.next().unwrap_or("xMidYMid");
    if align == "defer" {
        align = words.next().unwrap_or("xMidYMid");
    }
    let slice = words.next() == Some("slice");
    if align == "none" {
        return Transform::scale(scale_x, scale_y)
            .then(&Transform::translate(-view_box.left, -view_box.top));
    }
    let scale = if slice {
        scale_x.max(scale_y)
    } else {
        scale_x.min(scale_y)
    };
    let spare_x = width - view_box.width() * scale;
    let spare_y = height - view_box.height() * scale;
    let shift_x = if align.contains("xMid") {
        spare_x / 2.0
    } else if align.contains("xMax") {
        spare_x
    } else {
        0.0
    };
    let shift_y = if align.contains("YMid") {
        spare_y / 2.0
    } else if align.contains("YMax") {
        spare_y
    } else {
        0.0
    };
    Transform::translate(shift_x, shift_y)
        .then(&Transform::scale(scale, scale))
        .then(&Transform::translate(-view_box.left, -view_box.top))
}

/// A number, or a percentage as a fraction (opacities).
fn fraction(text: &str) -> Option<f32> {
    let text = text.trim();
    let value = match text.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f32>().ok()? / 100.0,
        None => text.parse::<f32>().ok()?,
    };
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}

fn paint_spec(text: &str) -> Option<PaintSpec> {
    let text = text.trim();
    if text == "none" {
        return Some(PaintSpec::None);
    }
    if text.eq_ignore_ascii_case("currentcolor") {
        return Some(PaintSpec::CurrentColor);
    }
    if text.starts_with("context-") {
        return Some(PaintSpec::None);
    }
    if let Some(rest) = text.strip_prefix("url(") {
        let close = rest.find(')')?;
        let reference = rest[..close].trim().trim_matches(['"', '\'']).to_string();
        let fallback = rest[close + 1..].trim();
        let fallback = if fallback.is_empty() {
            None
        } else {
            paint_spec(fallback).map(Box::new)
        };
        return Some(PaintSpec::Url(reference, fallback));
    }
    values::color(text).map(PaintSpec::Color)
}

/// The element's inherited properties, from its parent's and its own.
fn compute_style(node: &Node, parent: &Style, context: &Context) -> Style {
    let mut style = parent.clone();
    let own = |name: &str| node.property(name).filter(|value| *value != "inherit");
    if let Some(value) = own("font-size") {
        let size = match value {
            "xx-small" => Some(9.0),
            "x-small" => Some(10.0),
            "small" => Some(13.0),
            "medium" => Some(16.0),
            "large" => Some(18.0),
            "x-large" => Some(24.0),
            "xx-large" => Some(32.0),
            _ => values::length(value).map(|length| match length.unit {
                Unit::Percent => parent.font_size * length.value / 100.0,
                Unit::Em => parent.font_size * length.value,
                Unit::Ex => parent.font_size * length.value / 2.0,
                _ => context.resolve(length, Axis::Diagonal, parent.font_size),
            }),
        };
        if let Some(size) = size.filter(|size| *size > 0.0) {
            style.font_size = size;
        }
    }
    if let Some(value) = own("color")
        && let Some(color) = values::color(value)
    {
        style.color = color;
    }
    if let Some(value) = own("fill")
        && let Some(spec) = paint_spec(value)
    {
        style.fill = spec;
    }
    if let Some(value) = own("stroke")
        && let Some(spec) = paint_spec(value)
    {
        style.stroke = spec;
    }
    if let Some(value) = own("fill-opacity").and_then(fraction) {
        style.fill_opacity = value;
    }
    if let Some(value) = own("stroke-opacity").and_then(fraction) {
        style.stroke_opacity = value;
    }
    let rule = |value: &str| match value {
        "evenodd" => Some(FillRule::EvenOdd),
        "nonzero" => Some(FillRule::NonZero),
        _ => None,
    };
    if let Some(value) = own("fill-rule").and_then(rule) {
        style.fill_rule = value;
    }
    if let Some(value) = own("clip-rule").and_then(rule) {
        style.clip_rule = value;
    }
    if let Some(value) = own("stroke-width").and_then(values::length) {
        let width = context.resolve(value, Axis::Diagonal, style.font_size);
        if width >= 0.0 {
            style.stroke_width = width;
        }
    }
    match own("stroke-linecap") {
        Some("butt") => style.cap = LineCap::Butt,
        Some("round") => style.cap = LineCap::Round,
        Some("square") => style.cap = LineCap::Square,
        _ => {}
    }
    match own("stroke-linejoin") {
        Some("miter" | "miter-clip" | "arcs") => style.join = LineJoin::Miter,
        Some("round") => style.join = LineJoin::Round,
        Some("bevel") => style.join = LineJoin::Bevel,
        _ => {}
    }
    if let Some(value) = own("stroke-miterlimit").and_then(|text| text.parse::<f64>().ok())
        && value >= 1.0
    {
        style.miter_limit = value;
    }
    if let Some(value) = own("stroke-dasharray") {
        if value == "none" {
            style.dashes = None;
        } else if let Some(lengths) = values::lengths(value) {
            let dashes: Vec<f64> = lengths
                .into_iter()
                .map(|length| context.resolve(length, Axis::Diagonal, style.font_size))
                .collect();
            style.dashes = Some(dashes);
        }
    }
    if let Some(value) = own("stroke-dashoffset").and_then(values::length) {
        style.dash_offset = context.resolve(value, Axis::Diagonal, style.font_size);
    }
    match own("visibility") {
        Some("hidden" | "collapse") => style.visible = false,
        Some("visible") => style.visible = true,
        _ => {}
    }
    if let Some(value) = own("paint-order") {
        let stroke = value.find("stroke");
        let fill = value.find("fill");
        style.stroke_first = match (stroke, fill) {
            (Some(stroke), Some(fill)) => stroke < fill,
            (Some(_), None) => true,
            _ => false,
        };
    }
    match own("image-rendering") {
        Some("optimizeSpeed" | "pixelated" | "crisp-edges") => style.smooth_images = false,
        Some("auto" | "optimizeQuality" | "smooth") => style.smooth_images = true,
        _ => {}
    }
    style
}

/// An element's `transform` (CSS's property or the attribute) about its
/// `transform-origin`; `origin` is where that is when it is not given.
fn transform_of(node: &Node, context: &Context, origin: Point) -> Transform {
    let Some(transform) = node.property("transform").and_then(values::transform_list) else {
        return Transform::IDENTITY;
    };
    let origin = node
        .property("transform-origin")
        .map_or(origin, |text| transform_origin(text, context));
    if origin == Point::default() {
        return transform;
    }
    Transform::translate(origin.x, origin.y)
        .then(&transform)
        .then(&Transform::translate(-origin.x, -origin.y))
}

/// A `transform-origin` (`50% 50%`, `left top`, `10px 20px`) in user
/// units, percentages of the viewport.
fn transform_origin(text: &str, context: &Context) -> Point {
    let (width, height) = context.viewport;
    let mut x = None;
    let mut y = None;
    let mut pending = Vec::new();
    for word in text.split_whitespace().take(2) {
        match word {
            "left" => x = Some(0.0),
            "right" => x = Some(width),
            "top" => y = Some(0.0),
            "bottom" => y = Some(height),
            "center" => pending.push(None),
            other => pending.push(values::length(other)),
        }
    }
    // Lengths and `center` fill x, then y, in the order written.
    for length in pending {
        let axis = if x.is_none() { Axis::X } else { Axis::Y };
        let value = match length {
            Some(length) => context.resolve(length, axis, context.style.font_size),
            None => match axis {
                Axis::X => width / 2.0,
                _ => height / 2.0,
            },
        };
        if x.is_none() {
            x = Some(value);
        } else if y.is_none() {
            y = Some(value);
        }
    }
    Point::new(x.unwrap_or(width / 2.0), y.unwrap_or(height / 2.0))
}

/// Whether the conditional attributes let an element draw: no
/// `requiredExtensions` (none is supported), and a `systemLanguage`, when
/// given, that names English (the language assumed).
fn conditions_pass(node: &Node) -> bool {
    if node.attribute("requiredExtensions").is_some() {
        return false;
    }
    match node.attribute("systemLanguage") {
        Some(languages) => languages.split(',').map(str::trim).any(|language| {
            let language = language.to_ascii_lowercase();
            language == "en" || language.starts_with("en-")
        }),
        None => true,
    }
}

/// Polygons from flattened lines, closed or not (a fill closes them).
fn polygons_of(lines: Vec<super::geom::Polyline>) -> Vec<Vec<Point>> {
    lines.into_iter().map(|line| line.points).collect()
}

impl Builder<'_> {
    fn node(&self, index: usize) -> &Node {
        &self.document.nodes[index]
    }

    fn children(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        let children = self.node(index).children.clone();
        for child in children {
            self.element(child, context, out);
        }
    }

    /// Draws one element into `out`.
    fn element(&mut self, index: usize, parent: &Context, out: &mut Vec<Item>) {
        let node = self.node(index);
        if node.property("display") == Some("none") || !conditions_pass(node) {
            return;
        }
        let name = node.name.clone();
        if self.active.len() > MAX_DEPTH {
            return;
        }
        let style = compute_style(node, &parent.style, parent);
        let mut context = Context {
            transform: parent.transform,
            viewport: parent.viewport,
            style,
        };
        // A nested `svg` takes a transform too (SVG 2), before its x, y,
        // and view box.
        context.transform = parent
            .transform
            .then(&transform_of(node, parent, Point::default()));
        if !context.transform.is_finite() || context.transform.determinant().abs() < 1e-18 {
            return;
        }
        let mut items = Vec::new();
        match name.as_str() {
            "g" | "a" => self.children(index, &context, &mut items),
            "switch" => {
                let chosen = self.node(index).children.iter().copied().find(|child| {
                    let node = self.node(*child);
                    conditions_pass(node) && is_drawable(&node.name)
                });
                if let Some(child) = chosen {
                    self.element(child, &context, &mut items);
                }
            }
            "svg" => self.viewport(index, &context, None, &mut items),
            "use" => self.use_element(index, &context, &mut items),
            "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => {
                self.shape(index, &context, &mut items);
            }
            "image" => self.image(index, &context, &mut items),
            "text" => {
                self.notes.text += 1;
            }
            "foreignObject" => {
                *self.notes.skipped.entry(name.clone()).or_default() += 1;
            }
            _ => {}
        }
        if self
            .node(index)
            .property("marker-start")
            .is_some_and(|value| value != "none")
            || self
                .node(index)
                .property("marker-mid")
                .is_some_and(|value| value != "none")
            || self
                .node(index)
                .property("marker-end")
                .is_some_and(|value| value != "none")
            || self
                .node(index)
                .property("marker")
                .is_some_and(|value| value != "none")
        {
            self.notes.markers += 1;
        }
        self.wrap(index, &context, items, out);
    }

    /// Applies an element's opacity, clip, mask, and filter to what it drew.
    fn wrap(&mut self, index: usize, context: &Context, items: Vec<Item>, out: &mut Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let node = self.node(index);
        let opacity = node.property("opacity").and_then(fraction).unwrap_or(1.0);
        let clip_reference = node
            .property("clip-path")
            .filter(|value| *value != "none")
            .map(str::to_string);
        let mask_reference = node
            .property("mask")
            .filter(|value| *value != "none")
            .map(str::to_string);
        if node.property("filter").is_some_and(|value| value != "none") {
            self.notes.filters += 1;
        }
        if opacity <= 0.0 {
            return;
        }
        let mut clip = None;
        if let Some(reference) = clip_reference {
            match self.document.reference(&reference) {
                // A reference back into a clip path being built is dropped.
                Some(target)
                    if self.node(target).name == "clipPath"
                        && !self.active_clips.contains(&target) =>
                {
                    match self.clip(target, index, context, 0) {
                        Some(found) => clip = Some(found),
                        None => return,
                    }
                }
                // A reference to nothing, or to something else, is
                // ignored, as browsers and resvg do.
                _ => {}
            }
        }
        let mut mask = None;
        if let Some(reference) = mask_reference {
            match self.document.reference(&reference) {
                Some(target)
                    if self.node(target).name == "mask" && !self.active.contains(&target) =>
                {
                    match self.mask(target, index, context, 0) {
                        Some(found) => mask = Some(found),
                        None => return,
                    }
                }
                _ => {}
            }
        }
        if opacity >= 1.0 && clip.is_none() && mask.is_none() {
            out.extend(items);
            return;
        }
        // One fill needs no layer: its paint takes the opacity.
        if clip.is_none() && mask.is_none() && items.len() == 1 && matches!(items[0], Item::Fill(_))
        {
            let mut items = items;
            if let Some(Item::Fill(mut fill)) = items.pop() {
                fade(&mut fill.paint, opacity);
                out.push(Item::Fill(fill));
            }
            return;
        }
        let mut bounds = Rect::EMPTY;
        for item in &items {
            bounds = bounds.union(&item.bounds());
        }
        if let Some(clip) = &clip {
            bounds = bounds.intersect(&clip_bounds(clip));
        }
        if let Some(mask) = &mask {
            bounds = bounds.intersect(&edges_rect(&mask.region));
        }
        if bounds.is_empty() {
            return;
        }
        out.push(Item::Group(Group {
            items,
            opacity,
            clip,
            mask,
            bounds,
        }));
    }

    fn viewport(
        &mut self,
        index: usize,
        context: &Context,
        size: Option<(Option<Length>, Option<Length>)>,
        out: &mut Vec<Item>,
    ) {
        let node = self.node(index);
        let x = context.length_of(node, "x", Axis::X, 0.0);
        let y = context.length_of(node, "y", Axis::Y, 0.0);
        let font = context.style.font_size;
        let given_width = size.and_then(|size| size.0);
        let given_height = size.and_then(|size| size.1);
        let width = given_width
            .or_else(|| node.attribute("width").and_then(values::length))
            .map_or(context.viewport.0, |length| {
                context.resolve(length, Axis::X, font)
            });
        let height = given_height
            .or_else(|| node.attribute("height").and_then(values::length))
            .map_or(context.viewport.1, |length| {
                context.resolve(length, Axis::Y, font)
            });
        if !(width > 0.0 && height > 0.0) {
            return;
        }
        let rect = view_box(node);
        let mapping = match rect {
            Some(rect) => {
                view_box_transform(rect, node.attribute("preserveAspectRatio"), width, height)
            }
            None => Transform::IDENTITY,
        };
        let placed = context.transform.then(&Transform::translate(x, y));
        let inner = Context {
            transform: placed.then(&mapping),
            viewport: rect.map_or((width, height), |rect| (rect.width(), rect.height())),
            style: context.style.clone(),
        };
        let overflow_visible = matches!(node.property("overflow"), Some("visible" | "auto"));
        let mut items = Vec::new();
        self.children(index, &inner, &mut items);
        if items.is_empty() {
            return;
        }
        if overflow_visible {
            out.extend(items);
            return;
        }
        let mut path = Path::default();
        let corners = Rect::new(x, y, width, height).corners();
        path.move_to(corners[0]);
        for corner in &corners[1..] {
            path.line_to(*corner);
        }
        path.close();
        let edges = Edges::from_polygons(&polygons_of(path.flatten(&context.transform, TOLERANCE)));
        let clip = Rc::new(Clip {
            shapes: vec![ClipShape {
                edges,
                rule: FillRule::NonZero,
                clip: None,
            }],
            clip: None,
        });
        let mut bounds = Rect::EMPTY;
        for item in &items {
            bounds = bounds.union(&item.bounds());
        }
        let bounds = bounds.intersect(&clip_bounds(&clip));
        if bounds.is_empty() {
            return;
        }
        out.push(Item::Group(Group {
            items,
            opacity: 1.0,
            clip: Some(clip),
            mask: None,
            bounds,
        }));
    }

    fn use_element(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        let node = self.node(index);
        let Some(target) = node.href().and_then(|href| self.document.reference(href)) else {
            return;
        };
        if self.active.contains(&target) || self.active.len() > MAX_DEPTH {
            return;
        }
        // `use` cannot reach one of its own ancestors.
        let mut ancestor = Some(index);
        while let Some(current) = ancestor {
            if current == target {
                return;
            }
            ancestor = self.node(current).parent;
        }
        let x = context.length_of(node, "x", Axis::X, 0.0);
        let y = context.length_of(node, "y", Axis::Y, 0.0);
        let size = (
            node.attribute("width").and_then(values::length),
            node.attribute("height").and_then(values::length),
        );
        let placed = Context {
            transform: context.transform.then(&Transform::translate(x, y)),
            viewport: context.viewport,
            style: context.style.clone(),
        };
        self.active.push(target);
        let target_name = self.node(target).name.clone();
        match target_name.as_str() {
            "symbol" => self.symbol(target, &placed, size, out),
            "svg" => {
                let style = compute_style(self.node(target), &placed.style, &placed);
                let inner = Context {
                    style,
                    ..placed.clone()
                };
                let mut items = Vec::new();
                self.viewport(target, &inner, Some(size), &mut items);
                self.wrap(target, &inner, items, out);
            }
            _ => self.element(target, &placed, out),
        }
        self.active.pop();
    }

    fn symbol(
        &mut self,
        index: usize,
        context: &Context,
        size: (Option<Length>, Option<Length>),
        out: &mut Vec<Item>,
    ) {
        let node = self.node(index);
        if node.property("display") == Some("none") {
            return;
        }
        let style = compute_style(node, &context.style, context);
        let inner = Context {
            transform: context.transform,
            viewport: context.viewport,
            style,
        };
        let mut items = Vec::new();
        // A symbol is a viewport like `svg`, sized by the `use`.
        let width = size
            .0
            .or_else(|| node.attribute("width").and_then(values::length));
        let height = size
            .1
            .or_else(|| node.attribute("height").and_then(values::length));
        self.viewport(index, &inner, Some((width, height)), &mut items);
        self.wrap(index, &inner, items, out);
    }

    /// The outline of a basic shape or path, in its own coordinates.
    fn shape_path(&self, index: usize, context: &Context) -> Option<Path> {
        let node = self.node(index);
        let length = |name: &str, axis: Axis| context.length_of(node, name, axis, 0.0);
        let mut path = Path::default();
        match node.name.as_str() {
            "path" => return Some(values::path_data(node.attribute("d")?)),
            "rect" => {
                let (x, y) = (length("x", Axis::X), length("y", Axis::Y));
                let (width, height) = (length("width", Axis::X), length("height", Axis::Y));
                if !(width > 0.0 && height > 0.0) {
                    return None;
                }
                let rx = node
                    .attribute("rx")
                    .and_then(values::length)
                    .map(|value| context.resolve(value, Axis::X, context.style.font_size));
                let ry = node
                    .attribute("ry")
                    .and_then(values::length)
                    .map(|value| context.resolve(value, Axis::Y, context.style.font_size));
                let (rx, ry) = match (
                    rx.filter(|value| *value > 0.0),
                    ry.filter(|value| *value > 0.0),
                ) {
                    (Some(rx), Some(ry)) => (rx, ry),
                    (Some(rx), None) => (rx, rx),
                    (None, Some(ry)) => (ry, ry),
                    (None, None) => (0.0, 0.0),
                };
                let rx = rx.min(width / 2.0);
                let ry = ry.min(height / 2.0);
                if rx > 0.0 && ry > 0.0 {
                    let arc = |path: &mut Path, from: Point, to: Point| {
                        super::geom::arc_to(path, from, rx, ry, 0.0, false, true, to);
                    };
                    path.move_to(Point::new(x + rx, y));
                    path.line_to(Point::new(x + width - rx, y));
                    arc(
                        &mut path,
                        Point::new(x + width - rx, y),
                        Point::new(x + width, y + ry),
                    );
                    path.line_to(Point::new(x + width, y + height - ry));
                    arc(
                        &mut path,
                        Point::new(x + width, y + height - ry),
                        Point::new(x + width - rx, y + height),
                    );
                    path.line_to(Point::new(x + rx, y + height));
                    arc(
                        &mut path,
                        Point::new(x + rx, y + height),
                        Point::new(x, y + height - ry),
                    );
                    path.line_to(Point::new(x, y + ry));
                    arc(&mut path, Point::new(x, y + ry), Point::new(x + rx, y));
                    path.close();
                } else {
                    path.move_to(Point::new(x, y));
                    path.line_to(Point::new(x + width, y));
                    path.line_to(Point::new(x + width, y + height));
                    path.line_to(Point::new(x, y + height));
                    path.close();
                }
            }
            "circle" => {
                let radius = context.length_of(node, "r", Axis::Diagonal, 0.0);
                if radius.is_nan() || radius <= 0.0 {
                    return None;
                }
                let center = Point::new(length("cx", Axis::X), length("cy", Axis::Y));
                return Some(Path::ellipse(center, radius, radius));
            }
            "ellipse" => {
                let rx = node
                    .attribute("rx")
                    .and_then(values::length)
                    .map(|value| context.resolve(value, Axis::X, context.style.font_size))
                    .filter(|value| *value >= 0.0);
                let ry = node
                    .attribute("ry")
                    .and_then(values::length)
                    .map(|value| context.resolve(value, Axis::Y, context.style.font_size))
                    .filter(|value| *value >= 0.0);
                // SVG 2: a missing (or negative) radius takes the other's.
                let (rx, ry) = match (rx, ry) {
                    (Some(rx), Some(ry)) => (rx, ry),
                    (Some(rx), None) => (rx, rx),
                    (None, Some(ry)) => (ry, ry),
                    (None, None) => return None,
                };
                if !(rx > 0.0 && ry > 0.0) {
                    return None;
                }
                let center = Point::new(length("cx", Axis::X), length("cy", Axis::Y));
                return Some(Path::ellipse(center, rx, ry));
            }
            "line" => {
                path.move_to(Point::new(length("x1", Axis::X), length("y1", Axis::Y)));
                path.line_to(Point::new(length("x2", Axis::X), length("y2", Axis::Y)));
            }
            "polyline" | "polygon" => {
                let numbers = values::numbers(node.attribute("points")?);
                let mut pairs = numbers.chunks_exact(2);
                let first = pairs.next()?;
                path.move_to(Point::new(first[0], first[1]));
                for pair in pairs {
                    path.line_to(Point::new(pair[0], pair[1]));
                }
                if node.name == "polygon" {
                    path.close();
                }
            }
            _ => return None,
        }
        Some(path)
    }

    fn shape(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        let Some(path) = self.shape_path(index, context) else {
            return;
        };
        if path.is_empty() || !context.style.visible {
            return;
        }
        let style = &context.style;
        let mut bounds = None;
        let mut fill_item = None;
        if style.fill != PaintSpec::None {
            let local = *bounds.get_or_insert_with(|| path.bounds());
            if let Some(paint) = self.paint(&style.fill, style.fill_opacity, local, context) {
                let polygons = polygons_of(path.flatten(&context.transform, TOLERANCE));
                let edges = Edges::from_polygons(&polygons);
                if !edges.is_empty() {
                    fill_item = Some(Item::Fill(Fill {
                        edges,
                        rule: style.fill_rule,
                        paint,
                    }));
                }
            }
        }
        let mut stroke_item = None;
        if style.stroke != PaintSpec::None && style.stroke_width > 0.0 {
            let local = *bounds.get_or_insert_with(|| path.bounds());
            if let Some(paint) = self.paint(&style.stroke, style.stroke_opacity, local, context) {
                let scale = context.transform.max_scale().max(1e-9);
                let tolerance = TOLERANCE / scale;
                let lines = path.flatten(&Transform::IDENTITY, tolerance);
                let stroke_style = StrokeStyle {
                    width: style.stroke_width,
                    cap: style.cap,
                    join: style.join,
                    miter_limit: style.miter_limit,
                    dashes: style.dashes.clone().unwrap_or_default(),
                    dash_offset: style.dash_offset,
                };
                let mut polygons = stroke(&lines, &stroke_style, tolerance);
                for polygon in &mut polygons {
                    for point in polygon.iter_mut() {
                        *point = context.transform.apply(*point);
                    }
                }
                let edges = Edges::from_polygons(&polygons);
                if !edges.is_empty() {
                    stroke_item = Some(Item::Fill(Fill {
                        edges,
                        rule: FillRule::NonZero,
                        paint,
                    }));
                }
            }
        }
        let (first, second) = if style.stroke_first {
            (stroke_item, fill_item)
        } else {
            (fill_item, stroke_item)
        };
        out.extend(first);
        out.extend(second);
    }

    /// A paint in device space, `None` when nothing is to be drawn.
    fn paint(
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
            PaintSpec::Url(reference, fallback) => {
                let target = self.document.reference(reference);
                let fallback_paint = |builder: &mut Self| {
                    fallback
                        .as_ref()
                        .and_then(|fallback| builder.paint(fallback, opacity, bounds, context))
                };
                let Some(target) = target else {
                    return fallback_paint(self);
                };
                match self.node(target).name.as_str() {
                    "linearGradient" | "radialGradient" => {
                        match self.gradient(target, opacity, bounds, context) {
                            Some(paint) => Some(paint),
                            None => fallback_paint(self),
                        }
                    }
                    "pattern" => {
                        self.notes.patterns += 1;
                        fallback_paint(self)
                    }
                    _ => fallback_paint(self),
                }
            }
        }
    }

    /// A stop's colour. `currentColor` is the `color` of the stop or its
    /// ancestors (the gradient's, not the painted element's), and
    /// `inherit` looks to the parent's `stop-color`.
    fn stop_color(&self, index: usize) -> Color {
        let mut current = Some(index);
        while let Some(at) = current {
            let node = self.node(at);
            match node.property("stop-color") {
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
    fn inherited_color(&self, index: usize) -> Color {
        let mut current = Some(index);
        while let Some(at) = current {
            let node = self.node(at);
            if let Some(color) = node
                .property("color")
                .filter(|value| *value != "inherit")
                .and_then(values::color)
            {
                return color;
            }
            current = node.parent;
        }
        Color::BLACK
    }

    /// The gradient's chain of `href` templates, itself first.
    fn template_chain(&self, index: usize) -> Vec<usize> {
        let mut chain = vec![index];
        let mut current = index;
        while chain.len() < 16 {
            let Some(next) = self
                .node(current)
                .href()
                .and_then(|href| self.document.reference(href))
            else {
                break;
            };
            if chain.contains(&next) || !self.node(next).name.ends_with("Gradient") {
                break;
            }
            chain.push(next);
            current = next;
        }
        chain
    }

    fn gradient(
        &mut self,
        index: usize,
        opacity: f32,
        bounds: Rect,
        context: &Context,
    ) -> Option<Paint> {
        let chain = self.template_chain(index);
        let kind = self.node(index).name.as_str();
        // A template of the other kind lends only what both kinds have.
        let shared =
            |name: &str| matches!(name, "gradientUnits" | "gradientTransform" | "spreadMethod");
        let attribute = |name: &str| -> Option<&str> {
            chain
                .iter()
                .filter(|link| self.node(**link).name == kind || shared(name))
                .find_map(|link| self.node(*link).attribute(name))
        };
        let user_space = attribute("gradientUnits") == Some("userSpaceOnUse");
        let stops_owner = chain.iter().copied().find(|link| {
            self.node(*link)
                .children
                .iter()
                .any(|child| self.node(*child).name == "stop")
        })?;
        let mut stops: Vec<Stop> = Vec::new();
        for child in &self.node(stops_owner).children {
            let stop = self.node(*child);
            if stop.name != "stop" {
                continue;
            }
            let offset = stop.attribute("offset").and_then(fraction).unwrap_or(0.0);
            let offset = stops.last().map_or(offset, |last| offset.max(last.offset));
            let mut color = self.stop_color(*child);
            let stop_opacity = stop
                .property("stop-opacity")
                .and_then(fraction)
                .unwrap_or(1.0);
            color.alpha *= stop_opacity;
            stops.push(Stop { offset, color });
        }
        if stops.is_empty() {
            return None;
        }
        if stops.len() == 1 {
            return Some(Paint::Solid(premultiply(stops[0].color, opacity)));
        }
        let base = if user_space {
            Transform::IDENTITY
        } else {
            if !(bounds.width() > 0.0 && bounds.height() > 0.0) {
                return None;
            }
            Transform::translate(bounds.left, bounds.top)
                .then(&Transform::scale(bounds.width(), bounds.height()))
        };
        // A transform that cannot be inverted is ignored (resvg's rule).
        let own_transform = attribute("gradientTransform")
            .and_then(values::transform_list)
            .filter(|transform| transform.determinant().abs() > 1e-12)
            .unwrap_or(Transform::IDENTITY);
        let to_device = context.transform.then(&base).then(&own_transform);
        let inverse = to_device.invert()?;
        let coordinate = |name: &str, axis: Axis, default: f64| -> f64 {
            match attribute(name).and_then(values::length) {
                Some(length) if !user_space => match length.unit {
                    Unit::Percent => length.value / 100.0,
                    _ => length.value,
                },
                Some(length) => context.resolve(length, axis, context.style.font_size),
                None if user_space => {
                    let (width, height) = context.viewport;
                    let base = match axis {
                        Axis::X => width,
                        Axis::Y => height,
                        Axis::Diagonal => ((width * width + height * height) / 2.0).sqrt(),
                    };
                    default * base
                }
                None => default,
            }
        };
        let spread = match attribute("spreadMethod") {
            Some("reflect") => Spread::Reflect,
            Some("repeat") => Spread::Repeat,
            _ => Spread::Pad,
        };
        let shape = if self.node(index).name == "linearGradient" {
            Shape::Linear {
                start: Point::new(
                    coordinate("x1", Axis::X, 0.0),
                    coordinate("y1", Axis::Y, 0.0),
                ),
                end: Point::new(
                    coordinate("x2", Axis::X, 1.0),
                    coordinate("y2", Axis::Y, 0.0),
                ),
            }
        } else {
            let center = Point::new(
                coordinate("cx", Axis::X, 0.5),
                coordinate("cy", Axis::Y, 0.5),
            );
            let radius = coordinate("r", Axis::Diagonal, 0.5);
            if radius.is_nan() || radius <= 0.0 {
                // A zero radius paints with the last stop.
                let last = stops[stops.len() - 1];
                return Some(Paint::Solid(premultiply(last.color, opacity)));
            }
            let focal = Point::new(
                if attribute("fx").is_some() {
                    coordinate("fx", Axis::X, 0.5)
                } else {
                    center.x
                },
                if attribute("fy").is_some() {
                    coordinate("fy", Axis::Y, 0.5)
                } else {
                    center.y
                },
            );
            Shape::Radial {
                center,
                radius,
                focal,
            }
        };
        Some(Paint::Gradient(Gradient::new(
            inverse, shape, spread, &stops, opacity,
        )))
    }

    /// The element's bounds in its own coordinates (for `objectBoundingBox`).
    fn object_bounds(
        &self,
        index: usize,
        context: &Context,
        transform: &Transform,
        depth: usize,
    ) -> Rect {
        let node = self.node(index);
        if depth > MAX_DEPTH || node.property("display") == Some("none") {
            return Rect::EMPTY;
        }
        match node.name.as_str() {
            "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => {
                let Some(path) = self.shape_path(index, context) else {
                    return Rect::EMPTY;
                };
                let mut bounds = Rect::EMPTY;
                let scale = transform.max_scale().max(1e-9);
                for line in path.flatten(transform, 0.01 * scale.min(1.0)) {
                    for point in line.points {
                        bounds.include(point);
                    }
                }
                bounds
            }
            "g" | "a" | "switch" | "svg" | "symbol" => {
                let mut bounds = Rect::EMPTY;
                for child in &node.children {
                    let child_transform =
                        transform.then(&transform_of(self.node(*child), context, Point::default()));
                    bounds = bounds.union(&self.object_bounds(
                        *child,
                        context,
                        &child_transform,
                        depth + 1,
                    ));
                }
                bounds
            }
            "use" => {
                let Some(target) = node.href().and_then(|href| self.document.reference(href))
                else {
                    return Rect::EMPTY;
                };
                let x = context.length_of(node, "x", Axis::X, 0.0);
                let y = context.length_of(node, "y", Axis::Y, 0.0);
                let placed = transform
                    .then(&Transform::translate(x, y))
                    .then(&transform_of(self.node(target), context, Point::default()));
                self.object_bounds(target, context, &placed, depth + 1)
            }
            "image" => {
                let x = context.length_of(node, "x", Axis::X, 0.0);
                let y = context.length_of(node, "y", Axis::Y, 0.0);
                let width = context.length_of(node, "width", Axis::X, 0.0);
                let height = context.length_of(node, "height", Axis::Y, 0.0);
                Rect::new(x, y, width, height).transformed(transform)
            }
            _ => Rect::EMPTY,
        }
    }

    /// The clip `clip_index` makes for `element`, drawn in `context`.
    fn clip(
        &mut self,
        clip_index: usize,
        element: usize,
        context: &Context,
        depth: usize,
    ) -> Option<Rc<Clip>> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.active_clips.push(clip_index);
        let clip = self.build_clip(clip_index, element, context, depth);
        self.active_clips.pop();
        clip
    }

    fn build_clip(
        &mut self,
        clip_index: usize,
        element: usize,
        context: &Context,
        depth: usize,
    ) -> Option<Rc<Clip>> {
        let clip_node = self.node(clip_index);
        let mut base = context
            .transform
            .then(&transform_of(clip_node, context, Point::default()));
        if clip_node.attribute("clipPathUnits") == Some("objectBoundingBox") {
            let bounds = self.object_bounds(element, context, &Transform::IDENTITY, 0);
            if !(bounds.width() > 0.0 && bounds.height() > 0.0) {
                return Some(Rc::new(Clip {
                    shapes: Vec::new(),
                    clip: None,
                }));
            }
            base = base
                .then(&Transform::translate(bounds.left, bounds.top))
                .then(&Transform::scale(bounds.width(), bounds.height()));
        }
        // A clip path inherits from its own ancestors, not the element's.
        let clip_style = self.ancestry_style(clip_index, context);
        let mut shapes = Vec::new();
        let children = clip_node.children.clone();
        for child in children {
            let mut child_index = child;
            let mut child_transform =
                base.then(&transform_of(self.node(child), context, Point::default()));
            let mut style = compute_style(self.node(child), &clip_style, context);
            // A `use` in a clip path points straight at a shape.
            if self.node(child).name == "use" {
                let node = self.node(child);
                let Some(target) = node.href().and_then(|href| self.document.reference(href))
                else {
                    continue;
                };
                let x = context.length_of(node, "x", Axis::X, 0.0);
                let y = context.length_of(node, "y", Axis::Y, 0.0);
                child_transform = child_transform
                    .then(&Transform::translate(x, y))
                    .then(&transform_of(self.node(target), context, Point::default()));
                child_index = target;
                style = compute_style(self.node(target), &style, context);
            }
            let node = self.node(child_index);
            if node.property("display") == Some("none") || !conditions_pass(node) {
                continue;
            }
            if node.name == "text" {
                self.notes.text += 1;
                continue;
            }
            if !style.visible {
                continue;
            }
            let shape_context = Context {
                transform: child_transform,
                viewport: context.viewport,
                style: style.clone(),
            };
            let Some(path) = self.shape_path(child_index, &shape_context) else {
                continue;
            };
            // A shape in the clip path may be clipped itself.
            let mut own_clip = None;
            if let Some(reference) = self
                .node(child)
                .property("clip-path")
                .filter(|value| *value != "none")
                && let Some(target) = self.document.reference(reference)
                && self.node(target).name == "clipPath"
                && !self.active_clips.contains(&target)
            {
                let child_context = Context {
                    transform: base,
                    viewport: context.viewport,
                    style: style.clone(),
                };
                own_clip = Some(self.clip(target, child, &child_context, depth + 1)?);
            }
            let polygons = polygons_of(path.flatten(&child_transform, TOLERANCE));
            shapes.push(ClipShape {
                edges: Edges::from_polygons(&polygons),
                rule: style.clip_rule,
                clip: own_clip,
            });
        }
        let mut outer = None;
        if let Some(reference) = self
            .node(clip_index)
            .property("clip-path")
            .filter(|value| *value != "none")
            && let Some(target) = self.document.reference(reference)
            && self.node(target).name == "clipPath"
            && !self.active_clips.contains(&target)
        {
            outer = Some(self.clip(target, element, context, depth + 1)?);
        }
        Some(Rc::new(Clip {
            shapes,
            clip: outer,
        }))
    }

    /// The style an element inherits from its ancestors in the document
    /// (for clip paths, masks, and the like, drawn away from where they
    /// are written), its own properties applied.
    fn ancestry_style(&self, index: usize, context: &Context) -> Style {
        let mut chain = Vec::new();
        let mut current = Some(index);
        while let Some(at) = current {
            chain.push(at);
            current = self.node(at).parent;
        }
        let mut style = Style::default();
        for at in chain.into_iter().rev() {
            style = compute_style(self.node(at), &style, context);
        }
        style
    }

    fn mask(
        &mut self,
        mask_index: usize,
        element: usize,
        context: &Context,
        depth: usize,
    ) -> Option<Rc<Mask>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mask_node = self.node(mask_index);
        let user_units = mask_node.attribute("maskUnits") == Some("userSpaceOnUse");
        let content_box = mask_node.attribute("maskContentUnits") == Some("objectBoundingBox");
        let bounds = if !user_units || content_box {
            self.object_bounds(element, context, &Transform::IDENTITY, 0)
        } else {
            Rect::EMPTY
        };
        let region = if user_units {
            let x = context.length_of(mask_node, "x", Axis::X, -0.1 * context.viewport.0);
            let y = context.length_of(mask_node, "y", Axis::Y, -0.1 * context.viewport.1);
            let width = context.length_of(mask_node, "width", Axis::X, 1.2 * context.viewport.0);
            let height = context.length_of(mask_node, "height", Axis::Y, 1.2 * context.viewport.1);
            Rect::new(x, y, width, height)
        } else {
            if !(bounds.width() > 0.0 && bounds.height() > 0.0) {
                return None;
            }
            let part = |name: &str, default: f64| -> f64 {
                match mask_node.attribute(name).and_then(values::length) {
                    Some(length) if length.unit == Unit::Percent => length.value / 100.0,
                    Some(length) => length.value,
                    None => default,
                }
            };
            Rect::new(
                bounds.left + part("x", -0.1) * bounds.width(),
                bounds.top + part("y", -0.1) * bounds.height(),
                part("width", 1.2) * bounds.width(),
                part("height", 1.2) * bounds.height(),
            )
        };
        if region.is_empty() {
            return None;
        }
        let mut path = Path::default();
        let corners = region.corners();
        path.move_to(corners[0]);
        for corner in &corners[1..] {
            path.line_to(*corner);
        }
        path.close();
        let region_edges =
            Edges::from_polygons(&polygons_of(path.flatten(&context.transform, TOLERANCE)));
        let mut content_transform = context.transform;
        if content_box {
            if !(bounds.width() > 0.0 && bounds.height() > 0.0) {
                return None;
            }
            content_transform = content_transform
                .then(&Transform::translate(bounds.left, bounds.top))
                .then(&Transform::scale(bounds.width(), bounds.height()));
        }
        let style = self.ancestry_style(mask_index, context);
        let inner = Context {
            transform: content_transform,
            viewport: context.viewport,
            style,
        };
        let luminance = mask_node.property("mask-type") != Some("alpha");
        let outer_reference = mask_node
            .property("mask")
            .filter(|value| *value != "none")
            .map(str::to_string);
        self.active.push(mask_index);
        let mut items = Vec::new();
        self.children(mask_index, &inner, &mut items);
        let outer = match outer_reference {
            Some(reference) => match self.document.reference(&reference) {
                Some(target)
                    if self.node(target).name == "mask" && !self.active.contains(&target) =>
                {
                    self.mask(target, element, context, depth + 1)
                }
                _ => None,
            },
            None => None,
        };
        self.active.pop();
        Some(Rc::new(Mask {
            items,
            region: region_edges,
            luminance,
            mask: outer,
        }))
    }

    fn image(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        let node = self.node(index);
        if !context.style.visible {
            return;
        }
        let Some(href) = node.href().map(str::trim) else {
            return;
        };
        let Some(data) = href.strip_prefix("data:") else {
            self.notes.external_images += 1;
            return;
        };
        let Some((header, payload)) = data.split_once(',') else {
            self.notes.unreadable_images += 1;
            return;
        };
        let mut bytes = Vec::new();
        if header.ends_with(";base64") {
            let compact: String = payload
                .chars()
                .filter(|ch| !ch.is_ascii_whitespace())
                .collect();
            if crate::io::base64::decode(&compact, &mut bytes).is_none() {
                self.notes.unreadable_images += 1;
                return;
            }
        } else {
            bytes = percent_decode(payload);
        }
        if header.starts_with("image/svg") {
            *self
                .notes
                .skipped
                .entry("image (SVG)".to_string())
                .or_default() += 1;
            return;
        }
        let Some(image) = (self.decode)(&bytes) else {
            self.notes.unreadable_images += 1;
            return;
        };
        let image = to_rgba(image);
        let node = self.node(index);
        let x = context.length_of(node, "x", Axis::X, 0.0);
        let y = context.length_of(node, "y", Axis::Y, 0.0);
        let (image_width, image_height) = (f64::from(image.width), f64::from(image.height));
        // A missing size is the picture's own (SVG 2), or kept in proportion.
        let width_attribute = node
            .attribute("width")
            .and_then(values::length)
            .filter(|length| length.value > 0.0);
        let height_attribute = node
            .attribute("height")
            .and_then(values::length)
            .filter(|length| length.value > 0.0);
        let font = context.style.font_size;
        let (width, height) = match (width_attribute, height_attribute) {
            (Some(width), Some(height)) => (
                context.resolve(width, Axis::X, font),
                context.resolve(height, Axis::Y, font),
            ),
            (Some(width), None) => {
                let width = context.resolve(width, Axis::X, font);
                (width, width * image_height / image_width)
            }
            (None, Some(height)) => {
                let height = context.resolve(height, Axis::Y, font);
                (height * image_width / image_height, height)
            }
            (None, None) => (image_width, image_height),
        };
        if !(width > 0.0 && height > 0.0) {
            return;
        }
        let aspect = node.attribute("preserveAspectRatio");
        let fit = view_box_transform(
            Rect::new(0.0, 0.0, image_width, image_height),
            aspect,
            width,
            height,
        );
        let to_device = context
            .transform
            .then(&Transform::translate(x, y))
            .then(&fit);
        let Some(inverse) = to_device.invert() else {
            return;
        };
        // Drawn where the picture and its viewport overlap.
        let picture_rect = Rect::new(0.0, 0.0, image_width, image_height).transformed(&fit);
        let viewport = Rect::new(0.0, 0.0, width, height).intersect(&picture_rect);
        if viewport.is_empty() {
            return;
        }
        let mut path = Path::default();
        let corners = Rect::new(
            x + viewport.left,
            y + viewport.top,
            viewport.width(),
            viewport.height(),
        )
        .corners();
        path.move_to(corners[0]);
        for corner in &corners[1..] {
            path.line_to(*corner);
        }
        path.close();
        let area = Edges::from_polygons(&polygons_of(path.flatten(&context.transform, TOLERANCE)));
        out.push(Item::Picture(Picture {
            image: Rc::new(image),
            inverse,
            area,
            opacity: 1.0,
            smooth: context.style.smooth_images,
        }));
    }
}

fn is_drawable(name: &str) -> bool {
    matches!(
        name,
        "g" | "a"
            | "switch"
            | "svg"
            | "use"
            | "path"
            | "rect"
            | "circle"
            | "ellipse"
            | "line"
            | "polyline"
            | "polygon"
            | "image"
            | "text"
    )
}

/// Multiplies a paint's alpha by `opacity`.
fn fade(paint: &mut Paint, opacity: f32) {
    match paint {
        Paint::Solid(color) => {
            for channel in color.iter_mut() {
                *channel *= opacity;
            }
        }
        Paint::Gradient(gradient) => {
            for entry in gradient.table.iter_mut() {
                for channel in entry.iter_mut() {
                    *channel *= opacity;
                }
            }
        }
    }
}

/// The bounds a clip can show: its shapes', within its own clip's.
pub fn clip_bounds(clip: &Clip) -> Rect {
    let mut bounds = Rect::EMPTY;
    for shape in &clip.shapes {
        let mut shape_bounds = edges_rect(&shape.edges);
        if let Some(own) = &shape.clip {
            shape_bounds = shape_bounds.intersect(&clip_bounds(own));
        }
        bounds = bounds.union(&shape_bounds);
    }
    if let Some(outer) = &clip.clip {
        bounds = bounds.intersect(&clip_bounds(outer));
    }
    bounds
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(value) = u8::from_str_radix(
                std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("zz"),
                16,
            )
        {
            out.push(value);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
}

/// Any image as straight RGBA.
fn to_rgba(image: Image) -> Image {
    use crate::image::ColorType;
    if image.color == ColorType::Rgba {
        return image;
    }
    let pixel_count = image.width as usize * image.height as usize;
    let mut pixels = Vec::with_capacity(pixel_count * 4);
    let channels = image.color.channels();
    for pixel in image.pixels.chunks_exact(channels) {
        match image.color {
            ColorType::Gray => pixels.extend_from_slice(&[pixel[0], pixel[0], pixel[0], 255]),
            ColorType::GrayAlpha => {
                pixels.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]])
            }
            ColorType::Rgb => pixels.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]),
            ColorType::Rgba => pixels.extend_from_slice(pixel),
        }
    }
    Image {
        width: image.width,
        height: image.height,
        color: ColorType::Rgba,
        pixels,
    }
}
