//! The document walked into a display list in device pixels: fills (a
//! shape's interior or its stroke, as edges with a paint), pictures, and
//! groups that composite their contents with an opacity, a clip, or a
//! mask. Styles are computed and inherited, references (`use`, paints,
//! clips, masks) resolved, and every coordinate mapped, here; drawing the
//! list is `compose`'s.

use std::collections::BTreeMap;
use std::rc::Rc;

use super::blend::Blend;
use super::document::{Document, Node};
use super::geom::{Path, Point, Rect, Transform};
use super::paint::{Gradient, Paint, Pattern, Ramp, Spread, Stop, premultiply, ramp_table};
use super::raster::FillRule;
use super::shape::Shape;
use super::stroke::{LineCap, LineJoin, StrokeStyle};
use super::values::{self, Color, Length, Unit};
use crate::image::Image;

/// The deepest `use` and reference nesting followed.
const MAX_DEPTH: usize = 32;

pub enum Item {
    Fill(Fill),
    Picture(Picture),
    Group(Group),
}

pub struct Fill {
    pub shape: Shape,
    pub rule: FillRule,
    pub paint: Paint,
}

pub struct Picture {
    /// Straight RGBA, eight bits a channel.
    pub image: Rc<Image>,
    /// From device pixels to the picture's pixels.
    pub inverse: Transform,
    /// Where the picture is drawn: its rectangle, mapped.
    pub area: Shape,
    pub opacity: f32,
    pub smooth: bool,
}

pub struct Group {
    pub items: Vec<Item>,
    pub opacity: f32,
    /// How the group's colours combine with what is beneath it.
    pub blend: Blend,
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
    pub shape: Shape,
    pub rule: FillRule,
    pub clip: Option<Rc<Clip>>,
}

pub struct Mask {
    pub items: Vec<Item>,
    /// The mask's region: nothing outside it shows.
    pub region: Shape,
    pub luminance: bool,
    pub mask: Option<Rc<Mask>>,
}

impl Item {
    pub fn bounds(&self) -> Rect {
        match self {
            Item::Fill(fill) => fill.shape.bounds,
            Item::Picture(picture) => picture.area.bounds,
            Item::Group(group) => group.bounds,
        }
    }

    /// The bounds of what the item draws, exactly (its shapes flattened).
    pub fn exact_bounds(&self) -> Rect {
        match self {
            Item::Fill(fill) => fill.shape.exact_bounds(),
            Item::Picture(picture) => picture.area.exact_bounds(),
            Item::Group(group) => {
                let mut bounds = Rect::EMPTY;
                for item in &group.items {
                    bounds = bounds.union(&item.exact_bounds());
                }
                bounds.intersect(&group.bounds)
            }
        }
    }
}

/// What the drawing left out, for the conversion's report.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Notes {
    pub text: usize,
    pub filters: usize,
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
    /// The fill or stroke of the element a marker or `use` draws for.
    ContextFill,
    ContextStroke,
}

/// What a shape draws, in the order `paint-order` gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    Fill,
    Stroke,
    Markers,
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
    smooth_images: bool,
    paint_order: [Layer; 3],
    /// The markers at a path's start, middle vertices, and end.
    markers: [Option<String>; 3],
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
            smooth_images: true,
            paint_order: [Layer::Fill, Layer::Stroke, Layer::Markers],
            markers: [None, None, None],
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
    sources: Sources<'d>,
    notes: Notes,
    /// Elements being instantiated by `use`, and the masks being built,
    /// to stop a cycle.
    active: Vec<usize>,
    /// The clip paths being built: a reference back to one is dropped.
    active_clips: Vec<usize>,
    /// The fill and stroke a marker's or `use`'s `context-fill` and
    /// `context-stroke` take, innermost last.
    context_paints: Vec<(Option<Paint>, Option<Paint>)>,
    /// Gradient colour tables made so far, by gradient and opacity.
    tables: std::collections::HashMap<(usize, u32), Rc<[super::paint::Rgba; 256]>>,
}

/// What a drawing may draw on besides its own text: a decoder for raster
/// pictures, the folder pictures named by file come from (none: they are
/// not loaded), and how deep in pictures within pictures it is.
#[derive(Clone, Copy)]
pub struct Sources<'a> {
    pub decode: Decoder<'a>,
    pub base: Option<&'a std::path::Path>,
    pub depth: usize,
}

/// The deepest an SVG picture inside an SVG is drawn.
const MAX_PICTURE_DEPTH: usize = 4;

/// Builds the scene, the root drawn `width` pixels across when given
/// (the height following its aspect), at its own size otherwise.
pub fn build(
    document: &Document,
    width: Option<u32>,
    sources: Sources<'_>,
) -> Result<Scene, SceneError> {
    let (natural_width, natural_height) = natural_size(document, sources)?;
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
    let mut notes = Notes::default();
    let items = root_items(document, sources, scale, &mut notes);
    Ok(Scene {
        width: out_width as u32,
        height: out_height as u32,
        items,
        notes,
    })
}

/// The root's size in user units. A missing or percentage size takes the
/// view box's (resvg and the browsers' rule for a standalone file); with
/// neither, the drawing's own extent from the origin, measured by drawing
/// it once at scale 1.
fn natural_size(document: &Document, sources: Sources<'_>) -> Result<(f64, f64), SceneError> {
    let root = &document.nodes[document.root];
    let view_box = view_box(root);
    let initial = Context {
        transform: Transform::IDENTITY,
        viewport: (100.0, 100.0),
        style: Style::default(),
    };
    let size_of = |name: &str, fallback: f64| -> f64 {
        match root.attribute(name).and_then(values::length) {
            Some(length) if length.unit == Unit::Percent => fallback * length.value / 100.0,
            Some(length) => initial.resolve(length, Axis::X, 16.0),
            None => fallback,
        }
    };
    let sized = root.attribute("width").is_some() || root.attribute("height").is_some();
    let extent = if view_box.is_none() && !sized {
        let mut measure = Builder::new(document, sources);
        let context = Context {
            style: compute_style(root, &initial.style, &initial),
            ..initial.clone()
        };
        let mut items = Vec::new();
        measure.children(document.root, &context, &mut items);
        let mut bounds = Rect::EMPTY;
        for item in &items {
            bounds = bounds.union(&item.exact_bounds());
        }
        if bounds.is_empty() || bounds.right <= 0.0 || bounds.bottom <= 0.0 {
            (100.0, 100.0)
        } else {
            (bounds.right.ceil(), bounds.bottom.ceil())
        }
    } else {
        (100.0, 100.0)
    };
    let width = size_of("width", view_box.map_or(extent.0, |rect| rect.width()));
    let height = size_of("height", view_box.map_or(extent.1, |rect| rect.height()));
    if width.is_nan()
        || height.is_nan()
        || width <= 0.0
        || height <= 0.0
        || !width.is_finite()
        || !height.is_finite()
    {
        return Err(SceneError::Size(format!(
            "the SVG's size is {width} by {height}"
        )));
    }
    Ok((width, height))
}

/// The root drawn as items, `placement` mapping its viewport (its natural
/// size, from the origin) to device pixels.
fn root_items(
    document: &Document,
    sources: Sources<'_>,
    placement: Transform,
    notes: &mut Notes,
) -> Vec<Item> {
    let root = &document.nodes[document.root];
    let Ok((natural_width, natural_height)) = natural_size(document, sources) else {
        return Vec::new();
    };
    let view_box = view_box(root);
    let initial = Context {
        transform: Transform::IDENTITY,
        viewport: (100.0, 100.0),
        style: Style::default(),
    };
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
        transform: placement.then(&own).then(&mapping),
        viewport,
        style,
    };
    let mut builder = Builder::new(document, sources);
    let mut items = Vec::new();
    // The root's own opacity, clip, and mask apply as on any element.
    if root.property("display") != Some("none") && conditions_pass(root) {
        let mut children = Vec::new();
        builder.children(document.root, &context, &mut children);
        builder.wrap(document.root, &context, children, &mut items);
    }
    merge_notes(notes, builder.notes);
    items
}

fn merge_notes(into: &mut Notes, from: Notes) {
    into.text += from.text;
    into.filters += from.filters;
    into.external_images += from.external_images;
    into.unreadable_images += from.unreadable_images;
    for (name, count) in from.skipped {
        *into.skipped.entry(name).or_default() += count;
    }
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
    match text {
        "context-fill" => return Some(PaintSpec::ContextFill),
        "context-stroke" => return Some(PaintSpec::ContextStroke),
        _ => {}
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
        // A negative width draws no stroke (resvg's reading).
        let width = context.resolve(value, Axis::Diagonal, style.font_size);
        style.stroke_width = width.max(0.0);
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
        // The layers named, in order, then the rest in the usual order;
        // anything else (or a repeat) is the usual order.
        let mut order = Vec::new();
        let mut valid = value != "normal";
        for word in value.split_whitespace() {
            let layer = match word {
                "fill" => Layer::Fill,
                "stroke" => Layer::Stroke,
                "markers" => Layer::Markers,
                _ => {
                    valid = false;
                    break;
                }
            };
            if order.contains(&layer) {
                valid = false;
                break;
            }
            order.push(layer);
        }
        if valid {
            for layer in [Layer::Fill, Layer::Stroke, Layer::Markers] {
                if !order.contains(&layer) {
                    order.push(layer);
                }
            }
            style.paint_order = [order[0], order[1], order[2]];
        } else {
            style.paint_order = [Layer::Fill, Layer::Stroke, Layer::Markers];
        }
    }
    // `marker` (CSS only) sets all three.
    if let Some(value) = node.css_property("marker") {
        let reference = (value != "none" && value != "inherit").then(|| value.to_string());
        style.markers = [reference.clone(), reference.clone(), reference];
    }
    for (slot, name) in ["marker-start", "marker-mid", "marker-end"]
        .iter()
        .enumerate()
    {
        if let Some(value) = own(name) {
            style.markers[slot] = (value != "none").then(|| value.to_string());
        }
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

/// A paint server's own transform about its `transform-origin`: in the
/// viewport's units, or the bounding box's (a unit square) when its
/// coordinates are fractions of the element's box.
fn about_origin(
    transform: Transform,
    origin: Option<&str>,
    context: &Context,
    unit_box: bool,
) -> Transform {
    let Some(origin) = origin else {
        return transform;
    };
    let space = Context {
        transform: Transform::IDENTITY,
        viewport: if unit_box {
            (1.0, 1.0)
        } else {
            context.viewport
        },
        style: context.style.clone(),
    };
    let point = transform_origin(origin, &space);
    Transform::translate(point.x, point.y)
        .then(&transform)
        .then(&Transform::translate(-point.x, -point.y))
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

impl<'d> Builder<'d> {
    fn new(document: &'d Document, sources: Sources<'d>) -> Builder<'d> {
        Builder {
            document,
            sources,
            notes: Notes::default(),
            active: Vec::new(),
            active_clips: Vec::new(),
            context_paints: Vec::new(),
            tables: std::collections::HashMap::new(),
        }
    }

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
        let blend = self
            .node(index)
            .css_property("mix-blend-mode")
            .and_then(Blend::parse)
            .unwrap_or_default();
        // An isolated group is its own layer even with nothing else to do:
        // what it holds blends with it, not with what is beneath.
        let isolate = self.node(index).css_property("isolation") == Some("isolate");
        let plain = blend == Blend::Normal && !isolate;
        if opacity >= 1.0 && clip.is_none() && mask.is_none() && plain {
            out.extend(items);
            return;
        }
        // One fill needs no layer: its paint takes the opacity.
        if clip.is_none()
            && mask.is_none()
            && plain
            && items.len() == 1
            && matches!(items[0], Item::Fill(_))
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
            bounds = bounds.intersect(&mask.region.bounds);
        }
        if bounds.is_empty() {
            return;
        }
        out.push(Item::Group(Group {
            items,
            opacity,
            blend,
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
        let clip = Rc::new(Clip {
            shapes: vec![ClipShape {
                shape: Shape::rect(Rect::new(x, y, width, height), &context.transform),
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
            blend: Blend::Normal,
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
        // What the `use` instantiates may paint with its fill and stroke.
        let local = self.object_bounds(index, context, &Transform::IDENTITY, 0);
        let fill = self.paint(&context.style.fill.clone(), 1.0, local, context);
        let stroke = self.paint(&context.style.stroke.clone(), 1.0, local, context);
        self.context_paints.push((fill, stroke));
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
        self.context_paints.pop();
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
        let path = Rc::new(path);
        let style = &context.style;
        let mut bounds = None;
        let mut fill_item = None;
        if style.fill != PaintSpec::None {
            let local = *bounds.get_or_insert_with(|| path.bounds());
            if let Some(paint) = self.paint(&style.fill, style.fill_opacity, local, context) {
                fill_item = Some(Item::Fill(Fill {
                    shape: Shape::fill(Rc::clone(&path), context.transform),
                    rule: style.fill_rule,
                    paint,
                }));
            }
        }
        let mut stroke_item = None;
        if style.stroke != PaintSpec::None && style.stroke_width > 0.0 {
            let local = *bounds.get_or_insert_with(|| path.bounds());
            if let Some(paint) = self.paint(&style.stroke, style.stroke_opacity, local, context) {
                let stroke_style = StrokeStyle {
                    width: style.stroke_width,
                    cap: style.cap,
                    join: style.join,
                    miter_limit: style.miter_limit,
                    dashes: style.dashes.clone().unwrap_or_default(),
                    dash_offset: style.dash_offset,
                };
                stroke_item = Some(Item::Fill(Fill {
                    shape: Shape::stroke(
                        Rc::clone(&path),
                        context.transform,
                        Rc::new(stroke_style),
                    ),
                    rule: FillRule::NonZero,
                    paint,
                }));
            }
        }
        let is_marked = matches!(
            self.node(index).name.as_str(),
            "path" | "line" | "polyline" | "polygon"
        ) && style.markers.iter().any(Option::is_some);
        let mut marker_items = Vec::new();
        if is_marked {
            let paints = (
                fill_item.as_ref().and_then(item_paint),
                stroke_item.as_ref().and_then(item_paint),
            );
            self.markers(&path, context, paints, &mut marker_items);
        }
        for layer in context.style.paint_order {
            match layer {
                Layer::Fill => out.extend(fill_item.take()),
                Layer::Stroke => out.extend(stroke_item.take()),
                Layer::Markers => out.append(&mut marker_items),
            }
        }
    }

    /// Draws the markers of `path` at its vertices.
    fn markers(
        &mut self,
        path: &Path,
        context: &Context,
        paints: (Option<Paint>, Option<Paint>),
        out: &mut Vec<Item>,
    ) {
        let vertices = path.vertices();
        if vertices.is_empty() {
            return;
        }
        self.context_paints.push(paints);
        let last = vertices.len() - 1;
        for (position, vertex) in vertices.iter().enumerate() {
            let slot = if position == 0 {
                0
            } else if position == last {
                2
            } else {
                1
            };
            let Some(reference) = context.style.markers[slot].clone() else {
                continue;
            };
            let Some(marker) = self.document.reference(&reference) else {
                continue;
            };
            if self.node(marker).name != "marker" || self.active.contains(&marker) {
                continue;
            }
            self.marker(marker, vertex, slot == 0, context, out);
        }
        self.context_paints.pop();
    }

    /// One marker placed at `vertex`: its view box fitted to its size,
    /// its reference point on the vertex, turned by its `orient`, scaled
    /// by the stroke width unless its units are the user's, and clipped
    /// to its size unless its overflow shows.
    fn marker(
        &mut self,
        index: usize,
        vertex: &super::geom::Vertex,
        is_start: bool,
        context: &Context,
        out: &mut Vec<Item>,
    ) {
        let node = self.node(index);
        let width = context.length_of(node, "markerWidth", Axis::X, 3.0);
        let height = context.length_of(node, "markerHeight", Axis::Y, 3.0);
        if width.is_nan() || height.is_nan() || width <= 0.0 || height <= 0.0 {
            return;
        }
        let scale = if node.attribute("markerUnits") == Some("userSpaceOnUse") {
            1.0
        } else {
            context.style.stroke_width
        };
        if scale <= 0.0 {
            return;
        }
        let orient = node.attribute("orient").unwrap_or("0").trim();
        let bisector = || -> f64 {
            match (vertex.incoming, vertex.outgoing) {
                (Some(incoming), Some(outgoing)) => {
                    let mut turn = outgoing - incoming;
                    while turn > 180.0 {
                        turn -= 360.0;
                    }
                    while turn <= -180.0 {
                        turn += 360.0;
                    }
                    incoming + turn / 2.0
                }
                (Some(direction), None) | (None, Some(direction)) => direction,
                (None, None) => 0.0,
            }
        };
        let angle = match orient {
            "auto" => bisector(),
            "auto-start-reverse" if is_start => bisector() + 180.0,
            "auto-start-reverse" => bisector(),
            other => angle_of(other).unwrap_or(0.0),
        };
        let rect = view_box(node);
        let fit = match rect {
            Some(rect) => {
                view_box_transform(rect, node.attribute("preserveAspectRatio"), width, height)
            }
            None => Transform::IDENTITY,
        };
        let reference_point = |name: &str, axis: Axis| -> f64 {
            let (low, high) = match (rect, axis) {
                (Some(rect), Axis::X) => (rect.left, rect.right),
                (Some(rect), _) => (rect.top, rect.bottom),
                (None, Axis::X) => (0.0, width),
                (None, _) => (0.0, height),
            };
            match node.attribute(name).map(str::trim) {
                Some("left" | "top") => low,
                Some("center") => (low + high) / 2.0,
                Some("right" | "bottom") => high,
                Some(text) => values::length(text).map_or(0.0, |length| {
                    context.resolve(length, axis, context.style.font_size)
                }),
                None => 0.0,
            }
        };
        let anchor = fit.apply(Point::new(
            reference_point("refX", Axis::X),
            reference_point("refY", Axis::Y),
        ));
        let base = context
            .transform
            .then(&Transform::translate(vertex.point.x, vertex.point.y))
            .then(&Transform::rotate(angle))
            .then(&Transform::scale(scale, scale))
            .then(&Transform::translate(-anchor.x, -anchor.y));
        let overflow_visible = matches!(node.property("overflow"), Some("visible" | "auto"));
        let inner = Context {
            transform: base.then(&fit),
            viewport: rect.map_or((width, height), |rect| (rect.width(), rect.height())),
            style: self.ancestry_style(index, context),
        };
        self.active.push(index);
        let mut items = Vec::new();
        self.children(index, &inner, &mut items);
        self.active.pop();
        if items.is_empty() {
            return;
        }
        if overflow_visible {
            out.append(&mut items);
            return;
        }
        let clip = Rc::new(Clip {
            shapes: vec![ClipShape {
                shape: Shape::rect(Rect::new(0.0, 0.0, width, height), &base),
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
            blend: Blend::Normal,
            clip: Some(clip),
            mask: None,
            bounds,
        }));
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
            PaintSpec::ContextFill | PaintSpec::ContextStroke => {
                let (fill, stroke) = self.context_paints.last()?;
                let chosen = if *spec == PaintSpec::ContextFill {
                    fill
                } else {
                    stroke
                };
                let mut paint = chosen.clone()?;
                fade(&mut paint, opacity);
                Some(paint)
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
                    "pattern" if !self.active.contains(&target) => {
                        match self.pattern(target, opacity, bounds, context) {
                            Some(paint) => Some(paint),
                            None => fallback_paint(self),
                        }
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

    /// A pattern: its tile drawn once, at the resolution the tile has on
    /// the device, and repeated by the paint.
    fn pattern(
        &mut self,
        index: usize,
        opacity: f32,
        bounds: Rect,
        context: &Context,
    ) -> Option<Paint> {
        let chain = self.pattern_chain(index);
        let attribute = |name: &str| -> Option<&str> {
            chain
                .iter()
                .find_map(|link| self.node(*link).attribute(name))
        };
        let bounding_units = attribute("patternUnits") != Some("userSpaceOnUse");
        let content_bounding = attribute("patternContentUnits") == Some("objectBoundingBox");
        let has_bounds = bounds.width() > 0.0 && bounds.height() > 0.0;
        if (bounding_units || content_bounding) && !has_bounds {
            return None;
        }
        let part = |name: &str, axis: Axis| -> f64 {
            match attribute(name).and_then(values::length) {
                Some(length) if bounding_units => {
                    let fraction = if length.unit == Unit::Percent {
                        length.value / 100.0
                    } else {
                        length.value
                    };
                    let (origin, size) = match axis {
                        Axis::X => (bounds.left, bounds.width()),
                        _ => (bounds.top, bounds.height()),
                    };
                    if name == "x" || name == "y" {
                        origin + fraction * size
                    } else {
                        fraction * size
                    }
                }
                Some(length) => context.resolve(length, axis, context.style.font_size),
                None if bounding_units && (name == "x" || name == "y") => match axis {
                    Axis::X => bounds.left,
                    _ => bounds.top,
                },
                None => 0.0,
            }
        };
        let tile = Rect::new(
            part("x", Axis::X),
            part("y", Axis::Y),
            part("width", Axis::X),
            part("height", Axis::Y),
        );
        if tile.is_empty() {
            return None;
        }
        let pattern_transform = attribute("patternTransform")
            .and_then(values::transform_list)
            .filter(|transform| transform.determinant().abs() > 1e-12)
            .unwrap_or(Transform::IDENTITY);
        let pattern_transform = about_origin(
            pattern_transform,
            self.node(index).property("transform-origin"),
            context,
            false,
        );
        let to_device = context.transform.then(&pattern_transform);
        // The tile's size in device pixels, capped.
        let scale_x = to_device.a.hypot(to_device.b);
        let scale_y = to_device.c.hypot(to_device.d);
        let mut pixels_wide = (tile.width() * scale_x).ceil().max(1.0);
        let mut pixels_high = (tile.height() * scale_y).ceil().max(1.0);
        let limit = 4096.0;
        if pixels_wide > limit || pixels_high > limit {
            let shrink = limit / pixels_wide.max(pixels_high);
            pixels_wide = (pixels_wide * shrink).ceil();
            pixels_high = (pixels_high * shrink).ceil();
        }
        let to_tile = Transform::scale(pixels_wide / tile.width(), pixels_high / tile.height())
            .then(&Transform::translate(-tile.left, -tile.top));
        let content = match view_box(
            self.node(
                *chain
                    .iter()
                    .find(|link| self.node(**link).attribute("viewBox").is_some())
                    .unwrap_or(&index),
            ),
        ) {
            Some(rect) => Transform::translate(tile.left, tile.top).then(&view_box_transform(
                rect,
                attribute("preserveAspectRatio"),
                tile.width(),
                tile.height(),
            )),
            // The content's origin is the tile's corner, its units the
            // element's box when `patternContentUnits` says so.
            None if content_bounding => Transform::translate(tile.left, tile.top)
                .then(&Transform::scale(bounds.width(), bounds.height())),
            None => Transform::translate(tile.left, tile.top),
        };
        let owner = chain
            .iter()
            .copied()
            .find(|link| !self.node(*link).children.is_empty())
            .unwrap_or(index);
        let inner = Context {
            transform: to_tile.then(&content),
            viewport: context.viewport,
            style: self.ancestry_style(owner, context),
        };
        self.active.push(index);
        let mut items = Vec::new();
        self.children(owner, &inner, &mut items);
        self.active.pop();
        let (width, height) = (pixels_wide as usize, pixels_high as usize);
        let pixels = super::compose::render_items(&items, width, height);
        let inverse = to_device.then(&to_tile.invert()?).invert()?;
        Some(Paint::Pattern(Pattern {
            pixels: Rc::new(pixels),
            width,
            height,
            inverse,
            opacity,
        }))
    }

    /// A pattern's chain of `href` templates, itself first.
    fn pattern_chain(&self, index: usize) -> Vec<usize> {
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
            if chain.contains(&next) || self.node(next).name != "pattern" {
                break;
            }
            chain.push(next);
            current = next;
        }
        chain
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
        let own_transform = about_origin(
            own_transform,
            self.node(index).property("transform-origin"),
            context,
            !user_space,
        );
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
            Ramp::Linear {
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
            Ramp::Radial {
                center,
                radius,
                focal,
            }
        };
        // Every element a gradient paints at one opacity shares its table.
        let table = Rc::clone(
            self.tables
                .entry((index, opacity.to_bits()))
                .or_insert_with(|| ramp_table(&stops, opacity)),
        );
        Some(Paint::Gradient(Gradient::with_table(
            inverse, shape, spread, table,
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
                    transform: base.then(&transform_of(
                        self.node(child),
                        context,
                        Point::default(),
                    )),
                    viewport: context.viewport,
                    style: style.clone(),
                };
                own_clip = Some(self.clip(target, child, &child_context, depth + 1)?);
            }
            shapes.push(ClipShape {
                shape: Shape::fill(Rc::new(path), child_transform),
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
        let region_shape = Shape::rect(region, &context.transform);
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
            region: region_shape,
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
        let bytes = match href.strip_prefix("data:") {
            Some(data) => {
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
                bytes
            }
            None => match self.load(href) {
                Some(bytes) => bytes,
                None => {
                    self.notes.external_images += 1;
                    return;
                }
            },
        };
        if looks_like_svg(&bytes) {
            self.svg_picture(index, &bytes, context, out);
            return;
        }
        let Some(image) = (self.sources.decode)(&bytes) else {
            self.notes.unreadable_images += 1;
            return;
        };
        let image = to_rgba(image);
        let (image_width, image_height) = (f64::from(image.width), f64::from(image.height));
        let Some((x, y, width, height)) =
            self.picture_box(index, context, image_width, image_height)
        else {
            return;
        };
        let node = self.node(index);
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
        let area = Shape::rect(
            Rect::new(
                x + viewport.left,
                y + viewport.top,
                viewport.width(),
                viewport.height(),
            ),
            &context.transform,
        );
        out.push(Item::Picture(Picture {
            image: Rc::new(image),
            inverse,
            area,
            opacity: 1.0,
            smooth: context.style.smooth_images,
        }));
    }

    /// Where a picture goes: x, y, and a size that is the picture's own
    /// when missing (SVG 2), or kept in proportion when one side is given.
    fn picture_box(
        &self,
        index: usize,
        context: &Context,
        natural_width: f64,
        natural_height: f64,
    ) -> Option<(f64, f64, f64, f64)> {
        let node = self.node(index);
        let x = context.length_of(node, "x", Axis::X, 0.0);
        let y = context.length_of(node, "y", Axis::Y, 0.0);
        let given = |name: &str| {
            node.attribute(name)
                .filter(|value| value.trim() != "auto")
                .and_then(values::length)
                .filter(|length| length.value > 0.0)
        };
        let font = context.style.font_size;
        let (width, height) = match (given("width"), given("height")) {
            (Some(width), Some(height)) => (
                context.resolve(width, Axis::X, font),
                context.resolve(height, Axis::Y, font),
            ),
            (Some(width), None) => {
                let width = context.resolve(width, Axis::X, font);
                (width, width * natural_height / natural_width)
            }
            (None, Some(height)) => {
                let height = context.resolve(height, Axis::Y, font);
                (height * natural_width / natural_height, height)
            }
            (None, None) => (natural_width, natural_height),
        };
        (width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite())
            .then_some((x, y, width, height))
    }

    /// An SVG picture: drawn as vectors into its box, its view of the
    /// picture fitted by `preserveAspectRatio` and clipped to the box. It
    /// loads nothing by file name, as a browser draws an SVG image.
    fn svg_picture(&mut self, index: usize, bytes: &[u8], context: &Context, out: &mut Vec<Item>) {
        if self.sources.depth >= MAX_PICTURE_DEPTH {
            *self
                .notes
                .skipped
                .entry("image (SVG nested too deep)".to_string())
                .or_default() += 1;
            return;
        }
        let inflated;
        let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
            match super::gunzip(bytes) {
                Some(data) => {
                    inflated = data;
                    &inflated[..]
                }
                None => {
                    self.notes.unreadable_images += 1;
                    return;
                }
            }
        } else {
            bytes
        };
        let text = String::from_utf8_lossy(bytes);
        let Some(document) = Document::parse(text.trim_start_matches('\u{feff}')) else {
            self.notes.unreadable_images += 1;
            return;
        };
        let sources = Sources {
            decode: self.sources.decode,
            base: None,
            depth: self.sources.depth + 1,
        };
        let Ok((natural_width, natural_height)) = natural_size(&document, sources) else {
            return;
        };
        let Some((x, y, width, height)) =
            self.picture_box(index, context, natural_width, natural_height)
        else {
            return;
        };
        let aspect = self.node(index).attribute("preserveAspectRatio");
        let fit = view_box_transform(
            Rect::new(0.0, 0.0, natural_width, natural_height),
            aspect,
            width,
            height,
        );
        let placement = context
            .transform
            .then(&Transform::translate(x, y))
            .then(&fit);
        let items = root_items(&document, sources, placement, &mut self.notes);
        if items.is_empty() {
            return;
        }
        let clip = Rc::new(Clip {
            shapes: vec![ClipShape {
                shape: Shape::rect(Rect::new(x, y, width, height), &context.transform),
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
            blend: Blend::Normal,
            clip: Some(clip),
            mask: None,
            bounds,
        }));
    }

    /// A picture named by file: read from the SVG's folder or one below
    /// it (librsvg's rule), never by URL, absolute path, or `..`.
    fn load(&self, href: &str) -> Option<Vec<u8>> {
        let base = self.sources.base?;
        let href = href.strip_prefix("file:").unwrap_or(href);
        if href.contains("://") || href.starts_with('/') || href.contains('\\') {
            return None;
        }
        let relative = std::path::Path::new(href);
        let safe = relative.components().all(|part| {
            matches!(
                part,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        });
        if !safe {
            return None;
        }
        let path = base.join(relative);
        let metadata = std::fs::metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() > 256 << 20 {
            return None;
        }
        std::fs::read(path).ok()
    }
}

/// Whether a picture's bytes are an SVG (or SVGZ) rather than a raster.
fn looks_like_svg(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return true;
    }
    let start = bytes
        .iter()
        .position(|byte| {
            !byte.is_ascii_whitespace() && *byte != 0xEF && *byte != 0xBB && *byte != 0xBF
        })
        .unwrap_or(bytes.len());
    let head = &bytes[start..bytes.len().min(start + 512)];
    head.starts_with(b"<svg")
        || ((head.starts_with(b"<?xml") || head.starts_with(b"<!"))
            && head.windows(4).any(|window| window == b"<svg"))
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

/// The paint a fill item draws with.
fn item_paint(item: &Item) -> Option<Paint> {
    match item {
        Item::Fill(fill) => Some(fill.paint.clone()),
        _ => None,
    }
}

/// An angle (`45`, `45deg`, `0.5turn`, `1rad`, `50grad`) in degrees.
fn angle_of(text: &str) -> Option<f64> {
    let text = text.trim();
    let (number, factor) = if let Some(number) = text.strip_suffix("deg") {
        (number, 1.0)
    } else if let Some(number) = text.strip_suffix("grad") {
        (number, 0.9)
    } else if let Some(number) = text.strip_suffix("rad") {
        (number, 180.0 / std::f64::consts::PI)
    } else if let Some(number) = text.strip_suffix("turn") {
        (number, 360.0)
    } else {
        (text, 1.0)
    };
    number
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| value * factor)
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
            for entry in Rc::make_mut(&mut gradient.table).iter_mut() {
                for channel in entry.iter_mut() {
                    *channel *= opacity;
                }
            }
        }
        Paint::Pattern(pattern) => pattern.opacity *= opacity,
    }
}

/// The bounds a clip can show: its shapes', within its own clip's.
pub fn clip_bounds(clip: &Clip) -> Rect {
    let mut bounds = Rect::EMPTY;
    for shape in &clip.shapes {
        let mut shape_bounds = shape.shape.bounds;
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
