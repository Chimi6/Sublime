//! `filter`: the filter elements and CSS filter functions an element
//! names, turned into the steps `draw::filter` runs, with every length in
//! device pixels.

use crate::map::HashMap;

use super::document::{Node, TEXT_NODE};
use super::scene::Builder;
use super::style::{Axis, Context, angle_of, fraction, in_units, region_of};
use super::values::{self, Length, Unit};
use crate::draw::blend::Blend;
use crate::draw::filter::{
    EdgeMode, Effect, Filtered, Input, Light, Operator, Step, layers, normalized, simplify,
    to_linear,
};
use crate::draw::geom::{Point, Rect, Transform};
use crate::draw::list::{Item, bounds_of};
use crate::draw::paint::{Color, premultiply};
use crate::draw::raster::Region;
use crate::limits::DRAW_FILTER;

/// The most steps one element's filters may have.
const MAX_STEPS: usize = 256;

/// The largest region worked out exactly, in device pixels.
const FAR: f64 = 1e6;

/// The deviation, in pixels, of a blur worked out at a lower resolution
/// when it is a filter's last step: nothing finer is left to see. And the
/// most times lower, for the edges the filter's region cuts.
const BLUR_KEPT: f64 = 10.0;
const BLUR_COARSEST: f64 = 0.25;

/// The steps being put together.
struct Chain {
    steps: Vec<Step>,
    /// What the next filter takes as its source: the drawing, or what the
    /// filter before it made.
    source: Input,
    /// How far, in pixels, a pixel of the source may show from its place.
    reach: f64,
    /// Whether a step moves pixels farther than `reach` can say.
    unbounded: bool,
}

impl Chain {
    fn new() -> Chain {
        Chain {
            steps: Vec::new(),
            source: Input::Source,
            reach: 0.0,
            unbounded: false,
        }
    }

    fn push(&mut self, effect: Effect, inputs: Vec<Input>, region: Region, linear: bool) -> Input {
        self.steps.push(Step {
            effect,
            inputs,
            region,
            linear,
        });
        Input::Step(self.steps.len() - 1)
    }

    /// The floats it takes to run on `region`, as few rows at a time as
    /// is worth while.
    fn floats(&self, region: Region) -> f64 {
        let mut rows = region.height as f64;
        if !self.unbounded {
            rows = rows.min(4.0 * self.reach + 64.0);
        }
        rows * region.width as f64 * 4.0 * layers(&self.steps) as f64
    }

    /// How much coarser it may be without a change that shows.
    fn needless_detail(&self) -> f64 {
        match self.steps.last().map(|step| &step.effect) {
            Some(Effect::Blur(x, y)) => (BLUR_KEPT / x.min(*y)).clamp(BLUR_COARSEST, 1.0),
            _ => 1.0,
        }
    }

    /// The source's alpha alone, as black.
    fn source_alpha(&mut self, region: Region) -> Input {
        if self.source == Input::Source {
            return Input::SourceAlpha;
        }
        let matrix = tinted(Color::BLACK);
        self.push(
            Effect::ColorMatrix(Box::new(matrix)),
            vec![self.source],
            region,
            false,
        )
    }

    /// A shadow of `input` under it.
    #[allow(clippy::too_many_arguments)]
    fn drop_shadow(
        &mut self,
        input: Input,
        (dx, dy): (f64, f64),
        (blur_x, blur_y): (f64, f64),
        color: Color,
        region: Region,
        linear: bool,
    ) -> Input {
        let shadow = self.push(
            Effect::ColorMatrix(Box::new(tinted(in_light(color, linear)))),
            vec![input],
            region,
            linear,
        );
        let blurred = self.push(Effect::Blur(blur_x, blur_y), vec![shadow], region, linear);
        let moved = self.push(Effect::Offset(dx, dy), vec![blurred], region, linear);
        self.reach += 3.0 * blur_x.max(blur_y) + dx.abs().max(dy.abs()) + 2.0;
        self.push(Effect::Merge, vec![moved, input], region, linear)
    }
}

/// The matrix that gives a picture one colour and keeps its shape.
fn tinted(color: Color) -> [f32; 20] {
    let mut matrix = [0.0; 20];
    matrix[4] = color.red;
    matrix[9] = color.green;
    matrix[14] = color.blue;
    matrix[18] = color.alpha;
    matrix
}

fn in_light(color: Color, linear: bool) -> Color {
    if !linear {
        return color;
    }
    Color {
        red: to_linear(color.red),
        green: to_linear(color.green),
        blue: to_linear(color.blue),
        alpha: color.alpha,
    }
}

/// `value`'s parts: each a function's name and its arguments
/// (`url(#a) blur(2px)`).
fn functions(value: &str) -> Vec<(&str, &str)> {
    let mut parts = Vec::new();
    let mut rest = value.trim();
    while let Some(open) = rest.find('(') {
        let Some(end) = super::css::closing_parenthesis(&rest[open + 1..]) else {
            break;
        };
        let inner = &rest[open + 1..open + 1 + end];
        parts.push((rest[..open].trim(), inner.trim()));
        rest = &rest[open + end + 2..];
    }
    parts
}

/// The upright grid a filter works on, and the map from it to the device.
#[derive(Clone, Copy)]
struct Grid {
    /// From user space to the grid's pixels: a scale and a shift.
    transform: Transform,
    placement: Option<Transform>,
}

impl Grid {
    /// The device's own grid when `transform` is upright; one at its scale
    /// otherwise. `shrink` makes it coarser.
    fn of(transform: &Transform, shrink: f64) -> Option<Grid> {
        let is_upright =
            transform.b == 0.0 && transform.c == 0.0 && transform.a > 0.0 && transform.d > 0.0;
        if is_upright && shrink == 1.0 {
            return Some(Grid {
                transform: *transform,
                placement: None,
            });
        }
        let scale_x = transform.a.hypot(transform.b) * shrink;
        let scale_y = transform.c.hypot(transform.d) * shrink;
        let upright = Transform::scale(scale_x, scale_y);
        Some(Grid {
            transform: upright,
            placement: Some(transform.then(&upright.invert()?)),
        })
    }

    /// How many pixels a user unit is toward the eye.
    fn depth(&self) -> f64 {
        (self.transform.a + self.transform.d) / 2.0
    }

    /// Lengths across and down in the grid's pixels.
    fn scaled(&self, x: f64, y: f64) -> (f64, f64) {
        (x * self.transform.a, y * self.transform.d)
    }

    fn region(&self, rect: Rect) -> Region {
        let rect = rect.transformed(&self.transform);
        // Rounding must not take in a pixel an edge only just touches.
        Region::around(
            (rect.left + 1e-3).max(-FAR),
            (rect.top + 1e-3).max(-FAR),
            (rect.right - 1e-3).min(FAR),
            (rect.bottom - 1e-3).min(FAR),
        )
    }
}

fn region_rect(region: Region) -> Rect {
    Rect::new(
        f64::from(region.left),
        f64::from(region.top),
        region.width as f64,
        region.height as f64,
    )
}

fn grown(rect: Rect, by: f64) -> Rect {
    Rect {
        left: rect.left - by,
        top: rect.top - by,
        right: rect.right + by,
        bottom: rect.bottom + by,
    }
}

impl Builder<'_, '_> {
    /// Builds `content` and puts it through the filters `value` names.
    pub fn filtered(
        &mut self,
        value: &str,
        index: usize,
        context: &Context,
        content: impl FnOnce(&mut Self, &Context, &mut Vec<Item>),
    ) -> Vec<Item> {
        self.filters_open += 1;
        // Once: it is built where the filters want it, in one of two places.
        let mut content = Some(content);
        let mut content = |builder: &mut Self, context: &Context, items: &mut Vec<Item>| {
            if let Some(content) = content.take() {
                content(builder, context, items);
            }
        };
        let items = self.filtered_inside(value, index, context, &mut content);
        self.filters_open -= 1;
        items
    }

    fn filtered_inside(
        &mut self,
        value: &str,
        index: usize,
        context: &Context,
        content: &mut dyn FnMut(&mut Self, &Context, &mut Vec<Item>),
    ) -> Vec<Item> {
        let allowance = DRAW_FILTER >> (self.filters_open - 1).min(16);
        let mut parts = functions(value);
        let mut missing = false;
        parts.retain(|(name, argument)| {
            if *name != "url" {
                return true;
            }
            let target = self.document.reference(argument);
            let is_filter = target.is_some_and(|at| self.node(at).name == "filter");
            missing |= !is_filter;
            is_filter
        });
        let mut items = Vec::new();
        // One function that does not read makes the whole list invalid.
        let is_valid = |(name, argument): &(&str, &str)| {
            *name == "url" || self.read_function(name, argument, context).is_some()
        };
        if !parts.iter().all(is_valid) {
            self.notes
                .add("a CSS filter that cannot be read is not applied");
            missing = true;
        }
        // A reference to no filter leaves the element as it is (CSS
        // Filter Effects, and the browsers).
        if missing || parts.is_empty() {
            content(self, context, &mut items);
            return items;
        }
        let has_element = parts.iter().any(|(name, _)| *name == "url");
        let mut bounds = Rect::EMPTY;
        if has_element {
            bounds = self.object_bounds(index, context, &Transform::IDENTITY);
        }
        let Some(mut grid) = Grid::of(&context.transform, 1.0) else {
            return items;
        };
        let mut plan = self.plan(&parts, bounds, context, &grid);
        for _ in 0..3 {
            let Some((chain, region)) = &plan else {
                return items;
            };
            let floats = chain.floats(*region);
            let needless = chain.needless_detail();
            let is_too_large = floats * needless * needless > allowance as f64;
            if !is_too_large && needless > 0.8 {
                break;
            }
            // Coarser, and scaled up after.
            let shrink = if is_too_large {
                (allowance as f64 / floats).sqrt() * 0.95
            } else {
                needless
            };
            let Some(coarser) = Grid::of(&grid.transform, shrink) else {
                return items;
            };
            grid = Grid {
                transform: coarser.transform,
                placement: match (grid.placement, coarser.placement) {
                    (Some(outer), Some(inner)) => Some(outer.then(&inner)),
                    (outer, inner) => outer.or(inner),
                },
            };
            if is_too_large {
                self.notes
                    .add("a filter over a very large area is worked out at a lower resolution");
            }
            plan = self.plan(&parts, bounds, context, &grid);
        }
        let Some((chain, mut region)) = plan else {
            return items;
        };
        let inner = Context {
            transform: grid.transform,
            ..context.clone()
        };
        let canvas = std::mem::replace(&mut self.canvas, region_rect(region));
        content(self, &inner, &mut items);
        self.canvas = canvas;
        if !has_element {
            // Functions have no region of their own: what the element
            // draws, and as far as they can spread it.
            let drawn = grown(bounds_of(&items), chain.reach);
            region = region.intersect(&Region::around(
                drawn.left,
                drawn.top,
                drawn.right,
                drawn.bottom,
            ));
        }
        if region.is_empty() || self.failed() {
            return Vec::new();
        }
        self.spend(region.width as u64 * region.height as u64 / 64);
        let rect = region_rect(region);
        let bounds = grid
            .placement
            .map_or(rect, |placement| rect.transformed(&placement));
        vec![Item::Filtered(Box::new(Filtered {
            items,
            steps: chain.steps,
            region,
            placement: grid.placement,
            bounds,
            reach: (!chain.unbounded).then_some(chain.reach.ceil() as usize + 1),
            allowance,
            result: Default::default(),
        }))]
    }

    /// The steps of every filter named, and the pixels they work on.
    /// `None` when nothing would show.
    fn plan(
        &mut self,
        parts: &[(&str, &str)],
        bounds: Rect,
        context: &Context,
        grid: &Grid,
    ) -> Option<(Chain, Region)> {
        let mut chain = Chain::new();
        let mut whole = Rect::EMPTY;
        for (name, argument) in parts {
            if *name == "url" {
                let index = self.document.reference(argument)?;
                let region = self.filter_element(&mut chain, index, bounds, context, grid)?;
                whole = whole.union(&region_rect(region));
            } else {
                let everywhere = Region::around(-FAR, -FAR, FAR, FAR);
                whole = whole.union(&region_rect(everywhere));
                self.filter_function(&mut chain, name, argument, everywhere, context, grid);
            }
        }
        if chain.steps.len() > MAX_STEPS {
            self.fail(super::scene::TOO_MUCH);
            return None;
        }
        if !chain.unbounded {
            // Only what can reach the canvas is worked out.
            let seen = match grid.placement {
                Some(placement) => self.canvas.transformed(&placement.invert()?),
                None => self.canvas,
            };
            if seen.is_finite() {
                whole = whole.intersect(&grown(seen, chain.reach.ceil() + 1.0));
            }
        }
        let region = Region::around(whole.left, whole.top, whole.right, whole.bottom);
        simplify(&mut chain.steps, region);
        (!region.is_empty()).then_some((chain, region))
    }

    /// Appends the steps of the `filter` element at `index`; its region.
    fn filter_element(
        &mut self,
        chain: &mut Chain,
        index: usize,
        bounds: Rect,
        context: &Context,
        grid: &Grid,
    ) -> Option<Region> {
        // Attributes may come from a template.
        let mut links = vec![index];
        while links.len() < 16
            && let Some(next) = self
                .node(links[links.len() - 1])
                .href()
                .and_then(|href| self.document.reference(href))
            && self.node(next).name == "filter"
            && !links.contains(&next)
        {
            links.push(next);
        }
        let attribute = |name: &str| {
            links
                .iter()
                .find_map(|link| self.node(*link).attribute(name))
        };
        let in_box = attribute("filterUnits") != Some("userSpaceOnUse");
        let steps_in_box = attribute("primitiveUnits") == Some("objectBoundingBox");
        if (in_box || steps_in_box) && bounds.is_flat() {
            return None;
        }
        let lookup = |name: &str| attribute(name).and_then(values::length);
        let region = region_of(&lookup, in_box.then_some(bounds), context);
        if region.is_empty() {
            return None;
        }
        let owner = links
            .iter()
            .copied()
            .find(|link| {
                let children = &self.node(*link).children;
                children
                    .iter()
                    .any(|child| self.node(*child).name.starts_with("fe"))
            })
            .unwrap_or(index);
        let mut primitives = Primitives {
            grid: *grid,
            context,
            box_units: steps_in_box.then_some(bounds),
            filter_region: region,
            named: HashMap::new(),
            regions: Vec::new(),
            last: None,
            first_step: chain.steps.len(),
        };
        for child in &self.node(owner).children {
            let node = self.node(*child);
            if node.name == TEXT_NODE || !node.name.starts_with("fe") {
                continue;
            }
            self.primitive(chain, &mut primitives, *child);
            if chain.steps.len() > MAX_STEPS {
                break;
            }
        }
        // A filter of no steps makes nothing.
        chain.source = primitives.last.unwrap_or(Input::Nothing);
        if primitives.last.is_none() || !matches!(chain.source, Input::Step(_)) {
            let whole = grid.region(region);
            chain.source = chain.push(Effect::Merge, vec![chain.source], whole, false);
        }
        Some(grid.region(region))
    }

    /// Appends what one filter primitive does.
    fn primitive(&mut self, chain: &mut Chain, state: &mut Primitives<'_>, index: usize) {
        let node = self.node(index);
        self.spend(64);
        let linear = std::iter::successors(Some(index), |at| self.node(*at).parent)
            .find_map(|at| self.node(at).property("color-interpolation-filters"))
            .is_none_or(|value| !value.eq_ignore_ascii_case("sRGB"));
        let whole = state.grid.region(state.filter_region);
        let grid = state.grid;
        let first = state.input(self, chain, node.attribute("in"), whole);
        let mut inputs = vec![first];
        let number = |name: &str, default: f64| {
            node.attribute(name)
                .and_then(|text| text.trim().parse::<f64>().ok())
                .filter(|value| value.is_finite())
                .unwrap_or(default)
        };
        // One number for both directions, or one for each.
        let pair = |name: &str, default: f64| {
            let numbers = node
                .attribute(name)
                .map(values::numbers)
                .unwrap_or_default();
            match numbers.as_slice() {
                [both] => (*both, *both),
                [x, y] => (*x, *y),
                _ => (default, default),
            }
        };
        let effect = match node.name.as_ref() {
            "feGaussianBlur" => {
                let (x, y) = pair("stdDeviation", 0.0);
                let (x, y) = state.lengths(x, y);
                // A negative deviation turns the whole blur off.
                let (x, y) = if x < 0.0 || y < 0.0 {
                    (0.0, 0.0)
                } else {
                    (x, y)
                };
                chain.reach += 3.0 * x.max(y) + 2.0;
                Effect::Blur(x, y)
            }
            "feOffset" => {
                let (dx, dy) = state.lengths(number("dx", 0.0), number("dy", 0.0));
                chain.reach += dx.abs().max(dy.abs()) + 1.0;
                Effect::Offset(dx, dy)
            }
            "feDropShadow" => {
                let offset = state.lengths(number("dx", 2.0), number("dy", 2.0));
                let (x, y) = pair("stdDeviation", 2.0);
                let blur = state.lengths(x.max(0.0), y.max(0.0));
                let color = self.effect_color(index, "flood-color", Color::BLACK);
                let region = state.region_of(node, &inputs, chain);
                let shown = region.intersect(&whole);
                let shadow = chain.drop_shadow(first, offset, blur, color, shown, linear);
                state.finish(node, shadow, region);
                return;
            }
            "feFlood" => {
                inputs.clear();
                let color = self.effect_color(index, "flood-color", Color::BLACK);
                Effect::Flood(premultiply(in_light(color, linear), 1.0))
            }
            "feMerge" => {
                inputs.clear();
                let region = whole;
                for child in &node.children {
                    let child = self.node(*child);
                    if child.name == "feMergeNode" {
                        inputs.push(state.input(self, chain, child.attribute("in"), region));
                    }
                }
                Effect::Merge
            }
            "feBlend" => {
                inputs.push(state.input(self, chain, node.attribute("in2"), whole));
                let mode = node
                    .attribute("mode")
                    .and_then(Blend::parse)
                    .filter(|mode| *mode != Blend::PlusLighter);
                Effect::Blend(mode.unwrap_or_default())
            }
            "feComposite" => {
                inputs.push(state.input(self, chain, node.attribute("in2"), whole));
                let factor = |name: &str| number(name, 0.0) as f32;
                Effect::Composite(match node.attribute("operator") {
                    Some("in") => Operator::In,
                    Some("out") => Operator::Out,
                    Some("atop") => Operator::Atop,
                    Some("xor") => Operator::Xor,
                    Some("lighter") => Operator::Lighter,
                    Some("arithmetic") => Operator::Arithmetic([
                        factor("k1"),
                        factor("k2"),
                        factor("k3"),
                        factor("k4"),
                    ]),
                    _ => Operator::Over,
                })
            }
            "feColorMatrix" => Effect::ColorMatrix(Box::new(color_matrix(node))),
            "feComponentTransfer" => {
                let mut curves = Box::new([[0.0f32; 256]; 4]);
                for (channel, name) in ["feFuncR", "feFuncG", "feFuncB", "feFuncA"]
                    .iter()
                    .enumerate()
                {
                    // The last of several counts.
                    let function = node
                        .children
                        .iter()
                        .rev()
                        .map(|child| self.node(*child))
                        .find(|child| child.name == *name);
                    curves[channel] = transfer_curve(function);
                }
                Effect::Transfer(curves)
            }
            "feMorphology" => {
                let (x, y) = pair("radius", 0.0);
                let (x, y) = (x.max(0.0), y.max(0.0));
                let (radius_x, radius_y) = state.lengths(x, y);
                let radius_x = radius_x.min(FAR);
                let radius_y = radius_y.min(FAR);
                chain.reach += radius_x.max(radius_y) + 1.0;
                Effect::Morphology {
                    radius_x,
                    radius_y,
                    dilate: node.attribute("operator") == Some("dilate"),
                }
            }
            "feTile" => {
                chain.unbounded = true;
                Effect::Tile(state.region_made_by(first, chain))
            }
            "feTurbulence" => {
                inputs.clear();
                let (x, y) = pair("baseFrequency", 0.0);
                let Some(inverse) = grid.transform.invert().filter(|_| x >= 0.0 && y >= 0.0) else {
                    return;
                };
                let stitches = node.attribute("stitchTiles") == Some("stitch");
                Effect::Turbulence {
                    inverse,
                    frequency: (x, y),
                    // Octaves past the ninth are finer than eight bits show.
                    octaves: match number("numOctaves", 1.0) {
                        octaves if octaves < 0.0 => 1,
                        octaves => octaves.min(9.0) as u32,
                    },
                    seed: number("seed", 0.0).trunc() as i32,
                    fractal: node.attribute("type") == Some("fractalNoise"),
                    stitch: stitches.then(|| {
                        region_rect(state.region_of(node, &[], chain)).transformed(&inverse)
                    }),
                }
            }
            "feConvolveMatrix" => match convolution(node, &number) {
                Some(effect) => {
                    if let Effect::Convolve { columns, rows, .. } = &effect {
                        chain.reach += (*columns).max(*rows) as f64;
                    }
                    effect
                }
                // One that is not valid does nothing.
                None => Effect::Merge,
            },
            "feDisplacementMap" => {
                inputs.push(state.input(self, chain, node.attribute("in2"), whole));
                let scale = number("scale", 0.0);
                let (scale_x, scale_y) = state.lengths(scale, scale);
                chain.reach += scale_x.abs().max(scale_y.abs());
                let channel = |name: &str| match node.attribute(name) {
                    Some("R") => 0,
                    Some("G") => 1,
                    Some("B") => 2,
                    _ => 3,
                };
                Effect::Displace {
                    scale_x,
                    scale_y,
                    channels: (channel("xChannelSelector"), channel("yChannelSelector")),
                }
            }
            "feImage" => {
                inputs.clear();
                Effect::Drawing(self.filter_image(index, state))
            }
            "feDiffuseLighting" | "feSpecularLighting" => {
                chain.reach += 1.0;
                let is_specular = node.name == "feSpecularLighting";
                let light = node
                    .children
                    .iter()
                    .find_map(|child| light(self.node(*child), &grid));
                let color = self.effect_color(index, "lighting-color", Color::rgb(255, 255, 255));
                let color = in_light(color, linear);
                let constant = if is_specular {
                    number("specularConstant", 1.0)
                } else {
                    number("diffuseConstant", 1.0)
                };
                let exponent = number("specularExponent", 1.0);
                match light {
                    Some(light) if (0.0..=128.0).contains(&exponent) => Effect::Lighting {
                        light,
                        surface_scale: (number("surfaceScale", 1.0) * grid.depth()) as f32,
                        constant: constant.max(0.0) as f32,
                        exponent: is_specular.then_some(exponent as f32),
                        color: [color.red, color.green, color.blue],
                    },
                    _ => {
                        inputs.clear();
                        Effect::Merge
                    }
                }
            }
            _ => {
                self.notes
                    .add("a filter step SVG does not define is passed over");
                return;
            }
        };
        let region = state.region_of(node, &inputs, chain);
        let made = chain.push(effect, inputs, region.intersect(&whole), linear);
        state.finish(node, made, region);
    }

    /// `flood-color` or `lighting-color` with its opacity.
    fn effect_color(&self, index: usize, name: &str, default: Color) -> Color {
        let node = self.node(index);
        let own = std::iter::successors(Some(index), |at| self.node(*at).parent)
            .map(|at| self.node(at).property(name))
            .find(|value| *value != Some("inherit"))
            .flatten();
        let mut color = match own {
            Some(value) if value.eq_ignore_ascii_case("currentcolor") => {
                self.inherited_color(index)
            }
            Some(value) => values::color(value).unwrap_or(default),
            None => default,
        };
        if name == "flood-color" {
            let opacity = node.property("flood-opacity").and_then(fraction);
            color.alpha *= opacity.unwrap_or(1.0);
        }
        color
    }

    /// What an `feImage` shows: an element of the file, or a picture.
    fn filter_image(&mut self, index: usize, state: &Primitives<'_>) -> Vec<Item> {
        let mut items = Vec::new();
        let node = self.node(index);
        let mut inner = Context {
            transform: state.grid.transform,
            ..state.context.clone()
        };
        let Some(href) = node.href().map(str::trim) else {
            return items;
        };
        if let Some(target) = self.document.reference(href) {
            if self.active.contains(&target) || self.active.contains(&index) {
                return items;
            }
            // Drawn from the corner of the step's region, as browsers do.
            let area = state.rect_of(node);
            inner = inner.moved(&Transform::translate(area.left, area.top));
            if let Some(parent) = self.node(target).parent {
                inner.style = self.ancestry_style(parent, state.context);
            }
            self.active.push(index);
            let canvas = std::mem::replace(&mut self.canvas, Rect::EVERYTHING);
            self.element(target, &inner, &mut items);
            self.canvas = canvas;
            self.active.pop();
            return items;
        }
        let area = state.rect_of(node);
        inner.style = self.ancestry_style(index, state.context);
        let canvas = std::mem::replace(&mut self.canvas, Rect::EVERYTHING);
        self.picture(index, Some(area), &inner, &mut items);
        self.canvas = canvas;
        items
    }

    /// Appends one CSS filter function.
    fn filter_function(
        &mut self,
        chain: &mut Chain,
        name: &str,
        argument: &str,
        region: Region,
        context: &Context,
        grid: &Grid,
    ) {
        chain.source = match self.read_function(name, argument, context) {
            Some(Function::Blur(radius)) => {
                let (x, y) = grid.scaled(radius, radius);
                chain.reach += 3.0 * x.max(y) + 2.0;
                chain.push(Effect::Blur(x, y), vec![chain.source], region, false)
            }
            Some(Function::Shadow {
                offset,
                blur,
                color,
            }) => chain.drop_shadow(
                chain.source,
                grid.scaled(offset.0, offset.1),
                grid.scaled(blur, blur),
                color,
                region,
                false,
            ),
            Some(Function::Matrix(matrix)) => {
                let effect = Effect::ColorMatrix(Box::new(matrix));
                chain.push(effect, vec![chain.source], region, false)
            }
            None => chain.source,
        };
    }

    /// A CSS filter function; `None` when it is not one, or not valid.
    fn read_function(&self, name: &str, argument: &str, context: &Context) -> Option<Function> {
        let amount = || {
            let value = match argument.strip_suffix('%') {
                Some(percent) => percent.trim().parse::<f32>().ok()? / 100.0,
                None if argument.is_empty() => 1.0,
                None => argument.parse::<f32>().ok()?,
            };
            (value.is_finite() && value >= 0.0).then_some(value)
        };
        let share = || amount().map(|value| value.min(1.0));
        let length = |text: &str| {
            values::length(text)
                .filter(|length| length.unit != Unit::Percent)
                .map(|length| context.resolve(length, Axis::Diagonal))
        };
        let diagonal = |factor: f32, shift: f32| {
            let mut matrix = [0.0f32; 20];
            for row in 0..3 {
                matrix[row * 6] = factor;
                matrix[row * 5 + 4] = shift;
            }
            matrix[18] = 1.0;
            matrix
        };
        let matrix = match name {
            "blur" if argument.is_empty() => return Some(Function::Blur(0.0)),
            "blur" => {
                let radius = length(argument).filter(|radius| *radius >= 0.0)?;
                return Some(Function::Blur(radius));
            }
            "drop-shadow" => {
                // The colour comes before or after the lengths.
                let mut lengths = Vec::new();
                let mut color = None;
                for part in super::css::words(argument) {
                    match length(part) {
                        Some(value) => lengths.push(value),
                        None if color.is_some() => return None,
                        None if part.eq_ignore_ascii_case("currentcolor") => {
                            color = Some(context.style.color);
                        }
                        None => color = Some(values::color(part)?),
                    }
                }
                let ([dx, dy] | [dx, dy, _]) = lengths[..] else {
                    return None;
                };
                return Some(Function::Shadow {
                    offset: (dx, dy),
                    blur: lengths.get(2).copied().unwrap_or(0.0).max(0.0),
                    color: color.unwrap_or(context.style.color),
                });
            }
            "brightness" => diagonal(amount()?, 0.0),
            "contrast" => {
                let value = amount()?;
                diagonal(value, 0.5 - value / 2.0)
            }
            "invert" => {
                let value = share()?;
                diagonal(1.0 - 2.0 * value, value)
            }
            "opacity" => {
                let mut matrix = diagonal(1.0, 0.0);
                matrix[18] = share()?;
                matrix
            }
            "grayscale" => saturated(1.0 - share()?),
            "saturate" => saturated(amount()?),
            "sepia" => sepia(share()?),
            "hue-rotate" => match argument {
                "" | "0" => hue_rotated(0.0),
                // A bare number is no angle in CSS.
                _ if argument.ends_with(|ch: char| ch.is_ascii_alphabetic()) => {
                    hue_rotated(angle_of(argument)?)
                }
                _ => return None,
            },
            _ => return None,
        };
        Some(Function::Matrix(matrix))
    }
}

/// A CSS filter function, its lengths in user units.
enum Function {
    Blur(f64),
    Shadow {
        offset: (f64, f64),
        blur: f64,
        color: Color,
    },
    Matrix([f32; 20]),
}

fn sepia(amount: f32) -> [f32; 20] {
    const TONES: [[f32; 3]; 3] = [
        [0.393, 0.769, 0.189],
        [0.349, 0.686, 0.168],
        [0.272, 0.534, 0.131],
    ];
    let mut matrix = [0.0; 20];
    for (row, tones) in TONES.iter().enumerate() {
        for (column, tone) in tones.iter().enumerate() {
            let own = if row == column { 1.0 - amount } else { 0.0 };
            matrix[row * 5 + column] = own + amount * tone;
        }
    }
    matrix[18] = 1.0;
    matrix
}

/// What the primitives of one filter share.
struct Primitives<'c> {
    grid: Grid,
    context: &'c Context,
    /// The element's box when lengths are fractions of it.
    box_units: Option<Rect>,
    /// In user space.
    filter_region: Rect,
    named: HashMap<String, Input>,
    /// The region of each step made by a primitive.
    regions: Vec<(Input, Region)>,
    last: Option<Input>,
    first_step: usize,
}

impl Primitives<'_> {
    /// Lengths across and down, in pixels.
    fn lengths(&self, x: f64, y: f64) -> (f64, f64) {
        match self.box_units {
            Some(bounds) => self.grid.scaled(x * bounds.width(), y * bounds.height()),
            None => self.grid.scaled(x, y),
        }
    }

    /// A primitive's own region in user space: the filter's where it says
    /// nothing.
    fn rect_of(&self, node: &Node<'_>) -> Rect {
        let whole = self.filter_region;
        let side = |name: &str, axis: Axis| -> Option<f64> {
            let length: Length = node.attribute(name).and_then(values::length)?;
            Some(in_units(length, axis, self.box_units, self.context))
        };
        let place = |given: Option<f64>, origin: f64, size: f64, whole: f64| match given {
            Some(value) if self.box_units.is_some() => origin + value * size,
            Some(value) => value,
            None => whole,
        };
        let bounds = self.box_units.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
        Rect::new(
            place(side("x", Axis::X), bounds.left, bounds.width(), whole.left),
            place(side("y", Axis::Y), bounds.top, bounds.height(), whole.top),
            side("width", Axis::X).map_or(whole.width(), |width| width * bounds.width()),
            side("height", Axis::Y).map_or(whole.height(), |height| height * bounds.height()),
        )
    }

    /// A primitive's region in pixels, not cut to the filter's: a tile
    /// repeats what lies outside it too. A side it does not give is that of
    /// what it reads: the filter's own for the source, for a tile, and for
    /// a step that reads nothing.
    fn region_of(&self, node: &Node<'_>, inputs: &[Input], chain: &Chain) -> Region {
        let given = |name: &str| node.attribute(name).and_then(values::length).is_some();
        let own = self.grid.region(self.rect_of(node));
        if inputs.is_empty() || node.name == "feTile" {
            return own;
        }
        let read = inputs.iter().fold(Rect::EMPTY, |read, input| {
            read.union(&region_rect(self.region_made_by(*input, chain)))
        });
        let own = region_rect(own);
        // A side given moves the far one with it.
        let (moves_x, moves_y) = (given("x"), given("y"));
        let left = if moves_x { own.left } else { read.left };
        let top = if moves_y { own.top } else { read.top };
        let right = match (given("width"), moves_x) {
            (true, false) => left + own.width(),
            (_, true) => own.right,
            (false, false) => read.right,
        };
        let bottom = match (given("height"), moves_y) {
            (true, false) => top + own.height(),
            (_, true) => own.bottom,
            (false, false) => read.bottom,
        };
        Region::around(left, top, right, bottom)
    }

    /// The region the picture `input` was made in.
    fn region_made_by(&self, input: Input, chain: &Chain) -> Region {
        self.regions
            .iter()
            .find(|(made, _)| *made == input)
            .map(|(_, region)| *region)
            .or_else(|| match input {
                Input::Step(step) if step < self.first_step => {
                    chain.steps.get(step).map(|step| step.region)
                }
                _ => None,
            })
            .unwrap_or_else(|| self.grid.region(self.filter_region))
    }

    /// What `in` names: a result, the source, or what was made last.
    fn input(
        &self,
        builder: &mut Builder<'_, '_>,
        chain: &mut Chain,
        name: Option<&str>,
        region: Region,
    ) -> Input {
        let before = self.last.unwrap_or(chain.source);
        match name.map(str::trim) {
            None | Some("") => before,
            Some("SourceGraphic") => chain.source,
            Some("SourceAlpha") => chain.source_alpha(region),
            Some(name @ ("BackgroundImage" | "BackgroundAlpha" | "FillPaint" | "StrokePaint"))
                if !self.named.contains_key(name) =>
            {
                builder
                    .notes
                    .add(&format!("a filter's {name} input is taken as empty"));
                Input::Nothing
            }
            Some(name) => self.named.get(name).copied().unwrap_or(before),
        }
    }

    fn finish(&mut self, node: &Node<'_>, made: Input, region: Region) {
        self.last = Some(made);
        self.regions.push((made, region));
        if let Some(name) = node.attribute("result") {
            self.named.insert(name.trim().to_string(), made);
        }
    }
}

/// The light that keeps a picture's grey and scales its colour.
fn saturated(amount: f32) -> [f32; 20] {
    let light = [0.213, 0.715, 0.072];
    let mut matrix = [0.0; 20];
    for row in 0..3 {
        for column in 0..3 {
            let own = if row == column { amount } else { 0.0 };
            matrix[row * 5 + column] = light[column] * (1.0 - amount) + own;
        }
    }
    matrix[18] = 1.0;
    matrix
}

fn hue_rotated(degrees: f64) -> [f32; 20] {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (sin, cos) = (sin as f32, cos as f32);
    let kept = [0.213, 0.715, 0.072];
    let by_cos = [
        [0.787, -0.715, -0.072],
        [-0.213, 0.285, -0.072],
        [-0.213, -0.715, 0.928],
    ];
    let by_sin = [
        [-0.213, -0.715, 0.928],
        [0.143, 0.140, -0.283],
        [-0.787, 0.715, 0.072],
    ];
    let mut matrix = [0.0; 20];
    for row in 0..3 {
        for column in 0..3 {
            matrix[row * 5 + column] =
                kept[column] + cos * by_cos[row][column] + sin * by_sin[row][column];
        }
    }
    matrix[18] = 1.0;
    matrix
}

fn color_matrix(node: &Node<'_>) -> [f32; 20] {
    let values = node.attribute("values").map(values::numbers);
    let first = values.as_ref().and_then(|values| values.first()).copied();
    match node.attribute("type").unwrap_or("matrix") {
        "saturate" => saturated(first.unwrap_or(1.0) as f32),
        "hueRotate" => hue_rotated(first.unwrap_or(0.0)),
        "luminanceToAlpha" => {
            let mut matrix = [0.0; 20];
            matrix[15..18].copy_from_slice(&[0.2125, 0.7154, 0.0721]);
            matrix
        }
        _ => {
            let mut matrix = [0.0; 20];
            match values.filter(|values| values.len() == 20) {
                Some(values) => {
                    for (target, value) in matrix.iter_mut().zip(values) {
                        *target = value as f32;
                    }
                }
                None => {
                    for channel in 0..4 {
                        matrix[channel * 6] = 1.0;
                    }
                }
            }
            matrix
        }
    }
}

/// An `feFunc` element's curve at 256 steps.
fn transfer_curve(function: Option<&Node<'_>>) -> [f32; 256] {
    let kind = function
        .and_then(|node| node.attribute("type"))
        .unwrap_or("identity");
    let number = |name: &str, default: f64| {
        function
            .and_then(|node| node.attribute(name))
            .and_then(|text| text.trim().parse::<f64>().ok())
            .unwrap_or(default)
    };
    let table = function
        .and_then(|node| node.attribute("tableValues"))
        .map(values::numbers)
        .unwrap_or_default();
    let (slope, intercept) = (number("slope", 1.0), number("intercept", 0.0));
    let (amplitude, exponent) = (number("amplitude", 1.0), number("exponent", 1.0));
    let offset = number("offset", 0.0);
    std::array::from_fn(|step| {
        let value = step as f64 / 255.0;
        let out = match kind {
            "table" if table.len() == 1 => table[0],
            "table" if !table.is_empty() => {
                let place = value * (table.len() - 1) as f64;
                let low = (place as usize).min(table.len() - 2);
                table[low] + (table[low + 1] - table[low]) * (place - low as f64)
            }
            "discrete" if !table.is_empty() => {
                table[((value * table.len() as f64) as usize).min(table.len() - 1)]
            }
            "linear" => slope * value + intercept,
            "gamma" => amplitude * value.powf(exponent) + offset,
            _ => value,
        };
        out.clamp(0.0, 1.0) as f32
    })
}

fn convolution(node: &Node<'_>, number: &dyn Fn(&str, f64) -> f64) -> Option<Effect> {
    let order = node.attribute("order").map(values::numbers);
    let (columns, rows) = match order.as_deref() {
        None => (3.0, 3.0),
        Some([both]) => (*both, *both),
        Some([columns, rows]) => (*columns, *rows),
        Some(_) => return None,
    };
    let is_count = |value: f64| value.fract() == 0.0 && (1.0..=256.0).contains(&value);
    if !is_count(columns) || !is_count(rows) {
        return None;
    }
    let (columns, rows) = (columns as usize, rows as usize);
    let kernel = values::numbers(node.attribute("kernelMatrix")?);
    if kernel.len() != columns * rows {
        return None;
    }
    let total: f64 = kernel.iter().sum();
    let divisor = match number("divisor", 0.0) {
        0.0 if total.abs() > 1e-6 => total,
        0.0 => 1.0,
        given => given,
    };
    let target = |name: &str, size: usize| {
        let place = number(name, (size / 2) as f64);
        (place >= 0.0 && place < size as f64).then_some(place as usize)
    };
    Some(Effect::Convolve {
        columns,
        rows,
        kernel: kernel
            .iter()
            .map(|value| (value / divisor) as f32)
            .collect(),
        bias: number("bias", 0.0) as f32,
        target: (target("targetX", columns)?, target("targetY", rows)?),
        edges: match node.attribute("edgeMode") {
            Some("wrap") => EdgeMode::Wrap,
            Some("none") => EdgeMode::None,
            _ => EdgeMode::Duplicate,
        },
        preserve_alpha: node.attribute("preserveAlpha") == Some("true"),
    })
}

/// A light source, placed on the grid.
fn light(node: &Node<'_>, grid: &Grid) -> Option<Light> {
    let number = |name: &str| {
        node.attribute(name)
            .and_then(|text| text.trim().parse::<f64>().ok())
            .filter(|value| value.is_finite())
    };
    let at = |x: &str, y: &str, z: &str| -> [f32; 3] {
        let part = |name: &str| number(name).unwrap_or(0.0);
        let point = grid.transform.apply(Point::new(part(x), part(y)));
        let depth = part(z) * grid.depth();
        [point.x as f32, point.y as f32, depth as f32]
    };
    match node.name.as_ref() {
        "feDistantLight" => {
            let azimuth = number("azimuth").unwrap_or(0.0).to_radians();
            let elevation = number("elevation").unwrap_or(0.0).to_radians();
            Some(Light::Distant([
                (azimuth.cos() * elevation.cos()) as f32,
                (azimuth.sin() * elevation.cos()) as f32,
                elevation.sin() as f32,
            ]))
        }
        "fePointLight" => Some(Light::Point(at("x", "y", "z"))),
        "feSpotLight" => {
            let from = at("x", "y", "z");
            let to = at("pointsAtX", "pointsAtY", "pointsAtZ");
            let toward = normalized([to[0] - from[0], to[1] - from[1], to[2] - from[2]]);
            let exponent = number("specularExponent").filter(|value| *value > 0.0);
            Some(Light::Spot {
                at: from,
                toward,
                exponent: exponent.unwrap_or(1.0) as f32,
                cone: number("limitingConeAngle")
                    .map(|degrees| degrees.abs().to_radians().cos() as f32),
            })
        }
        _ => None,
    }
}
