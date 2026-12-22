//! Styles: the inherited properties computed from an element's attributes
//! and CSS, what lengths and transforms mean where the element stands,
//! and the small value forms (view boxes, angles) shared by the drawing.

use std::rc::Rc;

use super::document::Node;
use super::values::{self, Length, Unit};
use crate::draw::geom::{Point, Rect, Transform};
use crate::draw::paint::Color;
use crate::draw::raster::FillRule;
use crate::draw::stroke::{LineCap, LineJoin};

#[derive(Debug, Clone, PartialEq)]
pub enum PaintSpec {
    None,
    Color(Color),
    CurrentColor,
    Url(Rc<str>, Option<Rc<PaintSpec>>),
    /// The fill or stroke of the element a marker or `use` draws for.
    ContextFill,
    ContextStroke,
}

/// What a shape draws, in the order `paint-order` gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Fill,
    Stroke,
    Markers,
}

/// Where a line of text stands on its position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Start,
    Middle,
    End,
}

/// The inherited properties of text.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    /// `font-family`, as written.
    pub family: Rc<str>,
    pub weight: u16,
    pub italic: bool,
    /// In percent: 100 is normal, condensed below, expanded above.
    pub stretch: u16,
    pub anchor: Anchor,
    pub letter_spacing: f64,
    pub word_spacing: f64,
    pub preserve_space: bool,
    pub small_caps: bool,
    pub kerning: bool,
    pub right_to_left: bool,
    pub vertical: bool,
}

/// The inherited properties, computed.
#[derive(Debug, Clone)]
pub struct Style {
    pub fill: PaintSpec,
    pub fill_opacity: f32,
    pub fill_rule: FillRule,
    pub stroke: PaintSpec,
    pub stroke_width: f64,
    pub stroke_opacity: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f64,
    pub dashes: Option<Rc<[f64]>>,
    pub dash_offset: f64,
    pub color: Color,
    pub visible: bool,
    pub font_size: f64,
    pub clip_rule: FillRule,
    pub smooth_images: bool,
    pub paint_order: [Layer; 3],
    /// The markers at a path's start, middle vertices, and end.
    pub markers: [Option<Rc<str>>; 3],
    /// `color-interpolation-filters`: whether filters work in linear light.
    pub linear_filters: bool,
    /// `color-interpolation`: whether masks do.
    pub linear_masks: bool,
    pub text: Rc<TextStyle>,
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
            font_size: DEFAULT_FONT_SIZE,
            clip_rule: FillRule::NonZero,
            smooth_images: true,
            paint_order: [Layer::Fill, Layer::Stroke, Layer::Markers],
            markers: [None, None, None],
            linear_filters: true,
            linear_masks: false,
            text: Rc::new(TextStyle {
                family: Rc::from(""),
                weight: 400,
                italic: false,
                stretch: 100,
                anchor: Anchor::Start,
                letter_spacing: 0.0,
                word_spacing: 0.0,
                preserve_space: false,
                small_caps: false,
                kerning: true,
                right_to_left: false,
                vertical: false,
            }),
        }
    }
}

/// CSS's `medium`.
pub const DEFAULT_FONT_SIZE: f64 = 16.0;

/// Where an element is drawn: the map to device pixels, the viewport its
/// percentages refer to, and its style.
#[derive(Clone)]
pub struct Context {
    pub transform: Transform,
    pub viewport: (f64, f64),
    pub style: Style,
}

/// How a length is measured: across, down, or along the diagonal.
#[derive(Clone, Copy)]
pub enum Axis {
    X,
    Y,
    Diagonal,
}

/// The size `axis` measures in a `(width, height)`.
pub fn along(axis: Axis, (width, height): (f64, f64)) -> f64 {
    match axis {
        Axis::X => width,
        Axis::Y => height,
        Axis::Diagonal => ((width * width + height * height) / 2.0).sqrt(),
    }
}

impl Context {
    pub fn initial() -> Context {
        Context {
            transform: Transform::IDENTITY,
            viewport: (100.0, 100.0),
            style: Style::default(),
        }
    }

    /// The same place moved by `transform`.
    pub fn moved(&self, transform: &Transform) -> Context {
        Context {
            transform: self.transform.then(transform),
            ..self.clone()
        }
    }

    /// A length in user units, `em` being this context's font size.
    pub fn resolve(&self, length: Length, axis: Axis) -> f64 {
        self.resolve_at(length, axis, self.style.font_size)
    }

    fn resolve_at(&self, length: Length, axis: Axis, font_size: f64) -> f64 {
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
            Unit::Rem => value * DEFAULT_FONT_SIZE,
            Unit::Percent => value / 100.0 * along(axis, self.viewport),
        }
    }

    /// A geometry property (`x`, `r`, `width`): SVG 2 lets CSS set them.
    pub fn length_of(&self, node: &Node<'_>, name: &str, axis: Axis, default: f64) -> f64 {
        self.optional_length(node, name, axis).unwrap_or(default)
    }

    pub fn optional_length(&self, node: &Node<'_>, name: &str, axis: Axis) -> Option<f64> {
        let length = node.property(name).and_then(values::length)?;
        Some(self.resolve(length, axis))
    }
}

/// A coordinate of something measured in an element's box (a gradient, a
/// mask's region) or, with no box, in user units.
pub fn in_units(length: Length, axis: Axis, bounds: Option<Rect>, context: &Context) -> f64 {
    match (bounds, length.unit) {
        (None, _) => context.resolve(length, axis),
        (Some(_), Unit::Percent) => length.value / 100.0,
        (Some(_), _) => length.value,
    }
}

/// `x`, `y`, `width`, and `height` of a region (a mask's, a filter's) with
/// the specification's default of a tenth more on every side, in the
/// element's box or in user units.
pub fn region_of(
    lookup: &dyn Fn(&str) -> Option<Length>,
    bounds: Option<Rect>,
    context: &Context,
) -> Rect {
    let tenth = |tenths: f64| Length::new(tenths * 10.0, Unit::Percent);
    let part = |name: &str, axis: Axis, default: f64| {
        let length = lookup(name).unwrap_or(tenth(default));
        in_units(length, axis, bounds, context)
    };
    let region = Rect::new(
        part("x", Axis::X, -1.0),
        part("y", Axis::Y, -1.0),
        part("width", Axis::X, 12.0),
        part("height", Axis::Y, 12.0),
    );
    match bounds {
        Some(bounds) => Rect::new(
            bounds.left + region.left * bounds.width(),
            bounds.top + region.top * bounds.height(),
            region.width() * bounds.width(),
            region.height() * bounds.height(),
        ),
        None => region,
    }
}

pub fn view_box(node: &Node<'_>) -> Option<Rect> {
    let numbers = values::numbers(node.attribute("viewBox")?);
    match numbers.as_slice() {
        [x, y, width, height]
            if *width > 0.0 && *height > 0.0 && numbers.iter().all(|part| part.is_finite()) =>
        {
            Some(Rect::new(*x, *y, *width, *height))
        }
        _ => None,
    }
}

/// The map from a view box to a viewport `width` by `height` at the origin.
pub fn view_box_transform(
    view_box: Rect,
    aspect: Option<&str>,
    width: f64,
    height: f64,
) -> Transform {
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
    let share = |low: &str, high: &str| {
        if align.contains(low) {
            0.0
        } else if align.contains(high) {
            1.0
        } else {
            0.5
        }
    };
    Transform::translate(
        spare_x * share("xMin", "xMax"),
        spare_y * share("YMin", "YMax"),
    )
    .then(&Transform::scale(scale, scale))
    .then(&Transform::translate(-view_box.left, -view_box.top))
}

/// A number, or a percentage as a fraction (opacities, stop offsets).
pub fn fraction(text: &str) -> Option<f32> {
    let text = text.trim();
    let value = match text.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f32>().ok()? / 100.0,
        None => text.parse::<f32>().ok()?,
    };
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}

pub fn paint_spec(text: &str) -> Option<PaintSpec> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("none") {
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
        let reference = Rc::from(rest[..close].trim().trim_matches(['"', '\'']));
        let fallback = rest[close + 1..].trim();
        // A fallback is a colour, `none`, or `currentColor`: another
        // `url(...)` is not one.
        let fallback = (!fallback.is_empty() && !fallback.starts_with("url("))
            .then(|| paint_spec(fallback).map(Rc::new))
            .flatten();
        return Some(PaintSpec::Url(reference, fallback));
    }
    values::color(text).map(PaintSpec::Color)
}

/// The element's inherited properties, from its parent's and its own.
pub fn compute_style(node: &Node<'_>, context: &Context) -> Style {
    let parent = &context.style;
    let mut style = parent.clone();
    let own = |name: &str| node.property(name).filter(|value| *value != "inherit");
    if let Some(value) = own("font-size").or_else(|| shorthand(node).map(|font| font.size)) {
        let size = match value {
            "xx-small" => Some(9.0),
            "x-small" => Some(10.0),
            "small" => Some(13.0),
            "medium" => Some(16.0),
            "large" => Some(18.0),
            "x-large" => Some(24.0),
            "xx-large" => Some(32.0),
            "smaller" => Some(parent.font_size / 1.2),
            "larger" => Some(parent.font_size * 1.2),
            _ => values::length(value).map(|length| match length.unit {
                Unit::Percent => parent.font_size * length.value / 100.0,
                _ => context.resolve(length, Axis::Diagonal),
            }),
        };
        if let Some(size) = size.filter(|size| *size >= 0.0 && size.is_finite()) {
            style.font_size = size;
        }
    }
    // The rest measures `em` by the element's own font size.
    let font_size = style.font_size;
    let measure = |length| context.resolve_at(length, Axis::Diagonal, font_size);
    if let Some(color) = own("color").and_then(values::color) {
        style.color = color;
    }
    for (name, target) in [("fill", &mut style.fill), ("stroke", &mut style.stroke)] {
        if let Some(spec) = own(name).and_then(paint_spec) {
            *target = spec;
        }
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
        style.stroke_width = measure(value).max(0.0);
    }
    match own("stroke-linecap") {
        Some("butt") => style.cap = LineCap::Butt,
        Some("round") => style.cap = LineCap::Round,
        Some("square") => style.cap = LineCap::Square,
        _ => {}
    }
    match own("stroke-linejoin") {
        Some("miter" | "arcs") => style.join = LineJoin::Miter,
        Some("miter-clip") => style.join = LineJoin::MiterClip,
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
            style.dashes = Some(lengths.into_iter().map(measure).collect());
        }
    }
    if let Some(value) = own("stroke-dashoffset").and_then(values::length) {
        style.dash_offset = measure(value);
    }
    match own("visibility") {
        Some("hidden" | "collapse") => style.visible = false,
        Some("visible") => style.visible = true,
        _ => {}
    }
    if let Some(value) = own("paint-order") {
        style.paint_order = paint_order(value);
    }
    // `marker` (CSS only) sets all three.
    let marker = |value: &str| (value != "none").then(|| Rc::from(value));
    if let Some(value) = node
        .css_property("marker")
        .filter(|value| *value != "inherit")
    {
        let reference: Option<Rc<str>> = marker(value);
        style.markers = [reference.clone(), reference.clone(), reference];
    }
    for (slot, name) in ["marker-start", "marker-mid", "marker-end"]
        .iter()
        .enumerate()
    {
        if let Some(value) = own(name) {
            style.markers[slot] = marker(value);
        }
    }
    match own("image-rendering") {
        Some("optimizeSpeed" | "pixelated" | "crisp-edges") => style.smooth_images = false,
        Some("auto" | "optimizeQuality" | "smooth") => style.smooth_images = true,
        _ => {}
    }
    if let Some(value) = own("color-interpolation-filters") {
        style.linear_filters = !value.eq_ignore_ascii_case("sRGB");
    }
    if let Some(value) = own("color-interpolation") {
        style.linear_masks = value.eq_ignore_ascii_case("linearRGB");
    }
    let text = text_style(node, &parent.text, &measure);
    if text != *parent.text {
        style.text = Rc::new(text);
    }
    style
}

/// The layers named, in order, then the rest in the usual order; anything
/// else (or a repeat) is the usual order.
fn paint_order(value: &str) -> [Layer; 3] {
    let usual = [Layer::Fill, Layer::Stroke, Layer::Markers];
    let mut order: Vec<Layer> = Vec::with_capacity(3);
    for word in value.split_whitespace() {
        let layer = match word {
            "fill" => Layer::Fill,
            "stroke" => Layer::Stroke,
            "markers" => Layer::Markers,
            _ => return usual,
        };
        if order.contains(&layer) {
            return usual;
        }
        order.push(layer);
    }
    for layer in usual {
        if !order.contains(&layer) {
            order.push(layer);
        }
    }
    [order[0], order[1], order[2]]
}

/// What CSS's `font` shorthand holds: `italic bold 12px/1.5 Arial, sans`.
struct Shorthand<'a> {
    before: &'a str,
    size: &'a str,
    family: &'a str,
}

fn shorthand<'n>(node: &'n Node<'_>) -> Option<Shorthand<'n>> {
    let text = node.css_property("font")?;
    let is_size = |word: &str| {
        word.starts_with(|ch: char| ch.is_ascii_digit() || ch == '.')
            && !word.bytes().all(|byte| byte.is_ascii_digit())
            || matches!(
                word,
                "small" | "medium" | "large" | "x-small" | "x-large" | "xx-small" | "xx-large"
            )
    };
    let word = text.split_whitespace().find(|word| is_size(word))?;
    let at = word.as_ptr() as usize - text.as_ptr() as usize;
    Some(Shorthand {
        before: &text[..at],
        size: word.split('/').next().unwrap_or(word),
        family: text[at + word.len()..].trim(),
    })
}

fn weight_of(value: &str, parent: u16) -> Option<u16> {
    match value {
        "normal" => Some(400),
        "bold" => Some(700),
        // The steps of CSS Fonts 4.
        "bolder" => Some(match parent {
            0..350 => 400,
            350..550 => 700,
            _ => 900,
        }),
        "lighter" => Some(match parent {
            0..550 => 100,
            550..750 => 400,
            _ => 700,
        }),
        _ => value
            .parse::<f64>()
            .ok()
            .filter(|weight| (1.0..=1000.0).contains(weight))
            .map(|weight| weight as u16),
    }
}

fn stretch_of(value: &str) -> Option<u16> {
    Some(match value {
        "normal" => 100,
        "ultra-condensed" => 50,
        "extra-condensed" => 62,
        "condensed" | "narrower" => 75,
        "semi-condensed" => 87,
        "semi-expanded" => 112,
        "expanded" | "wider" => 125,
        "extra-expanded" => 150,
        "ultra-expanded" => 200,
        _ => return None,
    })
}

fn text_style(node: &Node<'_>, parent: &TextStyle, measure: &dyn Fn(Length) -> f64) -> TextStyle {
    let own = |name: &str| node.property(name).filter(|value| *value != "inherit");
    let mut style = parent.clone();
    if let Some(font) = shorthand(node) {
        style.family = Rc::from(font.family);
        style.weight = 400;
        style.italic = false;
        for word in font.before.split_whitespace() {
            style.italic |= matches!(word, "italic" | "oblique");
            if word != "normal"
                && let Some(weight) = weight_of(word, parent.weight)
            {
                style.weight = weight;
            }
        }
    }
    if let Some(value) = own("font-family") {
        style.family = Rc::from(value);
    }
    if let Some(weight) = own("font-weight").and_then(|value| weight_of(value, parent.weight)) {
        style.weight = weight;
    }
    if let Some(value) = own("font-style") {
        style.italic = value == "italic" || value.starts_with("oblique");
    }
    if let Some(stretch) = own("font-stretch").and_then(stretch_of) {
        style.stretch = stretch;
    }
    match own("text-anchor") {
        Some("start") => style.anchor = Anchor::Start,
        Some("middle") => style.anchor = Anchor::Middle,
        Some("end") => style.anchor = Anchor::End,
        _ => {}
    }
    for (name, target) in [
        ("letter-spacing", &mut style.letter_spacing),
        ("word-spacing", &mut style.word_spacing),
    ] {
        match own(name) {
            Some("normal") => *target = 0.0,
            Some(value) => {
                if let Some(length) = values::length(value) {
                    *target = measure(length);
                }
            }
            None => {}
        }
    }
    // `white-space` wins over the older `xml:space`.
    match node.attribute("xml:space") {
        Some("preserve") => style.preserve_space = true,
        Some("default") => style.preserve_space = false,
        _ => {}
    }
    match own("white-space") {
        Some("pre" | "pre-wrap" | "break-spaces") => style.preserve_space = true,
        Some("normal" | "nowrap" | "pre-line") => style.preserve_space = false,
        _ => {}
    }
    if let Some(value) = own("font-variant").or_else(|| own("font-variant-caps")) {
        style.small_caps = value.contains("small-caps");
    }
    match (own("font-kerning"), own("kerning")) {
        (Some("none"), _) => style.kerning = false,
        (Some(_), _) => style.kerning = true,
        (None, Some("auto")) => style.kerning = true,
        // SVG 1.1's `kerning` as a length turns the font's own off.
        (None, Some(_)) => style.kerning = false,
        _ => {}
    }
    if let Some(value) = own("direction") {
        style.right_to_left = value == "rtl";
    }
    if let Some(value) = own("writing-mode") {
        style.vertical = value.starts_with("vertical") || value.starts_with("tb");
    }
    style
}

/// An element's `transform` (CSS's property or the attribute) about its
/// `transform-origin`; `origin` is where that is when it is not given.
pub fn transform_of(node: &Node<'_>, context: &Context, origin: Point) -> Transform {
    let Some(transform) = node.property("transform").and_then(values::transform_list) else {
        return Transform::IDENTITY;
    };
    let origin = node
        .property("transform-origin")
        .map_or(origin, |text| transform_origin(text, context));
    about(origin, transform)
}

/// `transform` with `origin` as its fixed point.
pub fn about(origin: Point, transform: Transform) -> Transform {
    if origin == Point::default() {
        return transform;
    }
    Transform::translate(origin.x, origin.y)
        .then(&transform)
        .then(&Transform::translate(-origin.x, -origin.y))
}

/// A `transform-origin` (`50% 50%`, `left top`, `10px 20px`) in user
/// units, percentages of the viewport.
pub fn transform_origin(text: &str, context: &Context) -> Point {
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
            "center" => pending.push(Some(Length::new(50.0, Unit::Percent))),
            other => pending.push(values::length(other)),
        }
    }
    // Lengths and `center` fill x, then y, in the order written.
    for length in pending {
        let axis = if x.is_none() { Axis::X } else { Axis::Y };
        let value = length.map_or(0.0, |length| context.resolve(length, axis));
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
pub fn conditions_pass(node: &Node<'_>) -> bool {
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

/// An angle (`45`, `45deg`, `0.5turn`, `1rad`, `50grad`) in degrees.
pub fn angle_of(text: &str) -> Option<f64> {
    let text = text.trim();
    let units = [
        ("deg", 1.0),
        ("grad", 0.9),
        ("rad", 180.0 / std::f64::consts::PI),
        ("turn", 360.0),
        ("", 1.0),
    ];
    let (number, factor) = units
        .iter()
        .find_map(|(unit, factor)| Some((text.strip_suffix(unit)?, factor)))?;
    number
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| value * factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_shorthand_is_taken_apart() {
        let document = super::super::document::Document::parse(
            "<svg style=\"font: italic 600 12px/1.5 'Open Sans', serif\"/>",
        )
        .expect("an svg");
        let style = compute_style(&document.nodes[0], &Context::initial());
        assert_eq!(style.font_size, 12.0);
        assert_eq!(style.text.weight, 600);
        assert!(style.text.italic);
        assert_eq!(style.text.family.as_ref(), "'Open Sans', serif");
    }

    #[test]
    fn a_view_box_is_fitted_by_its_aspect() {
        let square = Rect::new(0.0, 0.0, 10.0, 10.0);
        let map = view_box_transform(square, None, 40.0, 20.0);
        assert_eq!(map.apply(Point::default()), Point::new(10.0, 0.0));
        let map = view_box_transform(square, Some("xMaxYMin slice"), 40.0, 20.0);
        assert_eq!(map.apply(Point::default()), Point::default());
    }

    #[test]
    fn angles_take_every_unit() {
        assert_eq!(angle_of("0.5turn"), Some(180.0));
        assert_eq!(angle_of("100grad"), Some(90.0));
        assert_eq!(angle_of("30"), Some(30.0));
        assert_eq!(angle_of("x"), None);
    }
}
