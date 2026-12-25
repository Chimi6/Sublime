//! The document walked into a display list in device pixels: fills (a
//! shape's interior or its stroke), pictures, and groups that composite
//! their contents with an opacity, a clip, a mask, or a filter. Styles
//! are computed and inherited, references (`use`, paints, clips, masks)
//! resolved, and every coordinate mapped, here; drawing the list is
//! `draw::compose`'s.

use std::cell::RefCell;
use std::rc::Rc;

use super::document::{Document, Node, TEXT_NODE};
use super::fonts::FontBook;
use super::picture::picture_box;
use super::servers::PatternPaint;
use super::shapes::{is_shape, mapped_bounds, path_length, shape_path};
use super::style::{
    Axis, Context, Layer, PaintSpec, Style, angle_of, compute_style, conditions_pass, fraction,
    region_of, transform_of, view_box, view_box_transform,
};
use super::values::{self, Length, Unit};
use crate::draw::blend::Blend;
use crate::draw::geom::{Path, Point, Rect, Transform, Vertex};
use crate::draw::list::{Clip, ClipShape, Fill, Group, Item, Mask, bounds_of};
use crate::draw::paint::{Paint, Rgba, Stop};
use crate::draw::raster::FillRule;
use crate::draw::shape::Shape;
use crate::draw::stroke::StrokeStyle;
use crate::image::Image;
use crate::image::size::ResizeOptions;
use crate::io::font::script::Uncovered;
use crate::limits::{self, Budget, Depth, LimitError, SIDE};
use crate::map::HashMap;

/// What one element drawn takes of the work of building.
const ELEMENT_WORK: u64 = 256;

/// And one piece of a path. Both are held until drawn, in about as many
/// floats.
pub const SEGMENT_WORK: u64 = 16;

/// The largest canvas drawn.
const MAX_CANVAS: f64 = 400_000_000.0;

pub const TOO_MUCH: &str = "the drawing asks for more work than any real one does";
pub const TOO_MANY_PIXELS: &str = "the pictures in the drawing hold more than 50 megapixels";

/// What the drawing left out or drew otherwise, for the conversion's
/// report: each by name, with how many times.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Notes {
    counts: HashMap<String, usize>,
    /// The characters no font had.
    pub unset: Uncovered,
}

impl Notes {
    pub fn add(&mut self, what: &str) {
        let known = self.counts.len();
        if let Some(count) = self.counts.get_mut(what) {
            *count += 1;
        } else if known < 100 {
            // A hostile file does not get to name a million things.
            self.counts.insert(what.to_string(), 1);
        }
    }

    pub fn merge(&mut self, other: Notes) {
        for (what, count) in other.counts {
            *self.counts.entry(what).or_default() += count;
        }
        self.unset.merge(other.unset);
    }

    /// Each loss in words, by name.
    pub fn losses(self) -> impl Iterator<Item = String> {
        let mut counts: Vec<(String, usize)> = self.counts.into_iter().collect();
        crate::order::sort(&mut counts);
        counts.into_iter().map(|(what, count)| match count {
            1 => what,
            _ => format!("{what} ({count} times)"),
        })
    }
}

pub struct Scene {
    pub width: u32,
    pub height: u32,
    pub items: Vec<Item>,
    pub notes: Notes,
}

/// Decodes a raster picture's bytes (PNG, JPEG, ...) into an RGBA image of
/// at most so many pixels: an error when it has more, `None` when it
/// cannot be read.
pub type Decoder<'a> = &'a dyn Fn(&[u8], u64) -> Result<Option<Image>, LimitError>;

/// What is left of a drawing's limits, shared with the SVG pictures in it
/// and its pattern tiles: a file cannot start again with each of them.
pub struct Ledger {
    /// For building the display list, and how much there was.
    pub build: Budget,
    built_from: u64,
    /// What of it only goes over the file.
    own_work: u64,
    /// For drawing it, tiles included.
    pub draw: Budget,
    /// The pixels of pattern tiles, and of raster pictures.
    pub tiles: Budget,
    pub pictures: Budget,
    /// The pixels of pictures' smaller copies.
    pub copies: Budget,
}

impl Ledger {
    /// For a drawing whose own elements take `own_work` to go over.
    pub fn new(own_work: u64) -> Ledger {
        let build = limits::DRAW_BUILD.saturating_add(own_work);
        Ledger {
            build: Budget::new(build),
            built_from: build,
            own_work,
            draw: Budget::new(limits::DRAW_WORK),
            tiles: Budget::new(limits::DRAW_TILES),
            pictures: Budget::new(limits::DRAW_PICTURES),
            copies: Budget::new(limits::DRAW_COPIES),
        }
    }

    /// The floats layers and filters may hold beside the display list.
    pub fn floats(&self) -> usize {
        let listed = (self.built_from - self.build.left()).saturating_sub(self.own_work);
        limits::DRAW_HELD.saturating_sub(listed as usize)
    }

    /// Sets what depends on the canvas, now that its size is known, and
    /// whether it is the file's own.
    fn size(&mut self, width: u32, height: u32, is_own: bool) {
        let pixels = u64::from(width) * u64::from(height);
        let work = limits::DRAW_WORK + limits::DRAW_WORK_PER_PIXEL * pixels;
        let most = if is_own { limits::DRAW_WORK_MOST } else { work };
        self.draw = Budget::new(work.min(most));
        self.tiles = Budget::new(limits::DRAW_TILES + limits::DRAW_TILES_PER_PIXEL * pixels);
    }
}

/// A fill with nothing but its paint.
fn plain_fill(shape: Shape, rule: FillRule, paint: Paint) -> Item {
    Item::Fill(Fill {
        shape,
        rule,
        paint,
        clip: None,
        blend: Default::default(),
    })
}

/// The work of going over a document's elements: each is met a few times
/// (drawn, measured for a paint, a clip, and a mask).
pub fn own_work(document: &Document<'_>) -> u64 {
    let written: usize = document
        .nodes
        .iter()
        .flat_map(|node| &node.attributes)
        .map(|(_, value)| value.len())
        .sum();
    4 * (document.nodes.len() as u64 * ELEMENT_WORK + written as u64)
}

/// What a drawing may draw on besides its own text: a decoder for raster
/// pictures, the fonts, and how deep in pictures within pictures it is.
/// Nothing here reaches a file or an address the drawing names.
#[derive(Clone, Copy)]
pub struct Sources<'a> {
    pub decode: Decoder<'a>,
    pub fonts: &'a RefCell<FontBook>,
    pub ledger: &'a RefCell<Ledger>,
    pub depth: usize,
}

/// The fill or stroke of an element others are drawn for, with where it
/// stands: a gradient or pattern spans that element, not the one drawn.
pub struct ContextPaint {
    pub spec: PaintSpec,
    pub bounds: Rect,
    pub context: Context,
}

pub struct Builder<'d, 'a> {
    pub document: &'d Document<'a>,
    pub sources: Sources<'d>,
    pub notes: Notes,
    /// Elements being instantiated by `use`, and the masks, markers, and
    /// patterns being built, to stop a cycle.
    pub active: Vec<usize>,
    /// The clip paths being built: a reference back to one is dropped.
    active_clips: Vec<usize>,
    /// The fill and stroke a marker's or `use`'s `context-fill` and
    /// `context-stroke` take, innermost last.
    pub context_paints: Vec<[Rc<ContextPaint>; 2]>,
    /// Whether the document paints with those at all.
    has_context_paints: bool,
    /// Gradient colour tables made so far, by gradient and opacity.
    pub tables: HashMap<(usize, u32), Rc<[Rgba; 256]>>,
    /// The part of the device that shows.
    pub canvas: Rect,
    /// Raster pictures decoded so far, by element.
    pub pictures: HashMap<usize, Option<Rc<Image>>>,
    /// Those drawn small, by element and how often each side was halved.
    pub halved: HashMap<(usize, u32, u32), Rc<Image>>,
    /// The fonts already noted as set in another's place.
    pub substitutions: std::collections::BTreeSet<(String, String)>,
    /// How many filters what is being built is inside of.
    pub filters_open: usize,
    /// The gradients' stops read so far, by the element that holds them.
    pub stops: HashMap<usize, Rc<Vec<Stop>>>,
    depth: Depth,
    failure: Option<String>,
}

/// The root's size in user units and what shows of it.
fn natural_size(
    document: &Document<'_>,
    sources: Sources<'_>,
    notes: &mut Notes,
) -> Result<(f64, f64), String> {
    let root = &document.nodes[document.root];
    let view_box = view_box(root);
    let initial = Context::initial();
    // A missing or percentage size takes the view box's (resvg's and the
    // browsers' rule for a standalone file); with neither, the drawing's
    // own extent from the origin, measured by laying it out at scale 1.
    let sized = root.property("width").is_some() || root.property("height").is_some();
    let extent = if view_box.is_none() && !sized {
        let mut measure = Builder::new(document, sources, Rect::EVERYTHING);
        let context = Context {
            style: compute_style(root, &initial),
            ..initial.clone()
        };
        let mut items = Vec::new();
        measure.children(document.root, &context, &mut items);
        measure.result(notes)?;
        let bounds = items.iter().fold(Rect::EMPTY, |bounds, item| {
            bounds.union(&item.exact_bounds())
        });
        if bounds.is_empty() || bounds.right <= 0.0 || bounds.bottom <= 0.0 {
            (100.0, 100.0)
        } else {
            (bounds.right.ceil(), bounds.bottom.ceil())
        }
    } else {
        (100.0, 100.0)
    };
    let size_of = |name: &str, fallback: f64| -> f64 {
        match root.property(name).and_then(values::length) {
            Some(length) if length.unit == Unit::Percent => fallback * length.value / 100.0,
            Some(length) => initial.resolve(length, Axis::X),
            None => fallback,
        }
    };
    let width = size_of("width", view_box.map_or(extent.0, |rect| rect.width()));
    let height = size_of("height", view_box.map_or(extent.1, |rect| rect.height()));
    let is_size = |value: f64| value.is_finite() && value > 0.0;
    if !is_size(width) || !is_size(height) {
        return Err(format!("the SVG's size is {width} by {height}"));
    }
    Ok((width, height))
}

/// The canvas a drawing `natural` user units large is drawn on as `resize`
/// asks, and where the drawing goes on it.
fn canvas_of(
    natural: (f64, f64),
    resize: &ResizeOptions,
) -> Result<((u32, u32), Transform), String> {
    use crate::image::size::Fit;
    let (width, height) = natural;
    let fit = resize.fit.unwrap_or_default();
    let box_width = resize.width.map(f64::from);
    let box_height = resize.height.map(f64::from);
    let across = box_width.map(|side| side / width);
    let down = box_height.map(|side| side / height);
    let (scale_x, scale_y) = match (across, down) {
        (None, None) => {
            let scale = resize.scale.unwrap_or(1.0);
            (scale, scale)
        }
        (Some(across), Some(down)) => match fit {
            Fit::Fill => (across, down),
            Fit::Cover => (across.max(down), across.max(down)),
            Fit::Contain => (across.min(down), across.min(down)),
            Fit::Inside => (across.min(down).min(1.0), across.min(down).min(1.0)),
        },
        (Some(scale), None) | (None, Some(scale)) => match fit {
            Fit::Inside => (scale.min(1.0), scale.min(1.0)),
            _ => (scale, scale),
        },
    };
    let (drawn_width, drawn_height) = (width * scale_x, height * scale_y);
    let covers = fit == Fit::Cover && across.is_some() && down.is_some();
    let side = |drawn: f64, given: Option<f64>| -> f64 {
        match given {
            Some(given) if covers => given,
            // Just what was asked for, whatever rounding made of it.
            Some(given) if (drawn - given).abs() < 0.5 => given,
            // At its own size a drawing keeps its last partial pixel.
            None if resize.scale.is_none() && scale_x == 1.0 => (drawn - 1e-6).ceil().max(1.0),
            _ => drawn.round().max(1.0),
        }
    };
    let out_width = side(drawn_width, box_width);
    let out_height = side(drawn_height, box_height);
    let limit = f64::from(SIDE);
    if !(out_width <= limit && out_height <= limit && out_width * out_height <= MAX_CANVAS) {
        return Err(format!(
            "{out_width} by {out_height} pixels is more than is drawn (400 megapixels, {SIDE} on a side); ask for a smaller --width"
        ));
    }
    let placement = if covers {
        // The middle of the drawing shows.
        Transform::translate(
            (out_width - drawn_width) / 2.0,
            (out_height - drawn_height) / 2.0,
        )
        .then(&Transform::scale(scale_x, scale_y))
    } else if resize.is_set() {
        Transform::scale(out_width / width, out_height / height)
    } else {
        Transform::IDENTITY
    };
    Ok(((out_width as u32, out_height as u32), placement))
}

/// Builds the scene at the size `resize` asks for, or its own.
pub fn build(
    document: &Document<'_>,
    resize: &ResizeOptions,
    sources: Sources<'_>,
) -> Result<Scene, String> {
    let mut notes = Notes::default();
    // Measuring notes the same things as drawing: those are not kept.
    let natural = natural_size(document, sources, &mut Notes::default())?;
    let ((width, height), placement) = canvas_of(natural, resize)?;
    sources
        .ledger
        .borrow_mut()
        .size(width, height, !resize.is_set());
    let canvas = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
    let items = root_items(document, sources, natural, &placement, canvas, &mut notes)?;
    Ok(Scene {
        width,
        height,
        items,
        notes,
    })
}

/// The root drawn as items, `placement` mapping its viewport (its natural
/// size, from the origin) to device pixels.
fn root_items(
    document: &Document<'_>,
    sources: Sources<'_>,
    natural: (f64, f64),
    placement: &Transform,
    canvas: Rect,
    notes: &mut Notes,
) -> Result<Vec<Item>, String> {
    let root = &document.nodes[document.root];
    let view_box = view_box(root);
    let mapping = view_box.map_or(Transform::IDENTITY, |rect| {
        let aspect = root.attribute("preserveAspectRatio");
        view_box_transform(rect, aspect, natural.0, natural.1)
    });
    // The root's own transform applies to its viewport after the view
    // box, about its centre unless `transform-origin` says otherwise.
    let viewport_context = Context {
        viewport: natural,
        ..Context::initial()
    };
    let middle = Point::new(natural.0 / 2.0, natural.1 / 2.0);
    let own = transform_of(root, &viewport_context, middle);
    let mut context = Context {
        transform: placement.then(&own).then(&mapping),
        viewport: view_box.map_or(natural, |rect| (rect.width(), rect.height())),
        style: Style::default(),
    };
    context.style = compute_style(root, &context);
    let mut builder = Builder::new(document, sources, canvas);
    builder.note_what_does_nothing();
    let mut items = Vec::new();
    // The root's own opacity, clip, and mask apply as on any element.
    if root.property("display") != Some("none") && conditions_pass(root) {
        if let Some(color) = root.css_property("background-color").or_else(|| {
            root.css_property("background")
                .filter(|value| values::color(value).is_some())
        }) && let Some(color) = values::color(color)
        {
            let area = Rect::new(0.0, 0.0, natural.0, natural.1);
            items.push(Item::Fill(Fill {
                shape: Shape::rect(area, placement),
                rule: FillRule::NonZero,
                paint: Paint::Solid(crate::draw::paint::premultiply(color, 1.0)),
                clip: None,
                blend: Default::default(),
            }));
        }
        builder.wrapped(
            document.root,
            &context,
            &mut items,
            |builder, context, out| {
                builder.children(document.root, context, out);
            },
        );
    }
    builder.result(notes)?;
    Ok(items)
}

impl<'d, 'a> Builder<'d, 'a> {
    fn new(document: &'d Document<'a>, sources: Sources<'d>, canvas: Rect) -> Builder<'d, 'a> {
        let has_context_paints = document.nodes.iter().any(|node| {
            ["fill", "stroke"].iter().any(|name| {
                node.property(name)
                    .is_some_and(|value| value.starts_with("context-"))
            })
        });
        Builder {
            document,
            sources,
            notes: Notes::default(),
            active: Vec::new(),
            active_clips: Vec::new(),
            context_paints: Vec::new(),
            has_context_paints,
            tables: HashMap::new(),
            canvas,
            pictures: HashMap::new(),
            halved: HashMap::new(),
            substitutions: Default::default(),
            filters_open: 0,
            stops: HashMap::new(),
            depth: Depth::default(),
            failure: None,
        }
    }

    /// The notes handed over, or why the drawing was given up.
    fn result(self, notes: &mut Notes) -> Result<(), String> {
        notes.merge(self.notes);
        self.failure.map_or(Ok(()), Err)
    }

    pub fn node(&self, index: usize) -> &'d Node<'a> {
        &self.document.nodes[index]
    }

    /// Gives the drawing up: what follows is not built.
    pub fn fail(&mut self, why: &str) {
        self.failure.get_or_insert_with(|| why.to_string());
    }

    pub fn failed(&self) -> bool {
        self.failure.is_some()
    }

    /// Takes `work` from the budget, giving up when there is none left.
    pub fn spend(&mut self, work: u64) {
        let taken = self.sources.ledger.borrow_mut().build.take(work);
        if taken.is_err() {
            self.fail(TOO_MUCH);
        }
    }

    /// Elements that would do something in a browser and do not here.
    fn note_what_does_nothing(&mut self) {
        if self.document.imports {
            self.notes
                .add("a stylesheet imported by address is not fetched");
        }
        for node in &self.document.nodes {
            let what = match node.name.as_ref() {
                "script" => "a script is not run",
                "animate" | "animateTransform" | "animateMotion" | "animateColor" | "set" => {
                    "an animation is drawn as it stands before it starts"
                }
                _ => continue,
            };
            self.notes.add(what);
        }
    }

    pub fn children(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        for child in &self.node(index).children {
            self.element(*child, context, out);
        }
    }

    /// Draws one element into `out`.
    pub fn element(&mut self, index: usize, parent: &Context, out: &mut Vec<Item>) {
        let node = self.node(index);
        if self.failed()
            || node.name == TEXT_NODE
            || node.property("display") == Some("none")
            || !conditions_pass(node)
        {
            return;
        }
        self.spend(ELEMENT_WORK);
        if self.depth.enter().is_err() {
            self.fail(&format!("the drawing is {}", LimitError::TooDeep));
            return;
        }
        self.element_inside(index, parent, out);
        self.depth.leave();
    }

    fn element_inside(&mut self, index: usize, parent: &Context, out: &mut Vec<Item>) {
        let node = self.node(index);
        if !is_drawable(&node.name) {
            let what = match node.name.as_ref() {
                "foreignObject" => "foreign content (HTML in a foreignObject) is not drawn",
                "video" | "audio" | "iframe" | "canvas" => {
                    "an embedded player or page (video, audio, iframe, canvas) is not drawn"
                }
                "flowRoot" => "flowed text (SVG 1.2's flowRoot) is not drawn",
                _ => return,
            };
            self.notes.add(what);
            return;
        }
        let context = Context {
            transform: parent
                .transform
                .then(&transform_of(node, parent, Point::default())),
            viewport: parent.viewport,
            style: compute_style(node, parent),
        };
        if !context.transform.is_finite() || context.transform.determinant().abs() < 1e-18 {
            return;
        }
        self.check_paints(node);
        self.wrapped(index, &context, out, |builder, context, items| {
            match node.name.as_ref() {
                "g" | "a" => builder.children(index, context, items),
                "switch" => {
                    let chosen = node.children.iter().copied().find(|child| {
                        let node = builder.node(*child);
                        conditions_pass(node) && is_drawable(&node.name)
                    });
                    if let Some(child) = chosen {
                        builder.element(child, context, items);
                    }
                }
                "svg" => builder.viewport(index, context, None, items),
                "use" => builder.use_element(index, context, items),
                "image" => builder.image(index, context, items),
                "text" => builder.text(index, context, items),
                _ => builder.shape(index, context, items),
            }
        });
    }

    /// Notes a paint in a form that is not read.
    fn check_paints(&mut self, node: &Node<'_>) {
        for name in ["fill", "stroke"] {
            let Some(value) = node.css_property(name).or_else(|| node.attribute(name)) else {
                continue;
            };
            let value = value.trim();
            let known = matches!(value, "inherit" | "initial" | "unset" | "")
                || super::style::paint_spec(value).is_some();
            if !known && value.contains('(') {
                let function = value.split('(').next().unwrap_or(value);
                let function: String = function.chars().take(40).collect();
                self.notes
                    .add(&format!("a colour given as {function}(...) is not read"));
            }
        }
    }

    /// Builds what `content` draws and applies the element's opacity,
    /// clip, mask, blend mode, and filter to it.
    fn wrapped(
        &mut self,
        index: usize,
        context: &Context,
        out: &mut Vec<Item>,
        content: impl FnOnce(&mut Self, &Context, &mut Vec<Item>),
    ) {
        let node = self.node(index);
        let opacity = node.property("opacity").and_then(fraction).unwrap_or(1.0);
        if opacity <= 0.0 {
            return;
        }
        let filter = node
            .property("filter")
            .filter(|value| *value != "none" && !value.is_empty());
        let mut items = Vec::new();
        match filter {
            None => content(self, context, &mut items),
            Some(filter) => {
                items = self.filtered(filter, index, context, |builder, context, items| {
                    content(builder, context, items);
                });
            }
        }
        if items.is_empty() || self.failed() {
            return;
        }
        let reference = |name: &str| {
            node.property(name)
                .filter(|value| *value != "none" && *value != "inherit" && !value.is_empty())
        };
        let mut clip = None;
        if let Some(value) = reference("clip-path") {
            match self.document.reference(value) {
                // A reference back into a clip path being built is dropped.
                Some(target)
                    if self.node(target).name == "clipPath"
                        && !self.active_clips.contains(&target) =>
                {
                    clip = Some(self.clip(target, index, context));
                }
                // A reference to nothing, or to something else, is
                // ignored, as browsers and resvg do.
                _ if value.starts_with("url(") => {}
                _ => self
                    .notes
                    .add("a clip-path given as a CSS shape is not applied"),
            }
        }
        let mut mask = None;
        if let Some(value) = reference("mask")
            && let Some(target) = self.document.reference(value)
            && self.node(target).name == "mask"
            && !self.active.contains(&target)
        {
            match self.mask(target, index, context) {
                Some(found) => mask = Some(found),
                None => return,
            }
        }
        let blend = node
            .css_property("mix-blend-mode")
            .and_then(Blend::parse)
            .unwrap_or_default();
        // An isolated group is its own layer even with nothing else to do:
        // what it holds blends with it, not with what is beneath.
        let isolate = node.css_property("isolation") == Some("isolate");
        let plain = blend == Blend::Normal && !isolate && clip.is_none() && mask.is_none();
        if plain && opacity >= 1.0 {
            out.append(&mut items);
            return;
        }
        // One fill needs no layer: its paint takes the opacity.
        if plain && let [Item::Fill(fill)] = &mut items[..] {
            fill.paint.fade(opacity);
            out.append(&mut items);
            return;
        }
        let mut bounds = bounds_of(&items);
        if let Some(clip) = &clip {
            bounds = bounds.intersect(&clip.bounds());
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
            isolated: true,
        }));
    }

    /// A nested `svg` or a `symbol`: a viewport with its own units.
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
        let given = size.unwrap_or_default();
        let side = |given: Option<Length>, name: &str, axis: Axis, whole: f64| {
            given
                .or_else(|| node.property(name).and_then(values::length))
                .map_or(whole, |length| context.resolve(length, axis))
        };
        let width = side(given.0, "width", Axis::X, context.viewport.0);
        let height = side(given.1, "height", Axis::Y, context.viewport.1);
        if !(width > 0.0 && height > 0.0) {
            return;
        }
        let rect = view_box(node);
        let mapping = rect.map_or(Transform::IDENTITY, |rect| {
            view_box_transform(rect, node.attribute("preserveAspectRatio"), width, height)
        });
        let placed = context.transform.then(&Transform::translate(x, y));
        let inner = Context {
            transform: placed.then(&mapping),
            viewport: rect.map_or((width, height), |rect| (rect.width(), rect.height())),
            style: context.style.clone(),
        };
        let mut items = Vec::new();
        self.children(index, &inner, &mut items);
        let shown = Rect::new(x, y, width, height);
        self.within(node, shown, &context.transform, items, out);
    }

    /// Adds `items`, cut to `shown` unless the element's overflow shows.
    fn within(
        &mut self,
        node: &Node<'_>,
        shown: Rect,
        transform: &Transform,
        mut items: Vec<Item>,
        out: &mut Vec<Item>,
    ) {
        let overflows = matches!(node.property("overflow"), Some("visible" | "auto"));
        let edge = Shape::rect(shown, transform);
        // Most drawings stay inside: those need no layer.
        let bounds = bounds_of(&items);
        let is_upright = transform.b == 0.0 && transform.c == 0.0;
        let inside = is_upright && edge.bounds.intersect(&bounds) == bounds;
        if overflows || inside {
            out.append(&mut items);
            return;
        }
        let clip = Clip::to_shape(edge, FillRule::NonZero);
        out.extend(Group::clipped(items, clip).map(Item::Group));
    }

    fn use_element(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        let node = self.node(index);
        let Some(href) = node.href().map(str::trim) else {
            return;
        };
        let Some(target) = self.document.reference(href) else {
            if !href.is_empty() && !href.starts_with('#') {
                self.notes
                    .add("a use of another file's element is not fetched");
            }
            return;
        };
        // `use` cannot reach one of its own ancestors.
        let is_ancestor =
            std::iter::successors(Some(index), |at| self.node(*at).parent).any(|at| at == target);
        if self.active.contains(&target) || is_ancestor {
            return;
        }
        let x = context.length_of(node, "x", Axis::X, 0.0);
        let y = context.length_of(node, "y", Axis::Y, 0.0);
        let placed = context.moved(&Transform::translate(x, y));
        // What the `use` instantiates may paint with its fill and stroke.
        if self.has_context_paints {
            let bounds = self.object_bounds(index, context, &Transform::IDENTITY);
            self.push_context_paints(bounds, context);
        }
        let pushed = self.context_paints.len();
        self.active.push(target);
        let target_node = self.node(target);
        // Both make a viewport, sized by the `use`.
        if matches!(target_node.name.as_ref(), "symbol" | "svg") {
            let size = (
                node.attribute("width").and_then(values::length),
                node.attribute("height").and_then(values::length),
            );
            if target_node.property("display") != Some("none") {
                let own = transform_of(target_node, &placed, Point::default());
                let mut inner = placed.moved(&own);
                inner.style = compute_style(target_node, &placed);
                self.wrapped(target, &inner, out, |builder, context, items| {
                    builder.viewport(target, context, Some(size), items);
                });
            }
        } else {
            self.element(target, &placed, out);
        }
        self.active.pop();
        if self.has_context_paints {
            self.context_paints.truncate(pushed - 1);
        }
    }

    /// Makes an element's paints the ones `context-fill` and
    /// `context-stroke` stand for. One that is itself such a paint is the
    /// one it stands for.
    fn push_context_paints(&mut self, bounds: Rect, context: &Context) {
        let outer = self.context_paints.last().cloned();
        let own = |spec: &PaintSpec| {
            let stands_for = match (spec, &outer) {
                (PaintSpec::ContextFill, Some([fill, _])) => Some(fill),
                (PaintSpec::ContextStroke, Some([_, stroke])) => Some(stroke),
                _ => None,
            };
            stands_for.cloned().unwrap_or_else(|| {
                Rc::new(ContextPaint {
                    spec: spec.clone(),
                    bounds,
                    context: context.clone(),
                })
            })
        };
        let paints = [own(&context.style.fill), own(&context.style.stroke)];
        self.context_paints.push(paints);
    }

    /// The outline of a shape, its cost counted.
    fn outline(&mut self, index: usize, context: &Context) -> Option<Path> {
        let node = self.node(index);
        let data = node.property("d").or_else(|| node.attribute("points"));
        self.spend(data.map_or(0, str::len) as u64);
        if self.failed() {
            return None;
        }
        let path = shape_path(node, context).filter(|path| !path.is_empty())?;
        self.spend(path.segments.len() as u64 * SEGMENT_WORK);
        Some(path)
    }

    fn shape(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        if !context.style.visible {
            return;
        }
        let Some(path) = self.outline(index, context) else {
            return;
        };
        // SVG 2 would have markers on every shape; no browser draws them.
        let has_vertices = matches!(
            self.node(index).name.as_ref(),
            "path" | "line" | "polyline" | "polygon"
        );
        let marked = has_vertices && context.style.markers.iter().any(Option::is_some);
        // Dashes are measured as the author measures the path.
        let mut scaled;
        let mut context = context;
        if let Some(dashes) = &context.style.dashes
            && let Some(declared) = path_length(self.node(index))
        {
            let unit = path.length() / declared;
            scaled = context.clone();
            scaled.style.dashes = Some(dashes.iter().map(|dash| dash * unit).collect());
            scaled.style.dash_offset *= unit;
            context = &scaled;
        }
        self.paint_path(Rc::new(path), None, marked, context, out);
    }

    /// Fills and strokes a path (and draws its markers) in the order the
    /// style gives. `bounds` is the box paints are measured in, the path's
    /// own when `None`.
    pub fn paint_path(
        &mut self,
        path: Rc<Path>,
        bounds: Option<Rect>,
        marked: bool,
        context: &Context,
        out: &mut Vec<Item>,
    ) {
        let style = &context.style;
        // Only a paint server measures the box.
        let needs_box = |spec: &PaintSpec| matches!(spec, PaintSpec::Url(..));
        let bounds = match bounds {
            Some(bounds) => bounds,
            None if needs_box(&style.fill) || needs_box(&style.stroke) => path.bounds(),
            None => Rect::EMPTY,
        };
        for layer in style.paint_order {
            match layer {
                Layer::Fill => {
                    let shape = Shape::fill(Rc::clone(&path), context.transform);
                    let opacity = style.fill_opacity;
                    self.paint_shape(
                        &style.fill,
                        opacity,
                        shape,
                        style.fill_rule,
                        bounds,
                        context,
                        out,
                    );
                }
                Layer::Stroke if style.stroke_width > 0.0 => {
                    let stroke = StrokeStyle {
                        width: style.stroke_width,
                        cap: style.cap,
                        join: style.join,
                        miter_limit: style.miter_limit,
                        dashes: style.dashes.as_deref().unwrap_or_default().to_vec(),
                        dash_offset: style.dash_offset,
                    };
                    let shape = Shape::stroke(Rc::clone(&path), context.transform, Rc::new(stroke));
                    let opacity = style.stroke_opacity;
                    let rule = FillRule::NonZero;
                    self.paint_shape(&style.stroke, opacity, shape, rule, bounds, context, out);
                }
                Layer::Markers if marked => self.markers(&path, bounds, context, out),
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_shape(
        &mut self,
        spec: &PaintSpec,
        opacity: f32,
        shape: Shape,
        rule: FillRule,
        bounds: Rect,
        context: &Context,
        out: &mut Vec<Item>,
    ) {
        if *spec == PaintSpec::None || opacity <= 0.0 || !self.shows(&shape.bounds) {
            return;
        }
        // Another element's paint is painted as it would be there.
        let stands_for = match (spec, self.context_paints.last()) {
            (PaintSpec::ContextFill, Some([fill, _])) => Some(Rc::clone(fill)),
            (PaintSpec::ContextStroke, Some([_, stroke])) => Some(Rc::clone(stroke)),
            _ => None,
        };
        if let Some(paint) = stands_for {
            let outer = std::mem::take(&mut self.context_paints);
            let (bounds, context) = (paint.bounds, &paint.context);
            self.paint_shape(&paint.spec, opacity, shape, rule, bounds, context, out);
            self.context_paints = outer;
            return;
        }
        if let Some(pattern) = self.pattern_of(spec) {
            match self.pattern(pattern, opacity, bounds, shape.bounds, context) {
                Some(PatternPaint::Copies(items)) => {
                    let clip = Clip::to_shape(shape, rule);
                    out.extend(Group::clipped(items, clip).map(Item::Group));
                    return;
                }
                Some(PatternPaint::Paint(paint)) => {
                    out.push(plain_fill(shape, rule, paint));
                    return;
                }
                None => {}
            }
        }
        if let Some(paint) = self.paint(spec, opacity, bounds, context) {
            out.push(plain_fill(shape, rule, paint));
        }
    }

    /// Whether anything within `bounds` lands on the canvas.
    pub fn shows(&self, bounds: &Rect) -> bool {
        let shown = bounds.intersect(&self.canvas);
        shown.right >= shown.left && shown.bottom >= shown.top
    }

    /// Draws the markers of `path` at its vertices.
    fn markers(&mut self, path: &Path, bounds: Rect, context: &Context, out: &mut Vec<Item>) {
        let vertices = path.vertices();
        let Some(last) = vertices.len().checked_sub(1) else {
            return;
        };
        let style = &context.style;
        let pushed = self.context_paints.len();
        if self.has_context_paints {
            self.push_context_paints(bounds, context);
        }
        let targets = style.markers.clone().map(|reference| {
            let target = self.document.reference(&reference?)?;
            let is_marker = self.node(target).name == "marker" && !self.active.contains(&target);
            is_marker.then_some(target)
        });
        let mut draw = |vertex: usize, slot: usize| {
            if let Some(marker) = targets[slot] {
                self.marker(marker, &vertices[vertex], slot == 0, context, out);
            }
        };
        draw(0, 0);
        for vertex in 1..last {
            draw(vertex, 1);
        }
        draw(last, 2);
        self.context_paints.truncate(pushed);
    }

    /// One marker placed at `vertex`: its view box fitted to its size,
    /// its reference point on the vertex, turned by its `orient`, scaled
    /// by the stroke width unless its units are the user's, and clipped
    /// to its size unless its overflow shows.
    fn marker(
        &mut self,
        index: usize,
        vertex: &Vertex,
        is_start: bool,
        context: &Context,
        out: &mut Vec<Item>,
    ) {
        self.spend(ELEMENT_WORK);
        let node = self.node(index);
        let width = context.length_of(node, "markerWidth", Axis::X, 3.0);
        let height = context.length_of(node, "markerHeight", Axis::Y, 3.0);
        let scale = if node.attribute("markerUnits") == Some("userSpaceOnUse") {
            1.0
        } else {
            context.style.stroke_width
        };
        if !(width > 0.0 && height > 0.0 && scale > 0.0) || self.failed() {
            return;
        }
        let angle = match node.attribute("orient").unwrap_or("0").trim() {
            "auto" => vertex.direction(),
            "auto-start-reverse" if is_start => vertex.direction() + 180.0,
            "auto-start-reverse" => vertex.direction(),
            other => angle_of(other).unwrap_or(0.0),
        };
        let rect = view_box(node);
        let fit = rect.map_or(Transform::IDENTITY, |rect| {
            view_box_transform(rect, node.attribute("preserveAspectRatio"), width, height)
        });
        let shown = rect.unwrap_or(Rect::new(0.0, 0.0, width, height));
        let reference_point = |name: &str, axis: Axis, low: f64, high: f64| -> f64 {
            match node.attribute(name).map(str::trim) {
                Some("left" | "top") => low,
                Some("center") => (low + high) / 2.0,
                Some("right" | "bottom") => high,
                Some(text) => {
                    values::length(text).map_or(0.0, |length| context.resolve(length, axis))
                }
                None => 0.0,
            }
        };
        let anchor = fit.apply(Point::new(
            reference_point("refX", Axis::X, shown.left, shown.right),
            reference_point("refY", Axis::Y, shown.top, shown.bottom),
        ));
        let base = context
            .transform
            .then(&Transform::translate(vertex.point.x, vertex.point.y))
            .then(&Transform::rotate(angle))
            .then(&Transform::scale(scale, scale))
            .then(&Transform::translate(-anchor.x, -anchor.y));
        let inner = Context {
            transform: base.then(&fit),
            viewport: rect.map_or((width, height), |rect| (rect.width(), rect.height())),
            style: self.ancestry_style(index, context),
        };
        self.active.push(index);
        let mut items = Vec::new();
        self.children(index, &inner, &mut items);
        self.active.pop();
        self.within(node, Rect::new(0.0, 0.0, width, height), &base, items, out);
    }

    /// The element's bounds in its own coordinates (for `objectBoundingBox`).
    pub fn object_bounds(
        &mut self,
        index: usize,
        context: &Context,
        transform: &Transform,
    ) -> Rect {
        let node = self.node(index);
        if self.failed() || node.property("display") == Some("none") {
            return Rect::EMPTY;
        }
        self.spend(ELEMENT_WORK);
        if self.depth.enter().is_err() {
            return Rect::EMPTY;
        }
        // The bounds of `child`, placed in this element by its transform.
        let of_child =
            |builder: &mut Self, child: usize, context: &Context, transform: &Transform| {
                let node = builder.node(child);
                if !is_drawable(&node.name) && node.name != "symbol" {
                    return Rect::EMPTY;
                }
                let inner = Context {
                    style: compute_style(node, context),
                    ..context.clone()
                };
                let placed = transform.then(&transform_of(node, context, Point::default()));
                builder.object_bounds(child, &inner, &placed)
            };
        let bounds = match node.name.as_ref() {
            "text" => self.text_bounds(index, context, transform),
            "g" | "a" | "switch" | "svg" | "symbol" => {
                let mut bounds = Rect::EMPTY;
                for child in &node.children {
                    bounds = bounds.union(&of_child(self, *child, context, transform));
                }
                bounds
            }
            "use" => {
                let target = node.href().and_then(|href| self.document.reference(href));
                match target.filter(|target| !self.active.contains(target)) {
                    None => Rect::EMPTY,
                    Some(target) => {
                        let x = context.length_of(node, "x", Axis::X, 0.0);
                        let y = context.length_of(node, "y", Axis::Y, 0.0);
                        let placed = transform.then(&Transform::translate(x, y));
                        self.active.push(target);
                        let bounds = of_child(self, target, context, &placed);
                        self.active.pop();
                        bounds
                    }
                }
            }
            "image" => {
                let length = |name: &str, axis: Axis| context.length_of(node, name, axis, 0.0);
                Rect::new(
                    length("x", Axis::X),
                    length("y", Axis::Y),
                    length("width", Axis::X),
                    length("height", Axis::Y),
                )
                .transformed(transform)
            }
            name if is_shape(name) => self
                .outline(index, context)
                .map_or(Rect::EMPTY, |path| mapped_bounds(&path, transform)),
            _ => Rect::EMPTY,
        };
        self.depth.leave();
        bounds
    }

    /// The clip `clip_index` makes for `element`, drawn in `context`. One
    /// that cannot be made shows nothing.
    fn clip(&mut self, clip_index: usize, element: usize, context: &Context) -> Rc<Clip> {
        let mut clip = Clip {
            shapes: Vec::new(),
            clip: None,
        };
        if self.depth.enter().is_ok() {
            self.active_clips.push(clip_index);
            self.fill_clip(&mut clip, clip_index, element, context);
            self.active_clips.pop();
            self.depth.leave();
        }
        Rc::new(clip)
    }

    /// The clip path `node` is cut by, unless it is being built already.
    fn clip_of(&self, node: &Node<'_>) -> Option<usize> {
        let target = self.document.reference(node.property("clip-path")?)?;
        let is_clip = self.node(target).name == "clipPath" && !self.active_clips.contains(&target);
        is_clip.then_some(target)
    }

    fn fill_clip(&mut self, clip: &mut Clip, clip_index: usize, element: usize, context: &Context) {
        let clip_node = self.node(clip_index);
        let mut base = context.moved(&transform_of(clip_node, context, Point::default()));
        if clip_node.attribute("clipPathUnits") == Some("objectBoundingBox") {
            let bounds = self.object_bounds(element, context, &Transform::IDENTITY);
            if bounds.is_flat() {
                return;
            }
            base = base.moved(&bounds.unit_square());
        }
        // A clip path inherits from its own ancestors, not the element's.
        base.style = self.ancestry_style(clip_index, context);
        for child in &clip_node.children {
            self.spend(ELEMENT_WORK);
            if self.failed() {
                return;
            }
            let node = self.node(*child);
            let mut placed = base.moved(&transform_of(node, &base, Point::default()));
            placed.style = compute_style(node, &base);
            let own_place = placed.clone();
            let mut shape_index = *child;
            let hidden = |node: &Node<'_>| {
                node.property("display") == Some("none") || !conditions_pass(node)
            };
            if hidden(node) {
                continue;
            }
            // A `use` in a clip path points straight at a shape.
            if node.name == "use" {
                let Some(target) = node.href().and_then(|href| self.document.reference(href))
                else {
                    continue;
                };
                let target_node = self.node(target);
                if hidden(target_node) {
                    continue;
                }
                let x = placed.length_of(node, "x", Axis::X, 0.0);
                let y = placed.length_of(node, "y", Axis::Y, 0.0);
                placed = placed.moved(&Transform::translate(x, y));
                let style = compute_style(target_node, &placed);
                placed = placed.moved(&transform_of(target_node, &placed, Point::default()));
                placed.style = style;
                shape_index = target;
            }
            if !placed.style.visible {
                continue;
            }
            let shape_node = self.node(shape_index);
            let path = if shape_node.name == "text" {
                Some(self.text_outline(shape_index, &placed))
            } else {
                self.outline(shape_index, &placed)
            };
            let Some(path) = path else {
                continue;
            };
            // A shape in the clip path may be clipped itself.
            let own_clip = self
                .clip_of(node)
                .map(|target| self.clip(target, *child, &own_place));
            clip.shapes.push(ClipShape {
                shape: Shape::fill(Rc::new(path), placed.transform),
                rule: placed.style.clip_rule,
                clip: own_clip,
            });
        }
        clip.clip = self
            .clip_of(clip_node)
            .map(|target| self.clip(target, element, context));
    }

    /// The style an element inherits from its ancestors in the document
    /// (for clip paths, masks, and the like, drawn away from where they
    /// are written), its own properties applied.
    pub fn ancestry_style(&self, index: usize, context: &Context) -> Style {
        let mut chain: Vec<usize> =
            std::iter::successors(Some(index), |at| self.node(*at).parent).collect();
        chain.reverse();
        let mut inner = context.clone();
        inner.style = Style::default();
        for at in chain {
            inner.style = compute_style(self.node(at), &inner);
        }
        inner.style
    }

    fn mask(&mut self, mask_index: usize, element: usize, context: &Context) -> Option<Rc<Mask>> {
        if self.depth.enter().is_err() {
            return None;
        }
        self.active.push(mask_index);
        let mask = self.build_mask(mask_index, element, context);
        self.active.pop();
        self.depth.leave();
        mask.map(Rc::new)
    }

    fn build_mask(&mut self, mask_index: usize, element: usize, context: &Context) -> Option<Mask> {
        // A mask is a layer of its own to hold.
        self.spend(2 * ELEMENT_WORK);
        let node = self.node(mask_index);
        let in_box = node.attribute("maskUnits") != Some("userSpaceOnUse");
        let content_in_box = node.attribute("maskContentUnits") == Some("objectBoundingBox");
        let mut bounds = Rect::EMPTY;
        if in_box || content_in_box {
            bounds = self.object_bounds(element, context, &Transform::IDENTITY);
            if bounds.is_flat() {
                return None;
            }
        }
        let lookup = |name: &str| node.attribute(name).and_then(values::length);
        let region = region_of(&lookup, in_box.then_some(bounds), context);
        if region.is_empty() {
            return None;
        }
        let mut inner = context.clone();
        if content_in_box {
            inner = context.moved(&bounds.unit_square());
        }
        inner.style = self.ancestry_style(mask_index, context);
        let linear = inner.style.linear_masks;
        let mut items = Vec::new();
        self.children(mask_index, &inner, &mut items);
        let outer = node
            .property("mask")
            .and_then(|value| self.document.reference(value))
            .filter(|target| self.node(*target).name == "mask" && !self.active.contains(target))
            .and_then(|target| self.mask(target, element, context));
        Some(Mask {
            items,
            region: Shape::rect(region, &context.transform),
            luminance: match self.node(element).css_property("mask-mode") {
                Some("alpha") => false,
                Some("luminance") => true,
                _ => node.property("mask-type") != Some("alpha"),
            },
            linear,
            transfer: None,
            mask: outer,
        })
    }

    /// An SVG picture: drawn as vectors into its box, its view of the
    /// picture fitted by `preserveAspectRatio` and clipped to the box.
    pub fn svg_picture(
        &mut self,
        index: usize,
        area: Option<Rect>,
        bytes: &[u8],
        context: &Context,
        out: &mut Vec<Item>,
    ) -> Result<(), String> {
        /// The deepest an SVG picture inside an SVG is drawn.
        const MAX_PICTURE_DEPTH: usize = 4;
        if self.sources.depth >= MAX_PICTURE_DEPTH {
            self.notes
                .add("an SVG picture more than 4 pictures deep is not drawn");
            return Ok(());
        }
        // Text costs the same to read again as path data does.
        self.spend(bytes.len() as u64);
        let bytes = super::inflated(bytes)?;
        self.spend(bytes.len() as u64);
        if self.failed() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&bytes);
        let text = super::document::expand_entities(&text).map_err(|error| error.0)?;
        let document = Document::parse(&text).map_err(|error| error.0)?;
        self.spend(document.cascade_work);
        if self.failed() {
            return Ok(());
        }
        let sources = Sources {
            depth: self.sources.depth + 1,
            ..self.sources
        };
        let natural = natural_size(&document, sources, &mut Notes::default())?;
        let node = self.node(index);
        let Some(area) = area.or_else(|| picture_box(node, context, natural)) else {
            return Ok(());
        };
        let fit = view_box_transform(
            Rect::new(0.0, 0.0, natural.0, natural.1),
            node.attribute("preserveAspectRatio"),
            area.width(),
            area.height(),
        );
        let placement = context
            .transform
            .then(&Transform::translate(area.left, area.top))
            .then(&fit);
        let items = root_items(
            &document,
            sources,
            natural,
            &placement,
            self.canvas,
            &mut self.notes,
        );
        // Given up for its cost, not for being unreadable: so is this.
        let items = match items {
            Ok(items) => items,
            Err(why) => {
                self.fail(&why);
                return Ok(());
            }
        };
        let clip = Clip::to_shape(Shape::rect(area, &context.transform), FillRule::NonZero);
        out.extend(Group::clipped(items, clip).map(Item::Group));
        Ok(())
    }
}

fn is_drawable(name: &str) -> bool {
    is_shape(name)
        || matches!(
            name,
            "g" | "a" | "switch" | "svg" | "use" | "image" | "text"
        )
}
