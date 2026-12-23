//! Runs a page's content streams into a display list: paths, clips, text,
//! images, forms, patterns, and the graphics state they are painted with.
//!
//! Everything is mapped to device pixels as it is met. Rectangular clips
//! are kept as whole pixels (as other viewers keep them) and cost nothing;
//! any other is a shape its items share.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::color::{Rgb, Space, Spaces};
use super::function::numbers;
use super::glyphs::{DrawFont, Trouble};
use super::layers::Layers;
use super::stand_in::StandIns;
use crate::draw::blend::Blend;
use crate::draw::geom::{Path, Point, Rect, Segment, Transform};
use crate::draw::list::{Clip, ClipShape, Fill, Group, Item, Mask, bounds_of};
use crate::draw::paint::Paint;
use crate::draw::raster::FillRule;
use crate::draw::shape::Shape;
use crate::draw::stroke::{LineCap, LineJoin, StrokeStyle};
use crate::io::pdf::document::{Document, find};
use crate::io::pdf::lexer::{Lexer, Token};
use crate::io::pdf::object::{Dictionary, Object};
use crate::limits::{self, Budget};

/// How deep forms, patterns and Type 3 glyphs may hold one another.
const DEPTH: usize = 24;
/// How many graphics states `q` may put by.
const SAVED: usize = 512;

pub const TOO_MUCH: &str = "the page asks for more drawing than any real page does";

/// What could not be drawn as the file has it, by name, and how often.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Notes(pub Vec<(String, usize)>);

impl Notes {
    pub fn add(&mut self, what: &str) {
        self.count(what, 1);
    }

    pub fn count(&mut self, what: &str, times: usize) {
        if let Some((_, count)) = self.0.iter_mut().find(|(known, _)| known == what) {
            *count += times;
        } else if self.0.len() < 64 {
            // A file full of oddities is told of in part.
            self.0.push((what.to_string(), times));
        }
    }
}

/// What pages share: fonts, colour spaces and pictures read so far.
pub struct Sources {
    pub spaces: Spaces,
    pub fonts: HashMap<u32, Rc<DrawFont>>,
    pub stand_ins: StandIns,
    /// Pictures ready to be drawn again.
    pub pictures: Vec<super::picture::Ready>,
}

/// A resource dictionary, and what was found in it.
pub struct Resources {
    pub dictionary: Dictionary,
    categories: RefCell<HashMap<&'static [u8], Rc<Dictionary>>>,
    spaces: RefCell<HashMap<Vec<u8>, Option<Rc<Space>>>>,
    fonts: RefCell<HashMap<Vec<u8>, Rc<DrawFont>>>,
}

impl Resources {
    pub fn new(dictionary: Dictionary) -> Rc<Resources> {
        Rc::new(Resources {
            dictionary,
            categories: Default::default(),
            spaces: Default::default(),
            fonts: Default::default(),
        })
    }

    /// The entry `name` of a kind of resource, not followed.
    fn entry(
        &self,
        document: &Document<'_>,
        category: &'static [u8],
        name: &[u8],
    ) -> Option<Object> {
        if let Some(known) = self.categories.borrow().get(category) {
            return known.get(name).cloned();
        }
        let held = self.dictionary.get(category);
        let held = held.and_then(|held| document.resolve(held).ok());
        let held = held.and_then(|held| held.as_dictionary().cloned());
        let held = Rc::new(held.unwrap_or_default());
        let found = held.get(name).cloned();
        self.categories.borrow_mut().insert(category, held);
        found
    }
}

/// What a path or text is painted with.
#[derive(Clone)]
pub struct Color {
    pub space: Rc<Space>,
    pub rgb: Rgb,
    pub pattern: Option<Rc<Object>>,
    /// Painted with nothing (a colorant named `None`).
    pub is_nothing: bool,
}

impl Color {
    fn initial(space: Rc<Space>) -> Color {
        let rgb = space.rgb(&space.initial());
        Color {
            is_nothing: space.paints_nothing(),
            space,
            rgb,
            pattern: None,
        }
    }
}

/// The state `q` saves and `Q` restores.
#[derive(Clone)]
pub struct State {
    pub ctm: Transform,
    /// The whole pixels rectangular clips leave.
    pub clip_box: Rect,
    /// The clips of other shapes.
    pub clip: Option<Rc<Clip>>,
    pub fill: Color,
    pub stroke: Color,
    pub fill_alpha: f32,
    pub stroke_alpha: f32,
    pub blend: Blend,
    pub mask: Option<Rc<Mask>>,
    width: f64,
    cap: LineCap,
    join: LineJoin,
    miter: f64,
    dashes: Rc<(Vec<f64>, f64)>,
    char_spacing: f64,
    word_spacing: f64,
    scale: f64,
    leading: f64,
    font: Option<Rc<DrawFont>>,
    size: f64,
    rise: f64,
    mode: i64,
}

impl State {
    pub fn new(ctm: Transform, clip_box: Rect) -> State {
        let black = Color::initial(Rc::new(Space::Gray));
        State {
            ctm,
            clip_box,
            clip: None,
            fill: black.clone(),
            stroke: black,
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            blend: Blend::Normal,
            mask: None,
            width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dashes: Rc::new((Vec::new(), 0.0)),
            char_spacing: 0.0,
            word_spacing: 0.0,
            scale: 1.0,
            leading: 0.0,
            font: None,
            size: 0.0,
            rise: 0.0,
            mode: 0,
        }
    }

    /// The state a transparency group's own content starts with.
    fn in_group(&self) -> State {
        State {
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            blend: Blend::Normal,
            mask: None,
            ..self.clone()
        }
    }
}

pub struct Painter<'p, 'a> {
    pub document: &'p Document<'a>,
    pub sources: &'p mut Sources,
    pub layers: &'p Layers,
    pub resources: Option<Rc<Resources>>,
    pub notes: Notes,
    /// Why the page is given up, once it is.
    pub failed: Option<String>,
    out: Vec<Item>,
    /// The soft mask the items since `run_start` are to be seen through.
    run: Option<Rc<Mask>>,
    run_start: usize,
    /// What is drawn on: nothing outside it shows.
    pub canvas: Rect,
    /// The space patterns are laid out in: that of the page, or the form
    /// being run.
    pub base: Transform,
    depth: usize,
    /// Colours are the painter's own to set, not the content's (an
    /// uncoloured pattern or glyph).
    is_colored_from_outside: bool,
    /// Operators, items, and pixels painted for tiles, all bounded.
    work: Budget,
    items: Budget,
    pub draw: Budget,
    pub pictures: Budget,
}

/// The work of running one operator beside the items it makes.
const OPERATORS: u64 = 40_000_000;

impl<'p, 'a> Painter<'p, 'a> {
    pub fn new(
        document: &'p Document<'a>,
        sources: &'p mut Sources,
        layers: &'p Layers,
        (width, height): (u32, u32),
    ) -> Painter<'p, 'a> {
        let pixels = u64::from(width) * u64::from(height);
        Painter {
            document,
            sources,
            layers,
            resources: None,
            notes: Notes::default(),
            failed: None,
            out: Vec::new(),
            run: None,
            run_start: 0,
            canvas: Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
            base: Transform::IDENTITY,
            depth: 0,
            is_colored_from_outside: false,
            work: Budget::new(OPERATORS),
            items: Budget::new(limits::DRAW_ITEMS),
            draw: Budget::new(limits::DRAW_WORK + limits::DRAW_WORK_PER_PIXEL * pixels),
            pictures: Budget::new(limits::DRAW_PICTURES),
        }
    }

    pub fn fail(&mut self, why: &str) {
        self.failed.get_or_insert_with(|| why.to_string());
    }

    /// Takes work that is not painting on the canvas from what painting may
    /// take; false once there is none left.
    pub fn spend_drawing(&mut self, work: u64) -> bool {
        if self.draw.take(work).is_err() {
            self.fail(TOO_MUCH);
        }
        self.failed.is_none()
    }

    pub fn finish(mut self) -> (Vec<Item>, Notes, Budget, Option<String>) {
        self.close_run();
        (self.out, self.notes, self.draw, self.failed)
    }

    /// Runs `work` with an empty list and gives back what it drew.
    pub fn captured(&mut self, work: impl FnOnce(&mut Self)) -> Vec<Item> {
        let out = std::mem::take(&mut self.out);
        let run = self.run.take();
        let start = std::mem::replace(&mut self.run_start, 0);
        work(self);
        self.close_run();
        self.run = run;
        self.run_start = start;
        std::mem::replace(&mut self.out, out)
    }

    /// Sets the items drawn under a soft mask behind it.
    fn close_run(&mut self) {
        let Some(mask) = self.run.take() else {
            return;
        };
        let items = self.out.split_off(self.run_start.min(self.out.len()));
        if items.is_empty() {
            return;
        }
        let bounds = bounds_of(&items).intersect(&mask.region.bounds);
        if !bounds.is_empty() {
            self.out.push(Item::Group(Group {
                items,
                opacity: 1.0,
                blend: Blend::Normal,
                clip: None,
                mask: Some(mask),
                bounds,
                isolated: false,
            }));
        }
    }

    /// Goes over to the soft mask of the state about to paint.
    fn follow_mask(&mut self, state: &State) {
        let is_same = match (&self.run, &state.mask) {
            (None, None) => true,
            (Some(open), Some(wanted)) => Rc::ptr_eq(open, wanted),
            _ => false,
        };
        if !is_same {
            self.close_run();
            self.run = state.mask.clone();
            self.run_start = self.out.len();
        }
    }

    /// Whether anything within `bounds` can show.
    pub fn shows(&self, bounds: &Rect, state: &State) -> bool {
        let cut = bounds.intersect(&state.clip_box).intersect(&self.canvas);
        cut.right > cut.left && cut.bottom > cut.top
    }

    /// Adds an item, cut by the state's clips and blended as it says.
    pub fn push(&mut self, mut item: Item, state: &State) {
        if self.items.take(1).is_err() {
            self.fail(TOO_MUCH);
            return;
        }
        let seen = state.clip_box.intersect(&self.canvas);
        let bounds = match &mut item {
            Item::Fill(fill) => {
                fill.clip = joined(fill.clip.take(), &state.clip);
                fill.blend = state.blend;
                &mut fill.shape.bounds
            }
            Item::Picture(picture) => {
                picture.clip = joined(picture.clip.take(), &state.clip);
                picture.blend = state.blend;
                &mut picture.area.bounds
            }
            Item::Group(group) => {
                group.clip = joined(group.clip.take(), &state.clip);
                group.blend = state.blend;
                &mut group.bounds
            }
            Item::Filtered(filtered) => &mut filtered.bounds,
        };
        *bounds = bounds.intersect(&seen);
        if bounds.is_empty() {
            return;
        }
        self.follow_mask(state);
        self.out.push(item);
    }

    /// The space an object names or holds, by the resources at hand.
    pub fn space(&mut self, object: &Object) -> Option<Rc<Space>> {
        let resources = self.resources.clone();
        let name = object.as_name();
        if let (Some(name), Some(resources)) = (name, &resources)
            && let Some(known) = resources.spaces.borrow().get(name)
        {
            return known.clone();
        }
        let dictionary = resources.as_ref().map(|resources| &resources.dictionary);
        let space = self.sources.spaces.read(self.document, dictionary, object);
        if let (Some(name), Some(resources)) = (name, &resources) {
            let mut spaces = resources.spaces.borrow_mut();
            spaces.insert(name.to_vec(), space.clone());
        }
        space
    }

    /// A font by its name in the resources.
    fn font(&mut self, name: &[u8]) -> Option<Rc<DrawFont>> {
        let resources = self.resources.clone()?;
        if let Some(known) = resources.fonts.borrow().get(name) {
            return Some(Rc::clone(known));
        }
        let entry = resources.entry(self.document, b"Font", name)?;
        let font = self.font_of(&entry)?;
        let mut fonts = resources.fonts.borrow_mut();
        fonts.insert(name.to_vec(), Rc::clone(&font));
        Some(font)
    }

    fn font_of(&mut self, entry: &Object) -> Option<Rc<DrawFont>> {
        if let Object::Reference(number, _) = entry
            && let Some(known) = self.sources.fonts.get(number)
        {
            return Some(Rc::clone(known));
        }
        let resolved = self.document.resolve(entry).ok()?;
        let dictionary = resolved.as_dictionary()?;
        let font = DrawFont::load(self.document, dictionary, &mut self.sources.stand_ins);
        let font = Rc::new(font);
        if let Object::Reference(number, _) = entry {
            self.sources.fonts.insert(*number, Rc::clone(&font));
        }
        Some(font)
    }

    fn style(&self, state: &State) -> StrokeStyle {
        let scale = state.ctm.mean_scale();
        // The thinnest line a device can show, for a line of no width.
        let least = if scale > 0.0 { 1.0 / scale } else { 1.0 };
        let width = if state.width * scale < 1e-3 {
            least
        } else {
            state.width
        };
        let (dashes, offset) = &*state.dashes;
        StrokeStyle {
            width,
            cap: state.cap,
            join: state.join,
            miter_limit: state.miter,
            dashes: dashes.clone(),
            dash_offset: *offset,
        }
    }

    /// Paints a shape with a colour: the items that do it, not yet clipped.
    pub fn painted(
        &mut self,
        shape: Shape,
        rule: FillRule,
        color: &Color,
        alpha: f32,
        state: &State,
    ) -> Vec<Item> {
        if color.is_nothing {
            return Vec::new();
        }
        if let Some(pattern) = &color.pattern {
            let pattern = Rc::clone(pattern);
            return self.patterned(shape, rule, &pattern, color, alpha, state);
        }
        let [red, green, blue] = color.rgb.map(|channel| channel * alpha);
        vec![filled(shape, rule, Paint::Solid([red, green, blue, alpha]))]
    }

    pub fn paint(
        &mut self,
        shape: Shape,
        rule: FillRule,
        color: &Color,
        alpha: f32,
        state: &State,
    ) {
        if !self.shows(&shape.bounds, state) {
            return;
        }
        for item in self.painted(shape, rule, color, alpha, state) {
            self.push(item, state);
        }
    }

    fn fill_path(&mut self, path: &Rc<Path>, rule: FillRule, state: &State) {
        let mut shape = Shape::fill(Rc::clone(path), state.ctm);
        // A rectangle thinner than a pixel is a rule: a whole pixel wide,
        // as Poppler and PDFium draw one.
        if let Some(area) = rectangle(path, &state.ctm)
            && (area.width() < 1.0 || area.height() < 1.0)
        {
            shape = Shape::rect(at_least_a_pixel(&area), &Transform::IDENTITY);
            self.paint(shape, rule, &state.fill, state.fill_alpha, state);
            return;
        }
        // A shape with no width or height still marks the pixels it is on.
        let bounds = shape.bounds;
        if bounds.width() < 1e-3 || bounds.height() < 1e-3 {
            let style = StrokeStyle {
                width: 1.0 / state.ctm.mean_scale().max(1e-9),
                cap: LineCap::Butt,
                join: LineJoin::Miter,
                miter_limit: 1.0,
                dashes: Vec::new(),
                dash_offset: 0.0,
            };
            shape = Shape::stroke(Rc::clone(path), state.ctm, Rc::new(style));
            self.paint(
                shape,
                FillRule::NonZero,
                &state.fill,
                state.fill_alpha,
                state,
            );
            return;
        }
        self.paint(shape, rule, &state.fill, state.fill_alpha, state);
    }

    /// Strokes a path. A line thinner than a pixel is drawn a pixel wide,
    /// as Acrobat, Chrome and Poppler show the rules of tables and forms:
    /// by its true width it would be a pale gray. One that runs along the
    /// rows or columns lies on whole pixels, as Poppler sets it, so that
    /// it is as dark as its colour and not two pixels of half of it.
    fn stroke_path(&mut self, path: &Rc<Path>, state: &State) {
        let mut style = self.style(state);
        let scale = state.ctm.mean_scale();
        let width = state.width * scale;
        if scale <= 0.0 || width > 1.0 {
            let shape = Shape::stroke(Rc::clone(path), state.ctm, Rc::new(style));
            self.paint_stroke(shape, state);
            return;
        }
        let shape = match on_pixels(path, &state.ctm, width) {
            Some(upright) => {
                style.width = 1.0;
                for dash in &mut style.dashes {
                    *dash *= scale;
                }
                style.dash_offset *= scale;
                Shape::stroke(Rc::new(upright), Transform::IDENTITY, Rc::new(style))
            }
            None => {
                style.width = 1.0 / scale;
                Shape::stroke(Rc::clone(path), state.ctm, Rc::new(style))
            }
        };
        self.paint_stroke(shape, state);
    }

    fn paint_stroke(&mut self, shape: Shape, state: &State) {
        self.paint(
            shape,
            FillRule::NonZero,
            &state.stroke,
            state.stroke_alpha,
            state,
        );
    }

    /// Cuts the state's clip to a path.
    pub fn clip_to(&mut self, path: &Rc<Path>, rule: FillRule, state: &mut State) {
        if let Some(area) = rectangle(path, &state.ctm) {
            state.clip_box = state.clip_box.intersect(&whole_pixels(&area));
            return;
        }
        let shape = Shape::fill(Rc::clone(path), state.ctm);
        state.clip_box = state.clip_box.intersect(&whole_pixels(&shape.bounds));
        let mut clip = Clip::to_shape(shape, rule);
        clip.clip = state.clip.take();
        state.clip = Some(Rc::new(clip));
    }

    /// Runs a content stream with the resources at hand.
    pub fn stream(&mut self, content: &[u8], start: State) {
        if self.depth >= DEPTH {
            self.notes
                .add("content nested more than 24 levels deep is not drawn");
            return;
        }
        self.depth += 1;
        let mut run = Run {
            state: start,
            saved: Vec::new(),
            path: Path::default(),
            start: Point::default(),
            at: Point::default(),
            clip: None,
            text_matrix: Transform::IDENTITY,
            line_matrix: Transform::IDENTITY,
            text_clip: Vec::new(),
            hidden: Vec::new(),
        };
        let mut operands: Vec<Object> = Vec::new();
        let mut lexer = Lexer::new(content);
        while let Some(token) = lexer.next_token() {
            if self.failed.is_some() {
                break;
            }
            match token {
                Token::Operand(object) => {
                    if operands.len() < 64 {
                        operands.push(object);
                    }
                }
                Token::Operator(b"BI") => {
                    self.inline_image(&mut lexer, &run);
                    operands.clear();
                }
                Token::Operator(operator) => {
                    if self.work.take(8).is_err() {
                        self.fail(TOO_MUCH);
                    }
                    self.operator(operator, &operands, &mut run);
                    operands.clear();
                }
            }
        }
        self.depth -= 1;
    }

    fn operator(&mut self, operator: &[u8], operands: &[Object], run: &mut Run) {
        let number = |index: usize| {
            operands
                .get(index)
                .and_then(Object::as_number)
                .unwrap_or(0.0)
        };
        let point = |index: usize| Point::new(number(index), number(index + 1));
        let matrix = || {
            Transform::new(
                number(0),
                number(1),
                number(2),
                number(3),
                number(4),
                number(5),
            )
        };
        let has = |count: usize| operands.len() >= count;
        let state = &mut run.state;
        match operator {
            b"q" => {
                if run.saved.len() < SAVED {
                    run.saved.push(state.clone());
                }
            }
            b"Q" => {
                if let Some(saved) = run.saved.pop() {
                    *state = saved;
                }
            }
            b"cm" if has(6) => state.ctm = state.ctm.then(&matrix()),
            b"w" => state.width = number(0).abs(),
            b"J" => state.cap = cap(number(0) as i64),
            b"j" => state.join = join(number(0) as i64),
            b"M" => state.miter = number(0).max(1.0),
            b"d" => {
                let lengths = numbers(self.document, operands.first());
                state.dashes = Rc::new(dashes(lengths, number(1)));
            }
            b"gs" => {
                let name = operands.first().and_then(Object::as_name).unwrap_or(b"");
                if let Some(settings) = self.resource(b"ExtGState", name)
                    && let Some(settings) = settings.as_dictionary()
                {
                    self.settings(settings, state);
                }
            }
            // Paths.
            b"m" if has(2) => run.move_to(point(0)),
            b"l" if has(2) => run.line_to(point(0)),
            b"c" if has(6) => run.curve_to(point(0), point(2), point(4)),
            b"v" if has(4) => run.curve_to(run.at, point(0), point(2)),
            b"y" if has(4) => run.curve_to(point(0), point(2), point(2)),
            b"h" => run.close(),
            b"re" if has(4) => {
                let (x, y, width, height) = (number(0), number(1), number(2), number(3));
                run.move_to(Point::new(x, y));
                run.line_to(Point::new(x + width, y));
                run.line_to(Point::new(x + width, y + height));
                run.line_to(Point::new(x, y + height));
                run.close();
            }
            b"n" => self.end_path(run, None, false),
            b"S" => self.end_path(run, None, true),
            b"s" => {
                run.close();
                self.end_path(run, None, true);
            }
            b"f" | b"F" => self.end_path(run, Some(FillRule::NonZero), false),
            b"f*" => self.end_path(run, Some(FillRule::EvenOdd), false),
            b"B" => self.end_path(run, Some(FillRule::NonZero), true),
            b"B*" => self.end_path(run, Some(FillRule::EvenOdd), true),
            b"b" | b"b*" => {
                run.close();
                let rule = if operator == b"b" {
                    FillRule::NonZero
                } else {
                    FillRule::EvenOdd
                };
                self.end_path(run, Some(rule), true);
            }
            b"W" => run.clip = Some(FillRule::NonZero),
            b"W*" => run.clip = Some(FillRule::EvenOdd),
            // Colours.
            b"g" | b"G" | b"rg" | b"RG" | b"k" | b"K" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn"
            | b"SCN" => {
                if !self.is_colored_from_outside {
                    let is_stroke = operator[0].is_ascii_uppercase();
                    self.set_color(operator, operands, state, is_stroke);
                }
            }
            b"sh" => {
                if run.is_hidden() {
                    return;
                }
                let name = operands.first().and_then(Object::as_name).unwrap_or(b"");
                let Some(resources) = self.resources.clone() else {
                    return;
                };
                let entry = resources.entry(self.document, b"Shading", name);
                if let Some(shading) = entry {
                    let state = run.state.clone();
                    self.shading(&shading, &state);
                }
            }
            b"Do" => {
                if run.is_hidden() {
                    return;
                }
                let name = operands.first().and_then(Object::as_name).unwrap_or(b"");
                let Some(resources) = self.resources.clone() else {
                    return;
                };
                if let Some(entry) = resources.entry(self.document, b"XObject", name) {
                    let state = run.state.clone();
                    self.object(&entry, &state);
                }
            }
            // Marked content, some of it on layers that may be off.
            b"BMC" => run.hidden.push(false),
            b"BDC" => {
                let is_layer = operands.first().and_then(Object::as_name) == Some(b"OC");
                let mut is_hidden = false;
                if is_layer && let Some(name) = operands.get(1).and_then(Object::as_name) {
                    let resources = self.resources.clone();
                    let entry =
                        resources.and_then(|own| own.entry(self.document, b"Properties", name));
                    is_hidden =
                        entry.is_some_and(|entry| !self.layers.shows(self.document, &entry));
                }
                run.hidden.push(is_hidden);
            }
            b"EMC" => {
                run.hidden.pop();
            }
            // Type 3 glyphs that take the colour of the text around them.
            b"d1" => self.is_colored_from_outside = true,
            _ => self.text_operator(operator, operands, run),
        }
    }

    fn resource(&self, category: &'static [u8], name: &[u8]) -> Option<Object> {
        let entry = self
            .resources
            .as_ref()?
            .entry(self.document, category, name)?;
        self.document.resolve(&entry).ok()
    }

    /// Paints and drops the path gathered, and cuts the clip to it when
    /// `W` asked.
    fn end_path(&mut self, run: &mut Run, fill: Option<FillRule>, stroke: bool) {
        let clip = run.clip.take();
        let path = std::mem::take(&mut run.path);
        if path.segments.is_empty() {
            if clip.is_some() {
                run.state.clip_box = Rect::EMPTY;
            }
            return;
        }
        let work = path.segments.len() as u64;
        if self.work.take(work).is_err() || path.segments.len() > limits::DRAW_POINTS {
            self.fail(TOO_MUCH);
            return;
        }
        let path = Rc::new(path);
        if !run.is_hidden() {
            if let Some(rule) = fill {
                self.fill_path(&path, rule, &run.state);
            }
            if stroke {
                self.stroke_path(&path, &run.state);
            }
        }
        if let Some(rule) = clip {
            self.clip_to(&path, rule, &mut run.state);
        }
    }

    fn set_color(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        state: &mut State,
        is_stroke: bool,
    ) {
        let current = if is_stroke {
            &state.stroke
        } else {
            &state.fill
        };
        let mut parts: Vec<f64> = operands.iter().filter_map(Object::as_number).collect();
        let color = match operator {
            b"cs" | b"CS" => {
                let Some(space) = operands.first().and_then(|space| self.space(space)) else {
                    self.notes
                        .add("a colour space that cannot be read is drawn in black");
                    let black = Color::initial(Rc::new(Space::Gray));
                    let slot = if is_stroke {
                        &mut state.stroke
                    } else {
                        &mut state.fill
                    };
                    *slot = black;
                    return;
                };
                Color::initial(space)
            }
            b"sc" | b"SC" | b"scn" | b"SCN" => {
                let space = Rc::clone(&current.space);
                if let Some(name) = operands.last().and_then(Object::as_name) {
                    let resources = self.resources.clone();
                    let pattern =
                        resources.and_then(|own| own.entry(self.document, b"Pattern", name));
                    let under = match &*space {
                        Space::Pattern(Some(under)) => under.rgb(&parts),
                        _ => [0.0; 3],
                    };
                    Color {
                        is_nothing: pattern.is_none(),
                        space,
                        rgb: under,
                        pattern: pattern.map(Rc::new),
                    }
                } else {
                    parts.resize(space.components().max(parts.len()), 0.0);
                    Color {
                        rgb: space.rgb(&parts),
                        is_nothing: space.paints_nothing(),
                        space,
                        pattern: None,
                    }
                }
            }
            _ => {
                let space = match operator {
                    b"g" | b"G" => Space::Gray,
                    b"rg" | b"RG" => Space::Rgb,
                    _ => Space::Cmyk,
                };
                Color {
                    rgb: space.rgb(&parts),
                    space: Rc::new(space),
                    pattern: None,
                    is_nothing: false,
                }
            }
        };
        let slot = if is_stroke {
            &mut state.stroke
        } else {
            &mut state.fill
        };
        *slot = color;
    }

    /// An `ExtGState` dictionary's settings.
    fn settings(&mut self, settings: &Dictionary, state: &mut State) {
        for (key, value) in &settings.0 {
            let Ok(value) = self.document.resolve(value) else {
                continue;
            };
            let number = value.as_number();
            match key.as_slice() {
                b"LW" => state.width = number.unwrap_or(1.0).abs(),
                b"LC" => state.cap = cap(number.unwrap_or(0.0) as i64),
                b"LJ" => state.join = join(number.unwrap_or(0.0) as i64),
                b"ML" => state.miter = number.unwrap_or(10.0).max(1.0),
                b"D" => {
                    if let Some([lengths, offset]) = value.as_array() {
                        let lengths = numbers(self.document, Some(lengths));
                        let offset = offset.as_number().unwrap_or(0.0);
                        state.dashes = Rc::new(dashes(lengths, offset));
                    }
                }
                b"Font" => {
                    if let Some([font, size]) = value.as_array() {
                        state.font = self.font_of(font);
                        state.size = size.as_number().unwrap_or(1.0);
                    }
                }
                b"ca" => state.fill_alpha = number.unwrap_or(1.0).clamp(0.0, 1.0) as f32,
                b"CA" => state.stroke_alpha = number.unwrap_or(1.0).clamp(0.0, 1.0) as f32,
                b"BM" => state.blend = self.blend(&value),
                b"SMask" => {
                    state.mask = match value.as_dictionary() {
                        Some(mask) => self.soft_mask(mask, state),
                        None => None,
                    };
                }
                _ => {}
            }
        }
    }

    fn blend(&mut self, value: &Object) -> Blend {
        let names: Vec<&[u8]> = match value {
            Object::Array(items) => items.iter().filter_map(Object::as_name).collect(),
            other => other.as_name().into_iter().collect(),
        };
        let known = names.iter().find_map(|name| {
            Some(match *name {
                b"Normal" | b"Compatible" => Blend::Normal,
                b"Multiply" => Blend::Multiply,
                b"Screen" => Blend::Screen,
                b"Overlay" => Blend::Overlay,
                b"Darken" => Blend::Darken,
                b"Lighten" => Blend::Lighten,
                b"ColorDodge" => Blend::ColorDodge,
                b"ColorBurn" => Blend::ColorBurn,
                b"HardLight" => Blend::HardLight,
                b"SoftLight" => Blend::SoftLight,
                b"Difference" => Blend::Difference,
                b"Exclusion" => Blend::Exclusion,
                b"Hue" => Blend::Hue,
                b"Saturation" => Blend::Saturation,
                b"Color" => Blend::Color,
                b"Luminosity" => Blend::Luminosity,
                _ => return None,
            })
        });
        known.unwrap_or_else(|| {
            self.notes.add("an unknown blend mode is drawn as Normal");
            Blend::Normal
        })
    }

    /// A soft mask, drawn as the state stands when it is set.
    fn soft_mask(&mut self, settings: &Dictionary, state: &State) -> Option<Rc<Mask>> {
        let group = settings.get(b"G")?.clone();
        let form = self.document.resolve(&group).ok()?;
        let form = form.as_dictionary()?.clone();
        let is_luminous = settings.get(b"S").and_then(Object::as_name) != Some(b"Alpha");
        let mut inner = State::new(state.ctm, self.canvas);
        inner.clip_box = self.canvas;
        let mut items = self.captured(|painter| painter.form(&group, &form, &inner, true));
        if items.is_empty() && is_luminous && settings.get(b"BC").is_none() {
            // A mask of nothing at all hides nothing, as others have it.
            return None;
        }
        // What lies outside the group: its backdrop, black when not said.
        let backdrop = settings
            .get(b"BC")
            .filter(|_| is_luminous)
            .map(|parts| numbers(self.document, Some(parts)));
        let mut light = 0.0;
        if let Some(parts) = backdrop {
            let space = form
                .get(b"Group")
                .and_then(|group| self.document.resolve(group).ok())
                .and_then(|group| group.as_dictionary()?.get(b"CS").cloned())
                .and_then(|space| self.space(&space));
            let rgb = match space {
                Some(space) => space.rgb(&parts),
                None => match parts.len() {
                    1 => Space::Gray.rgb(&parts),
                    4 => Space::Cmyk.rgb(&parts),
                    _ => Space::Rgb.rgb(&parts),
                },
            };
            light = rgb[0] + rgb[1] + rgb[2];
            if light > 0.0 {
                let shape = Shape::rect(self.canvas, &Transform::IDENTITY);
                let paint = Paint::Solid([rgb[0], rgb[1], rgb[2], 1.0]);
                items.insert(0, filled(shape, FillRule::NonZero, paint));
            }
        }
        let transfer = settings
            .get(b"TR")
            .filter(|curve| curve.as_name() != Some(b"Identity"))
            .and_then(|curve| super::function::Function::read(self.document, curve))
            .map(|curve| {
                let mut out = Vec::new();
                Rc::new(std::array::from_fn(|step| {
                    out.clear();
                    curve.run(&[step as f64 / 255.0], &mut out);
                    out.first()
                        .map_or(0.0, |value| value.clamp(0.0, 1.0) as f32)
                }))
            });
        let is_open = light > 0.0 || transfer.is_some();
        let region = if is_open {
            self.canvas
        } else {
            bounds_of(&items).intersect(&self.canvas)
        };
        Some(Rc::new(Mask {
            items,
            region: Shape::rect(whole_pixels(&region), &Transform::IDENTITY),
            luminance: is_luminous,
            linear: false,
            transfer,
            mask: None,
        }))
    }

    /// Draws an external object: an image or a form.
    fn object(&mut self, entry: &Object, state: &State) {
        let Ok(Object::Stream(dictionary, range)) = self.document.resolve(entry) else {
            return;
        };
        if let Some(layer) = dictionary.get(b"OC")
            && !self.layers.shows(self.document, layer)
        {
            return;
        }
        match dictionary.get(b"Subtype").and_then(Object::as_name) {
            Some(b"Image") => {
                let start = range.start;
                let raw = self.document.raw(&dictionary, range);
                let source = self.image_source(&dictionary, raw, Some(start));
                self.image(source, state);
            }
            Some(b"PS") => self.notes.add("PostScript inside the PDF is not run"),
            _ => self.form(entry, &dictionary, state, false),
        }
    }

    /// Runs a form: its content under its matrix, cut to its box, and set
    /// on the page as one when it is a transparency group.
    pub fn form(&mut self, object: &Object, dictionary: &Dictionary, state: &State, is_mask: bool) {
        let Some(content) = self.document.whole_stream(object) else {
            self.notes.add("a drawing that cannot be read is left out");
            return;
        };
        // Setting one up costs as much as many operators.
        if self.work.take(256 + content.len() as u64 / 64).is_err() {
            self.fail(TOO_MUCH);
            return;
        }
        let mut inner = state.clone();
        if let [a, b, c, d, e, f] = numbers(self.document, dictionary.get(b"Matrix"))[..] {
            inner.ctm = inner.ctm.then(&Transform::new(a, b, c, d, e, f));
        }
        if let [x0, y0, x1, y1] = numbers(self.document, dictionary.get(b"BBox"))[..] {
            let path = Rc::new(box_path(x0, y0, x1, y1));
            self.clip_to(&path, FillRule::NonZero, &mut inner);
        }
        if !self.shows(&inner.clip_box, state) {
            return;
        }
        let own = dictionary
            .get(b"Resources")
            .and_then(|object| self.document.resolve(object).ok())
            .and_then(|object| object.as_dictionary().cloned());
        let group = dictionary
            .get(b"Group")
            .and_then(|object| self.document.resolve(object).ok())
            .and_then(|object| object.as_dictionary().cloned())
            .filter(|group| group.get(b"S").and_then(Object::as_name) == Some(b"Transparency"));
        let resources = match own {
            Some(own) => Some(Resources::new(own)),
            None => self.resources.clone(),
        };
        let outer = std::mem::replace(&mut self.resources, resources);
        let base = std::mem::replace(&mut self.base, inner.ctm);
        match group {
            None => self.stream(&content, inner),
            Some(group) => {
                let is = |key: &[u8]| {
                    let value = group.get(key).map(|value| self.document.resolve(value));
                    matches!(value, Some(Ok(Object::Bool(true))))
                };
                let (is_isolated, is_knockout) = (is(b"I"), is(b"K"));
                let inner = inner.in_group();
                let items = self.captured(|painter| painter.stream(&content, inner));
                if is_knockout && items.len() > 1 {
                    self.notes
                        .add("a knockout group is drawn as one that is not");
                }
                self.group(items, is_isolated && !is_mask, state);
            }
        }
        self.base = base;
        self.resources = outer;
    }

    /// Sets a group's items on the page, as they are where that is the same.
    fn group(&mut self, items: Vec<Item>, is_isolated: bool, state: &State) {
        if items.is_empty() {
            return;
        }
        let is_plain = state.fill_alpha >= 1.0 && state.blend == Blend::Normal;
        if is_plain && (!is_isolated || !has_blends(&items)) {
            self.follow_mask(state);
            self.out.extend(items);
            return;
        }
        let bounds = bounds_of(&items);
        let group = Item::Group(Group {
            items,
            opacity: state.fill_alpha,
            blend: state.blend,
            clip: None,
            mask: None,
            bounds,
            isolated: is_isolated || state.blend != Blend::Normal,
        });
        // Its items carry the clips already.
        let free = State {
            clip: None,
            ..state.clone()
        };
        self.push(group, &free);
    }

    /// Runs content that takes its colour from outside or its own, on its
    /// own resources: a pattern's cell or a Type 3 glyph.
    pub fn run_apart(
        &mut self,
        content: &[u8],
        resources: Option<Rc<Resources>>,
        state: State,
        is_colored_from_outside: bool,
    ) {
        let outer = std::mem::replace(&mut self.resources, resources);
        let flag = std::mem::replace(&mut self.is_colored_from_outside, is_colored_from_outside);
        self.stream(content, state);
        self.is_colored_from_outside = flag;
        self.resources = outer;
    }

    fn inline_image(&mut self, lexer: &mut Lexer<'_>, run: &Run) {
        let mut entries: Vec<(Vec<u8>, Object)> = Vec::new();
        let mut key: Option<Vec<u8>> = None;
        loop {
            match lexer.next_token() {
                Some(Token::Operand(object)) => match (key.take(), object) {
                    (None, Object::Name(name)) => key = Some(name),
                    (Some(name), value) => entries.push((full_name(name), value)),
                    (None, _) => {}
                },
                Some(Token::Operator(b"ID")) => break,
                Some(Token::Operator(_)) => {}
                None => return,
            }
        }
        let bytes = lexer.bytes();
        let start = (lexer.position() + 1).min(bytes.len());
        let dictionary = Dictionary(entries);
        let exact = self.exact_length(&dictionary);
        let ends = |end: usize| {
            let rest = &bytes[end.min(bytes.len())..];
            let rest = rest.trim_ascii_start();
            rest.starts_with(b"EI") && rest.get(2).is_none_or(u8::is_ascii_whitespace)
        };
        let end = match exact.and_then(|length| start.checked_add(length)) {
            Some(end) if end <= bytes.len() && ends(end) => end,
            _ => inline_end(bytes, start),
        };
        let marker = find(bytes, b"EI", end).map_or(bytes.len(), |at| at + 2);
        lexer.set_position(marker);
        if run.is_hidden() {
            return;
        }
        let raw = Cow::Owned(bytes[start..end].to_vec());
        let source = self.image_source(&dictionary, raw, None);
        self.image(source, &run.state);
    }

    /// The bytes an inline image without filters takes.
    fn exact_length(&mut self, dictionary: &Dictionary) -> Option<usize> {
        if dictionary.get(b"Filter").is_some() {
            return None;
        }
        let side = |key: &[u8]| {
            let side = dictionary.get(key)?.as_integer()?;
            usize::try_from(side).ok().filter(|side| *side < 1 << 20)
        };
        let (width, height) = (side(b"Width")?, side(b"Height")?);
        let is_mask = matches!(dictionary.get(b"ImageMask"), Some(Object::Bool(true)));
        let bits = if is_mask {
            1
        } else {
            let space = self.space(dictionary.get(b"ColorSpace")?)?;
            side(b"BitsPerComponent")? * space.components()
        };
        (width * bits).div_ceil(8).checked_mul(height)
    }

    fn text_operator(&mut self, operator: &[u8], operands: &[Object], run: &mut Run) {
        let number = |index: usize| {
            operands
                .get(index)
                .and_then(Object::as_number)
                .unwrap_or(0.0)
        };
        let state = &mut run.state;
        match operator {
            b"BT" => {
                run.text_matrix = Transform::IDENTITY;
                run.line_matrix = Transform::IDENTITY;
            }
            b"ET" => {
                let shapes = std::mem::take(&mut run.text_clip);
                if !shapes.is_empty() {
                    let mut clip = Clip { shapes, clip: None };
                    let bounds = whole_pixels(&clip.bounds());
                    run.state.clip_box = run.state.clip_box.intersect(&bounds);
                    clip.clip = run.state.clip.take();
                    run.state.clip = Some(Rc::new(clip));
                }
            }
            b"Tc" => state.char_spacing = number(0),
            b"Tw" => state.word_spacing = number(0),
            b"Tz" => state.scale = number(0) / 100.0,
            b"TL" => state.leading = number(0),
            b"Ts" => state.rise = number(0),
            b"Tr" => state.mode = number(0) as i64,
            b"Tf" if operands.len() >= 2 => {
                let name = operands[0].as_name().unwrap_or(b"").to_vec();
                let font = self.font(&name);
                if font.is_none() {
                    self.notes
                        .add("text in a font the page does not have is not drawn");
                }
                state.font = font;
                state.size = number(1);
            }
            b"Td" | b"TD" => {
                if operator == b"TD" {
                    state.leading = -number(1);
                }
                run.next_line(number(0), number(1));
            }
            b"Tm" if operands.len() >= 6 => {
                run.line_matrix = Transform::new(
                    number(0),
                    number(1),
                    number(2),
                    number(3),
                    number(4),
                    number(5),
                );
                run.text_matrix = run.line_matrix;
            }
            b"T*" => run.next_line(0.0, -run.state.leading),
            b"Tj" => {
                if let Some(Object::String(bytes)) = operands.first() {
                    self.show(bytes, run);
                }
            }
            b"'" | b"\"" => {
                if operator == b"\"" && operands.len() >= 3 {
                    state.word_spacing = number(0);
                    state.char_spacing = number(1);
                }
                run.next_line(0.0, -run.state.leading);
                if let Some(Object::String(bytes)) = operands.last() {
                    self.show(bytes, run);
                }
            }
            b"TJ" => {
                for item in operands.first().and_then(Object::as_array).unwrap_or(&[]) {
                    if let Object::String(bytes) = item {
                        self.show(bytes, run);
                    } else if let Some(adjust) = item.as_number() {
                        let state = &run.state;
                        let shift = -adjust / 1000.0 * state.size;
                        let is_vertical =
                            state.font.as_ref().is_some_and(|font| font.text.vertical);
                        let shift = if is_vertical {
                            Transform::translate(0.0, shift)
                        } else {
                            Transform::translate(shift * state.scale, 0.0)
                        };
                        run.text_matrix = run.text_matrix.then(&shift);
                    }
                }
            }
            _ => {}
        }
    }

    /// Draws a string's glyphs, each at the text's position, which moves on.
    fn show(&mut self, bytes: &[u8], run: &mut Run) {
        let Some(font) = run.state.font.clone() else {
            return;
        };
        let mut codes = Vec::new();
        font.text.codes(bytes, &mut codes);
        if self.work.take(32 * codes.len() as u64).is_err() {
            self.fail(TOO_MUCH);
            return;
        }
        let is_hidden = run.is_hidden();
        // The stroke of a text's outlines is as wide as the page's lines.
        for code in &codes {
            if self.failed.is_some() {
                return;
            }
            let state = &run.state;
            let size = Transform::new(
                state.size * state.scale,
                0.0,
                0.0,
                state.size,
                0.0,
                state.rise,
            );
            let vertical = font.vertical(code);
            let to_page = state.ctm.then(&run.text_matrix).then(&size);
            let placed = match vertical {
                Some([_, x, y]) => to_page.then(&Transform::translate(-x, -y)),
                None => to_page,
            };
            if !is_hidden && placed.is_finite() {
                self.glyph(&font, code, &placed, run);
            }
            let state = &run.state;
            let spacing = state.char_spacing
                + if code.word_space {
                    state.word_spacing
                } else {
                    0.0
                };
            let step = match vertical {
                Some([advance, ..]) => Transform::translate(0.0, advance * state.size + spacing),
                None => {
                    let advance = code.advance * state.size + spacing;
                    Transform::translate(advance * state.scale, 0.0)
                }
            };
            run.text_matrix = run.text_matrix.then(&step);
        }
    }

    fn glyph(
        &mut self,
        font: &Rc<DrawFont>,
        code: &crate::io::pdf::font::Code,
        placed: &Transform,
        run: &mut Run,
    ) {
        let state = &run.state;
        if let Some(drawn) = font.drawn() {
            // A Type 3 glyph is a drawing of its own, unseen in mode 3.
            let glyph = u8::try_from(code.code)
                .ok()
                .and_then(|code| drawn.glyphs.get(&code));
            let Some(glyph) = glyph.filter(|_| state.mode != 3) else {
                return;
            };
            let Some(content) = self.document.whole_stream(glyph) else {
                return;
            };
            let resources = match &drawn.resources {
                Some(own) => Some(Resources::new(own.clone())),
                None => self.resources.clone(),
            };
            let mut inner = state.clone();
            inner.ctm = placed.then(&drawn.matrix);
            // Its lines and shapes are the text's colour.
            inner.stroke = inner.fill.clone();
            inner.stroke_alpha = inner.fill_alpha;
            inner.mode = 0;
            let is_colored = self.is_colored_from_outside;
            self.run_apart(&content, resources, inner, is_colored);
            return;
        }
        if state.mode == 3 {
            return;
        }
        if let Some(trouble) = font.trouble {
            let why = match trouble {
                Trouble::Missing => "that is not in the file",
                Trouble::Unreadable => "that cannot be read",
            };
            self.notes.add(&format!(
                "text in a font {why} is drawn in another: {}",
                font.text.name
            ));
        }
        let Some(outline) = font.outline(code, &mut self.sources.stand_ins) else {
            // A code of a composite font that nothing makes a character of
            // is one all the same.
            let is_blank = match font.character(code.code) {
                Some(character) => character.is_whitespace() || character.is_control(),
                None => !font.text.is_composite(),
            };
            if !is_blank {
                self.notes.add("a character no font here has is not drawn");
            }
            return;
        };
        if outline.path.segments.is_empty() {
            return;
        }
        let transform = placed.then(&outline.to_em);
        let mode = state.mode;
        let shape = || Shape::fill(Rc::clone(&outline.path), transform);
        if matches!(mode, 0 | 2 | 4 | 6) {
            self.paint(
                shape(),
                FillRule::NonZero,
                &run.state.fill,
                run.state.fill_alpha,
                &run.state,
            );
        }
        if matches!(mode, 1 | 2 | 5 | 6) {
            // The outline in the page's own space, where its line is as
            // wide as it says.
            let state = &run.state;
            if let Some(inverse) = state.ctm.invert() {
                let mut path = Path::default();
                path.append(&outline.path, &inverse.then(&transform));
                // A letter's outline keeps its width: files thicken
                // letters by a hair, and a pixel would make them bold.
                let style = Rc::new(self.style(state));
                self.paint_stroke(Shape::stroke(Rc::new(path), state.ctm, style), state);
            }
        }
        if mode >= 4 {
            run.text_clip.push(ClipShape {
                shape: shape(),
                rule: FillRule::NonZero,
                clip: None,
            });
        }
    }
}

/// One content stream being run.
struct Run {
    state: State,
    saved: Vec<State>,
    path: Path,
    /// Where the current subpath began, and where the path is.
    start: Point,
    at: Point,
    /// The rule of a clip to be cut once the path is painted.
    clip: Option<FillRule>,
    text_matrix: Transform,
    line_matrix: Transform,
    text_clip: Vec<ClipShape>,
    /// Open marked content, and whether each is on a layer that is off.
    hidden: Vec<bool>,
}

impl Run {
    fn is_hidden(&self) -> bool {
        self.hidden.contains(&true)
    }

    fn move_to(&mut self, point: Point) {
        // A move after a move takes its place.
        if let Some(Segment::Move(_)) = self.path.segments.last() {
            self.path.segments.pop();
        }
        self.path.move_to(point);
        self.start = point;
        self.at = point;
    }

    fn line_to(&mut self, point: Point) {
        self.open();
        self.path.line_to(point);
        self.at = point;
    }

    fn curve_to(&mut self, first: Point, second: Point, end: Point) {
        self.open();
        self.path.cubic_to(first, second, end);
        self.at = end;
    }

    /// Starts a subpath where the last one closed, or at the first point.
    fn open(&mut self) {
        match self.path.segments.last() {
            None | Some(Segment::Close) => self.path.move_to(self.at),
            _ => {}
        }
    }

    fn close(&mut self) {
        if !matches!(self.path.segments.last(), None | Some(Segment::Close)) {
            self.path.close();
            self.at = self.start;
        }
    }

    fn next_line(&mut self, x: f64, y: f64) {
        self.line_matrix = self.line_matrix.then(&Transform::translate(x, y));
        self.text_matrix = self.line_matrix;
    }
}

pub fn filled(shape: Shape, rule: FillRule, paint: Paint) -> Item {
    Item::Fill(Fill {
        shape,
        rule,
        paint,
        clip: None,
        blend: Blend::Normal,
    })
}

/// An item's own clip within the state's.
fn joined(own: Option<Rc<Clip>>, outer: &Option<Rc<Clip>>) -> Option<Rc<Clip>> {
    let (Some(own), Some(outer)) = (&own, outer) else {
        return own.or_else(|| outer.clone());
    };
    Some(Rc::new(Clip {
        shapes: own
            .shapes
            .iter()
            .map(|part| ClipShape {
                shape: part.shape.copy(),
                rule: part.rule,
                clip: part.clip.clone(),
            })
            .collect(),
        clip: match &own.clip {
            Some(inner) => joined(Some(Rc::clone(inner)), &Some(Rc::clone(outer))),
            None => Some(Rc::clone(outer)),
        },
    }))
}

fn has_blends(items: &[Item]) -> bool {
    items.iter().any(|item| match item {
        Item::Fill(fill) => fill.blend != Blend::Normal,
        Item::Picture(picture) => picture.blend != Blend::Normal,
        Item::Group(group) => {
            group.blend != Blend::Normal || (!group.isolated && has_blends(&group.items))
        }
        Item::Filtered(_) => false,
    })
}

/// A rectangle's path, whichever corners it is given by.
pub fn box_path(x0: f64, y0: f64, x1: f64, y1: f64) -> Path {
    let mut path = Path::default();
    path.move_to(Point::new(x0, y0));
    path.line_to(Point::new(x1, y0));
    path.line_to(Point::new(x1, y1));
    path.line_to(Point::new(x0, y1));
    path.close();
    path
}

/// The whole pixels an area touches, but for a hair at its edges.
pub fn whole_pixels(area: &Rect) -> Rect {
    if area.is_empty() && !area.is_flat() {
        return Rect::EMPTY;
    }
    Rect {
        left: (area.left + 0.01).floor(),
        top: (area.top + 0.01).floor(),
        right: (area.right - 0.01).ceil(),
        bottom: (area.bottom - 0.01).ceil(),
    }
}

/// The rectangle a path is on the device, when it is one standing upright.
fn rectangle(path: &Path, transform: &Transform) -> Option<Rect> {
    let mut corners = Vec::with_capacity(5);
    for (index, segment) in path.segments.iter().enumerate() {
        match segment {
            Segment::Move(point) if index == 0 => corners.push(transform.apply(*point)),
            Segment::Line(point) if corners.len() < 5 => corners.push(transform.apply(*point)),
            Segment::Close if index + 1 == path.segments.len() => {}
            _ => return None,
        }
    }
    let near = |a: f64, b: f64| (a - b).abs() < 0.01;
    if corners.len() == 5 {
        let last = corners.pop()?;
        if !near(last.x, corners[0].x) || !near(last.y, corners[0].y) {
            return None;
        }
    }
    let [a, b, c, d] = corners[..] else {
        return None;
    };
    let is_across = near(a.y, b.y) && near(b.x, c.x) && near(c.y, d.y) && near(d.x, a.x);
    let is_down = near(a.x, b.x) && near(b.y, c.y) && near(c.x, d.x) && near(d.y, a.y);
    if !is_across && !is_down {
        return None;
    }
    let mut area = Rect::EMPTY;
    for corner in [a, b, c, d] {
        area.include(corner);
    }
    Some(area)
}

/// The pixel a rule thinner than one is drawn in, from where its left or
/// upper edge is: that edge to the nearest one between pixels.
fn rule_pixel(edge: f64) -> f64 {
    (edge + 0.5).floor()
}

/// An upright rectangle with each side that is shorter than a pixel made
/// a whole one.
fn at_least_a_pixel(area: &Rect) -> Rect {
    let side = |from: f64, to: f64| {
        if to - from >= 1.0 {
            (from, to - from)
        } else {
            (rule_pixel(from), 1.0)
        }
    };
    let (left, width) = side(area.left, area.right);
    let (top, height) = side(area.top, area.bottom);
    Rect::new(left, top, width, height)
}

/// A path of nothing but lines along the device's rows and columns, its
/// points moved to the middles of the pixels a stroke `width` pixels wide
/// is drawn in; `None` for any other path.
fn on_pixels(path: &Path, transform: &Transform, width: f64) -> Option<Path> {
    let mut moved = Path::default();
    let mut last = Point::new(0.0, 0.0);
    let middle = |at: f64| rule_pixel(at - width / 2.0) + 0.5;
    let on_middles = |point: Point| Point::new(middle(point.x), middle(point.y));
    for segment in &path.segments {
        let segment = match segment {
            Segment::Move(point) => {
                last = transform.apply(*point);
                Segment::Move(on_middles(last))
            }
            Segment::Line(point) => {
                let point = transform.apply(*point);
                let is_upright = (point.x - last.x).abs() < 0.01 || (point.y - last.y).abs() < 0.01;
                if !is_upright {
                    return None;
                }
                last = point;
                Segment::Line(on_middles(point))
            }
            Segment::Close => Segment::Close,
            Segment::Quad(..) | Segment::Cubic(..) => return None,
        };
        moved.segments.push(segment);
    }
    Some(moved)
}

fn cap(value: i64) -> LineCap {
    match value {
        1 => LineCap::Round,
        2 => LineCap::Square,
        _ => LineCap::Butt,
    }
}

fn join(value: i64) -> LineJoin {
    match value {
        1 => LineJoin::Round,
        2 => LineJoin::Bevel,
        _ => LineJoin::Miter,
    }
}

/// A dash pattern, none when it would never end or never start.
fn dashes(mut lengths: Vec<f64>, offset: f64) -> (Vec<f64>, f64) {
    let is_usable = lengths.iter().all(|length| *length >= 0.0)
        && lengths.iter().sum::<f64>() > 0.0
        && lengths.len() <= 1024;
    if !is_usable {
        return (Vec::new(), 0.0);
    }
    if lengths.len() % 2 == 1 {
        lengths.extend_from_within(..);
    }
    (lengths, offset)
}

/// An inline image's key, written out.
fn full_name(name: Vec<u8>) -> Vec<u8> {
    match name.as_slice() {
        b"W" => b"Width".to_vec(),
        b"H" => b"Height".to_vec(),
        b"BPC" => b"BitsPerComponent".to_vec(),
        b"CS" => b"ColorSpace".to_vec(),
        b"D" => b"Decode".to_vec(),
        b"IM" => b"ImageMask".to_vec(),
        b"I" => b"Interpolate".to_vec(),
        b"F" => b"Filter".to_vec(),
        b"DP" => b"DecodeParms".to_vec(),
        _ => name,
    }
}

/// Where an inline image's data ends: before an `EI` between whitespace
/// that content follows, not more data.
fn inline_end(bytes: &[u8], from: usize) -> usize {
    let mut at = from;
    while let Some(found) = find(bytes, b"EI", at) {
        let before = found == from || bytes[found - 1].is_ascii_whitespace();
        let rest = &bytes[found + 2..];
        let after = rest.first().is_none_or(u8::is_ascii_whitespace);
        let is_text = rest
            .iter()
            .take(12)
            .all(|byte| (0x20..0x7F).contains(byte) || byte.is_ascii_whitespace());
        if before && after && is_text {
            return if found > from { found - 1 } else { found };
        }
        at = found + 2;
    }
    bytes.len()
}
