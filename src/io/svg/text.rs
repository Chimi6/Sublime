//! `text`: characters gathered from the element and its spans with the
//! positions and styles they carry, set in fonts as glyph outlines, and
//! painted as paths.
//!
//! Set here: families, weights and slants (made from the regular face
//! when a family lacks them), kerning, ligatures, positions for each
//! character, anchors, spacing, `textLength`, baseline shifts, text on a
//! path, underlines and the like, right-to-left runs, and Arabic joining.
//! Scripts that need more shaping than that are set letter by letter, and
//! vertical text level; both are noted.

use std::rc::Rc;

use super::fonts::{Found, Purpose};
use super::scene::Builder;
use super::shapes::{path_length, shape_path};
use super::style::{Anchor, Axis, Context, Style, compute_style, conditions_pass, transform_of};
use super::values;
use crate::draw::geom::{Path, Point, Rect, Segment, Transform};
use crate::draw::list::Item;
use crate::draw::stroke::{LineCap, LineJoin, StrokeStyle, stroke};
use crate::io::font::layout::Shaped;
use crate::io::font::script::script;

/// The most characters one `text` element sets.
const MAX_CHARACTERS: usize = 200_000;

/// What a glyph set costs of the drawing's budget.
const GLYPH_WORK: u64 = 16;

/// A character to set: which span it is of and the positions written for
/// it.
#[derive(Debug, Clone, Copy)]
struct Character {
    char: char,
    span: usize,
    x: Option<f64>,
    y: Option<f64>,
    dx: f64,
    dy: f64,
    rotate: f64,
}

/// A run of text with one style.
struct Span {
    context: Context,
    /// How far up the baseline is moved.
    shift: f64,
    /// Lines drawn with the text: what they are, and the span whose paint
    /// they take.
    lines: Vec<(Line, usize)>,
    /// The `textPath` it is on.
    path: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Under,
    Over,
    Through,
}

/// A path text runs along.
struct Track {
    /// Points and how far along the path each is.
    points: Vec<(Point, f64)>,
    start: f64,
}

/// `textLength` on a run of characters.
struct Stretch {
    from: usize,
    to: usize,
    length: f64,
    /// Whether the glyphs stretch too, rather than the gaps alone.
    glyphs: bool,
}

#[derive(Default)]
struct Gathered {
    characters: Vec<Character>,
    spans: Vec<Span>,
    tracks: Vec<Track>,
    stretches: Vec<Stretch>,
    /// The `text` element and those in it.
    elements: Vec<usize>,
    /// Characters that start text on a path.
    track_starts: Vec<usize>,
}

/// A glyph (or a ligature) in place.
#[derive(Debug, Clone)]
struct Glyph {
    face: Option<Found>,
    glyph: u16,
    /// The first of the characters it stands for.
    first: usize,
    /// Whether it goes on from the glyph before, for the same character.
    follows: bool,
    /// Where it stands on the baseline.
    x: f64,
    y: f64,
    advance: f64,
    /// What of the advance is letter spacing: none is due after the last
    /// letter of a line.
    spacing: f64,
    /// For a mark: the character whose glyph it is set on, and where from
    /// there, across and up.
    attached: Option<(usize, f64, f64)>,
    rotate: f64,
    /// How much wider than drawn (`lengthAdjust`).
    widen: f64,
    small: bool,
}

/// Glyphs of one span as one path, in user space.
struct Painted {
    path: Path,
    style: Style,
}

struct Laid {
    painted: Vec<Painted>,
    bounds: Rect,
}

/// The positions an element gives its characters.
#[derive(Default)]
struct Positions {
    x: Vec<f64>,
    y: Vec<f64>,
    dx: Vec<f64>,
    dy: Vec<f64>,
    rotate: Vec<f64>,
}

impl Builder<'_, '_> {
    /// Draws a `text` element.
    pub fn text(&mut self, index: usize, context: &Context, out: &mut Vec<Item>) {
        let laid = self.lay_out(index, context, true);
        for painted in laid.painted {
            if !painted.style.visible || painted.path.is_empty() {
                continue;
            }
            let inner = Context {
                style: painted.style,
                ..context.clone()
            };
            let path = Rc::new(painted.path);
            self.paint_path(path, Some(laid.bounds), false, &inner, out);
        }
    }

    /// A `text` element's box: its characters' cells, as the
    /// specification has it, not their ink.
    pub fn text_bounds(&mut self, index: usize, context: &Context, transform: &Transform) -> Rect {
        let laid = self.lay_out(index, context, false);
        if laid.bounds.is_empty() {
            return Rect::EMPTY;
        }
        laid.bounds.transformed(transform)
    }

    /// Everything a `text` element draws as one path (for a clip).
    pub fn text_outline(&mut self, index: usize, context: &Context) -> Path {
        let mut path = Path::default();
        for painted in self.lay_out(index, context, true).painted {
            if painted.style.visible {
                path.append(&painted.path, &Transform::IDENTITY);
            }
        }
        path
    }

    fn lay_out(&mut self, index: usize, context: &Context, report: bool) -> Laid {
        let mut gathered = Gathered::default();
        let mut positions = Vec::new();
        self.gather(
            &mut gathered,
            &mut positions,
            index,
            context,
            (0.0, None),
            &[],
        );
        // A trailing space is not set, unless spaces are kept.
        if let Some(last) = gathered.characters.last()
            && last.char == ' '
            && !gathered.spans[last.span].context.style.text.preserve_space
        {
            gathered.characters.pop();
        }
        self.spend(gathered.characters.len() as u64 * GLYPH_WORK);
        if self.failed() {
            gathered.characters.clear();
        }
        if report {
            self.note_scripts(&gathered);
        }
        let mut glyphs = self.shape_glyphs(&gathered);
        self.place(&gathered, &mut glyphs);
        self.painted(&gathered, &glyphs, report)
    }

    /// Gathers the characters of an element and the spans in it.
    /// `inherited` is the baseline's shift so far and the path the text is
    /// on.
    #[allow(clippy::too_many_arguments)]
    fn gather(
        &mut self,
        gathered: &mut Gathered,
        positions: &mut Vec<(usize, Positions)>,
        index: usize,
        context: &Context,
        inherited: (f64, Option<usize>),
        lines: &[(Line, usize)],
    ) {
        let node = self.node(index);
        let (mut shift, path) = inherited;
        shift += self.baseline_shift(index, context);
        let start = gathered.characters.len();
        let list = |name: &str, axis: Axis| -> Vec<f64> {
            let lengths = node.attribute(name).and_then(values::lengths);
            lengths
                .unwrap_or_default()
                .into_iter()
                .map(|length| context.resolve(length, axis))
                .collect()
        };
        let rotations = node.attribute("rotate").and_then(|text| {
            text.split(|ch: char| ch == ',' || ch.is_ascii_whitespace())
                .filter(|part| !part.is_empty())
                .map(|part| part.parse::<f64>().ok().filter(|angle| angle.is_finite()))
                .collect::<Option<Vec<f64>>>()
        });
        positions.push((
            start,
            Positions {
                x: list("x", Axis::X),
                y: list("y", Axis::Y),
                dx: list("dx", Axis::X),
                dy: list("dy", Axis::Y),
                rotate: rotations.unwrap_or_default(),
            },
        ));
        // A path has no positions to give: only its text's spans do.
        if node.name == "textPath"
            && let Some((_, own)) = positions.last_mut()
        {
            *own = Positions::default();
        }
        gathered.elements.push(index);
        let span = gathered.spans.len();
        let mut lines = lines.to_vec();
        let decoration = node
            .property("text-decoration-line")
            .or_else(|| node.property("text-decoration"));
        for word in decoration.unwrap_or("").split_whitespace() {
            let line = match word {
                "underline" => Line::Under,
                "overline" => Line::Over,
                "line-through" => Line::Through,
                _ => continue,
            };
            if lines.len() < 32 {
                lines.push((line, span));
            }
        }
        gathered.spans.push(Span {
            context: context.clone(),
            shift,
            lines: lines.clone(),
            path,
        });
        for child in &node.children {
            let child_node = self.node(*child);
            if let Some(text) = child_node.text() {
                self.spend(text.len() as u64);
                self.gather_text(gathered, positions, text, span);
                continue;
            }
            if child_node.property("display") == Some("none") || !conditions_pass(child_node) {
                continue;
            }
            self.spend(64);
            if self.failed() || gathered.characters.len() > MAX_CHARACTERS {
                break;
            }
            let inner = Context {
                style: compute_style(child_node, context),
                ..context.clone()
            };
            match child_node.name.as_ref() {
                "tspan" | "a" => {
                    self.gather(gathered, positions, *child, &inner, (shift, path), &lines);
                }
                "textPath" if path.is_none() => {
                    let Some(track) = self.track(*child, &inner) else {
                        continue;
                    };
                    gathered.tracks.push(track);
                    gathered.track_starts.push(gathered.characters.len());
                    let track = Some(gathered.tracks.len() - 1);
                    self.gather(gathered, positions, *child, &inner, (shift, track), &lines);
                }
                "tref" => self
                    .notes
                    .add("text taken from another element (tref) is not drawn"),
                _ => {}
            }
        }
        positions.pop();
        let length = context.optional_length(node, "textLength", Axis::X);
        // One inside another counts, and the outer one does not.
        let holds_another = gathered.stretches.iter().any(|inner| inner.from >= start);
        if let Some(length) = length.filter(|length| {
            *length > 0.0 && length.is_finite() && !holds_another
        }) {
            gathered.stretches.push(Stretch {
                from: start,
                to: gathered.characters.len(),
                length,
                glyphs: node.attribute("lengthAdjust") == Some("spacingAndGlyphs"),
            });
        }
    }

    /// Adds a piece of text, its spaces collapsed unless they are kept.
    fn gather_text(
        &mut self,
        gathered: &mut Gathered,
        positions: &[(usize, Positions)],
        text: &str,
        span: usize,
    ) {
        let preserve = gathered.spans[span].context.style.text.preserve_space;
        for char in text.chars() {
            let char = if matches!(char, '\n' | '\r' | '\t') {
                ' '
            } else {
                char
            };
            if char.is_control() || matches!(char, '\u{200b}' | '\u{feff}') {
                continue;
            }
            let at = gathered.characters.len();
            // A space follows another, or nothing: it is dropped.
            let after_space = gathered
                .characters
                .last()
                .is_none_or(|before| before.char == ' ');
            if char == ' ' && !preserve && after_space {
                continue;
            }
            if at > MAX_CHARACTERS {
                self.fail(super::scene::TOO_MUCH);
                return;
            }
            // The innermost element that has a position for this place.
            let own = |list: fn(&Positions) -> &Vec<f64>| {
                positions
                    .iter()
                    .rev()
                    .find_map(|(start, own)| list(own).get(at - start).copied())
            };
            // The last angle of a list goes on to the end.
            let rotate = positions
                .iter()
                .rev()
                .find_map(|(start, own)| own.rotate.get(at - start).or(own.rotate.last()));
            gathered.characters.push(Character {
                char,
                span,
                x: own(|own| &own.x),
                y: own(|own| &own.y),
                dx: own(|own| &own.dx).unwrap_or(0.0),
                dy: own(|own| &own.dy).unwrap_or(0.0),
                rotate: rotate.copied().unwrap_or(0.0),
            });
        }
    }

    /// How far up an element moves its text from its parent's baseline.
    fn baseline_shift(&mut self, index: usize, context: &Context) -> f64 {
        let node = self.node(index);
        let size = context.style.font_size;
        let own = node
            .property("baseline-shift")
            .or_else(|| node.css_property("vertical-align"));
        let shift = match own {
            None | Some("baseline" | "inherit") => 0.0,
            Some("sub") => -0.2 * size,
            Some("super") => 0.4 * size,
            Some(value) => match values::length(value) {
                Some(length) if length.unit == values::Unit::Percent => {
                    length.value / 100.0 * size
                }
                Some(length) => context.resolve(length, Axis::Y),
                None => 0.0,
            },
        };
        let line = ["alignment-baseline", "dominant-baseline"]
            .iter()
            .find_map(|name| node.property(name));
        let Some(line) = line.filter(|line| !matches!(*line, "auto" | "baseline" | "alphabetic"))
        else {
            return shift;
        };
        let text = Rc::clone(&context.style.text);
        let found = self.sources.fonts.borrow_mut().face_for('x', &text);
        let mut book = self.sources.fonts.borrow_mut();
        let (ascent, descent, x_height) = match found {
            Some(found) => {
                let font = &book.face(found.face).font;
                let em = f64::from(font.units_per_em);
                (
                    f64::from(font.ascent) / em,
                    f64::from(font.descent) / em,
                    font.x_height() / em,
                )
            }
            None => (0.8, -0.2, 0.5),
        };
        let baseline = match line {
            "middle" => x_height / 2.0,
            "central" => (ascent + descent) / 2.0,
            "hanging" | "text-top" => ascent * 0.8,
            "mathematical" => ascent * 0.5,
            "text-before-edge" | "before-edge" | "top" => ascent,
            "text-after-edge" | "after-edge" | "ideographic" | "text-bottom" | "bottom" => descent,
            _ => 0.0,
        };
        shift - baseline * size
    }

    /// The path a `textPath` runs its text along.
    fn track(&mut self, index: usize, context: &Context) -> Option<Track> {
        let node = self.node(index);
        // SVG 2 writes the path here; otherwise it is another element's.
        let (path, own, declared) = match node.attribute("path") {
            Some(data) => {
                self.spend(data.len() as u64);
                (values::path_data(data), Transform::IDENTITY, None)
            }
            None => {
                let target = self.node(self.document.reference(node.href()?)?);
                self.spend(target.property("d").map_or(0, str::len) as u64);
                (
                    shape_path(target, context)?,
                    transform_of(target, context, Point::default()),
                    path_length(target),
                )
            }
        };
        let mut points: Vec<(Point, f64)> = Vec::new();
        let size = path.control_bounds().transformed(&own).width().max(1.0);
        for line in path.flatten(&own, size / 5000.0) {
            let closing = line.closed.then(|| line.points[0]);
            for (at, point) in line.points.iter().copied().chain(closing).enumerate() {
                let along = match points.last() {
                    // A new subpath starts where the one before ended.
                    Some((_, along)) if at == 0 => *along,
                    Some((before, along)) => along + point.minus(*before).length(),
                    None => 0.0,
                };
                points.push((point, along));
            }
        }
        let total = points.last()?.1;
        let start = node.attribute("startOffset").and_then(values::length);
        let start = start.map_or(0.0, |length| match length.unit {
            values::Unit::Percent => length.value / 100.0 * total,
            // In the units `pathLength` measures the path with.
            _ => {
                let unit = declared.map_or(1.0, |declared| total / declared);
                context.resolve(length, Axis::Diagonal) * unit
            }
        });
        Some(Track { points, start })
    }

    /// Notes what the setting does not do for this text.
    fn note_scripts(&mut self, gathered: &Gathered) {
        let mut unshaped: Vec<&'static str> = Vec::new();
        for character in &gathered.characters {
            let name = script(character.char);
            let needs_shaping = matches!(
                name,
                "Devanagari"
                    | "Bengali"
                    | "Gurmukhi"
                    | "Gujarati"
                    | "Oriya"
                    | "Tamil"
                    | "Telugu"
                    | "Kannada"
                    | "Malayalam"
                    | "Sinhala"
                    | "Myanmar"
                    | "Khmer"
                    | "Tibetan"
                    | "Syriac"
                    | "Mongolian"
            );
            if needs_shaping && !unshaped.contains(&name) {
                unshaped.push(name);
            }
        }
        for name in unshaped {
            self.notes.add(&format!(
                "{name} text is set letter by letter, without its joined forms"
            ));
        }
        let asks_features = |index: &usize| {
            let node = self.node(*index);
            ["font-feature-settings", "font-variation-settings"]
                .iter()
                .any(|name| node.property(name).is_some_and(|value| value != "normal"))
        };
        if gathered.elements.iter().any(asks_features) {
            self.notes
                .add("font features and variations asked for by name are not applied");
        }
        let is_vertical = |span: &Span| span.context.style.text.vertical;
        if gathered.spans.iter().any(is_vertical) {
            self.notes.add("vertical text is set level");
        }
    }

    /// Turns the characters into glyphs in reading order, not yet placed.
    fn shape_glyphs(&mut self, gathered: &Gathered) -> Vec<Glyph> {
        let mut glyphs: Vec<Glyph> = Vec::with_capacity(gathered.characters.len());
        let characters = &gathered.characters;
        let mut book = self.sources.fonts.borrow_mut();
        let mut from = 0;
        while from < characters.len() {
            // A run: characters of one span, script and face. A place of
            // its own ends one, but not between letters that join.
            let first = characters[from];
            let style = &gathered.spans[first.span].context.style;
            let text = &style.text;
            let small = text.small_caps && first.char.is_lowercase();
            let shown = |character: &Character| {
                if text.small_caps && character.char.is_lowercase() {
                    character.char.to_uppercase().next().unwrap_or(character.char)
                } else {
                    character.char
                }
            };
            let face = book.face_for(shown(&first), text);
            let run_script = layout_script(first.char);
            let mut to = from + 1;
            while let Some(next) = characters.get(to)
                && next.span == first.span
                && (run_script == *b"arab" || next.x.is_none() && next.y.is_none())
                && (text.small_caps && next.char.is_lowercase()) == small
                && (is_mark(next.char) || layout_script(next.char) == run_script)
                && (is_mark(next.char) && face.is_some()
                    || book.face_for(shown(next), text) == face)
            {
                to += 1;
            }
            let run = &characters[from..to];
            let Some(found) = face else {
                glyphs.extend((from..to).map(|at| Glyph::missing(at, characters[at].rotate)));
                from = to;
                continue;
            };
            let face = book.face(found.face);
            let mut shaped: Vec<Shaped> = run
                .iter()
                .map(|character| Shaped {
                    glyph: face
                        .font
                        .glyph(mirrored(shown(character), style))
                        .unwrap_or(0),
                    characters: 1,
                    is_placed: character.x.is_some()
                        || character.y.is_some()
                        || (character.dx, character.dy) != (0.0, 0.0)
                        || character.rotate != 0.0,
                })
                .collect();
            if run_script == *b"arab" {
                let around = |at: Option<usize>| {
                    at.and_then(|at| characters.get(at)).map(|found| found.char)
                };
                join_arabic(face, characters, from, &mut shaped, &around);
            }
            face.substitute(run_script, Purpose::Compose, &mut shaped);
            if text.letter_spacing == 0.0 || run_script == *b"arab" {
                face.substitute(run_script, Purpose::Ligatures, &mut shaped);
            }
            let marks = face.lookups(run_script, Purpose::Marks);
            let scale = size_of(style, small) / f64::from(face.font.units_per_em);
            let mut at = from;
            // The letter and the mark before, for a mark to be set on.
            let mut letter = None;
            let mut mark: Option<(u16, usize)> = None;
            for part in &shaped {
                let follows = part.characters == 0;
                let own = if follows { at - 1 } else { at };
                let mut advance = f64::from(face.font.advance(part.glyph)) * scale;
                let mut spacing = 0.0;
                let mut attached = None;
                if is_mark(characters[own].char) {
                    let set_on = |base: Option<(u16, usize)>, on_mark: bool| {
                        let (base, place) = base?;
                        let (dx, dy) = face.font.attachment(&marks, base, part.glyph, on_mark)?;
                        Some((place, f64::from(dx) * scale, f64::from(dy) * scale))
                    };
                    attached = set_on(mark, true).or_else(|| set_on(letter, false));
                    if attached.is_some() {
                        advance = 0.0;
                    }
                    mark = Some((part.glyph, own));
                } else {
                    letter = Some((part.glyph, own));
                    mark = None;
                    if !follows {
                        spacing = text.letter_spacing;
                    }
                    if characters[own].char == ' ' {
                        advance += text.word_spacing;
                    }
                }
                glyphs.push(Glyph {
                    face: Some(found),
                    glyph: part.glyph,
                    first: own,
                    follows,
                    x: 0.0,
                    y: 0.0,
                    advance: advance + spacing,
                    spacing,
                    attached,
                    rotate: characters[own].rotate,
                    widen: 1.0,
                    small,
                });
                at += part.characters;
            }
            from = to;
        }
        // Letters are kerned even where one span ends and the next begins.
        for at in 1..glyphs.len() {
            let (before, after) = glyphs.split_at_mut(at);
            let (left, right) = (&mut before[at - 1], &after[0]);
            let style_of = |glyph: &Glyph| {
                &gathered.spans[characters[glyph.first].span].context.style
            };
            let (style, next_style) = (style_of(left), style_of(right));
            if !style.text.kerning
                || left.face != right.face
                || size_of(style, left.small) != size_of(next_style, right.small)
            {
                continue;
            }
            if let Some(found) = left.face {
                let face = book.face(found.face);
                let script = layout_script(characters[left.first].char);
                let lookups = face.lookups(script, Purpose::Kerning);
                let closer = face.font.kerning(&lookups, left.glyph, right.glyph);
                left.advance += f64::from(closer) * size_of(style, left.small)
                    / f64::from(face.font.units_per_em);
            }
        }
        glyphs
    }

    /// Puts the glyphs in their places on the line.
    fn place(&mut self, gathered: &Gathered, glyphs: &mut Vec<Glyph>) {
        for stretch in &gathered.stretches {
            let within = |glyph: &Glyph| glyph.first >= stretch.from && glyph.first < stretch.to;
            let count = glyphs.iter().filter(|glyph| within(glyph)).count();
            let natural: f64 = glyphs
                .iter()
                .filter(|glyph| within(glyph))
                .map(|glyph| glyph.advance)
                .sum();
            if count == 0 || natural <= 0.0 {
                continue;
            }
            let mut left = count;
            for glyph in glyphs.iter_mut().filter(|glyph| within(glyph)) {
                left -= 1;
                if stretch.glyphs {
                    glyph.widen *= stretch.length / natural;
                    glyph.advance *= stretch.length / natural;
                } else if left > 0 {
                    glyph.advance += (stretch.length - natural) / (count - 1) as f64;
                }
            }
        }
        // Each chunk (from one absolute position to the next) is put in
        // the order it is seen, laid from its start, and anchored.
        let starts_chunk = |glyph: &Glyph| {
            let character = &gathered.characters[glyph.first];
            !glyph.follows
                && (character.x.is_some()
                    || character.y.is_some()
                    || gathered.track_starts.contains(&glyph.first))
        };
        let (mut x, mut y) = (0.0, 0.0);
        let mut from = 0;
        while from < glyphs.len() {
            let mut to = from + 1;
            while to < glyphs.len() && !starts_chunk(&glyphs[to]) {
                to += 1;
            }
            let first = gathered.characters[glyphs[from].first];
            let span = &gathered.spans[first.span];
            let is_track_start = gathered.track_starts.contains(&glyphs[from].first);
            if is_track_start {
                (x, y) = (0.0, 0.0);
            }
            x = first.x.unwrap_or(x);
            // On a path the baseline is the path, whatever `y` says.
            if span.path.is_none() {
                y = first.y.unwrap_or(y);
            }
            let start = x + first.dx;
            let right_to_left = span.context.style.text.right_to_left;
            into_visual_order(&mut glyphs[from..to], &gathered.characters, right_to_left);
            for glyph in &mut glyphs[from..to] {
                let character = &gathered.characters[glyph.first];
                if !glyph.follows {
                    x += character.dx;
                    y += character.dy;
                }
                glyph.x = x;
                glyph.y = y;
                x += glyph.advance;
            }
            // The chunk's ends, wherever `dx` has put its letters, and the
            // place it is anchored to, its first letter's own shift
            // included (SVG 2's algorithm).
            let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
            for glyph in &glyphs[from..to] {
                let end = glyph.x + glyph.advance - glyph.spacing;
                low = low.min(glyph.x.min(end));
                high = high.max(glyph.x.max(end));
            }
            let moved = match (span.context.style.text.anchor, right_to_left) {
                (Anchor::Start, false) | (Anchor::End, true) => start - low,
                (Anchor::Middle, _) => start - (low + high) / 2.0,
                (Anchor::End, false) | (Anchor::Start, true) => start - high,
            };
            for glyph in &mut glyphs[from..to] {
                glyph.x += moved;
            }
            x += moved;
            from = to;
        }
        // Marks go where the letters they are set on went.
        if glyphs.iter().any(|glyph| glyph.attached.is_some()) {
            let mut order: Vec<usize> = (0..glyphs.len()).collect();
            order.sort_by_key(|at| glyphs[*at].first);
            let mut places = std::collections::HashMap::new();
            for at in order {
                let glyph = &mut glyphs[at];
                if let Some((base, dx, dy)) = glyph.attached
                    && let Some((x, y)) = places.get(&base)
                {
                    glyph.x = x + dx;
                    glyph.y = y - dy;
                }
                places.entry(glyph.first).or_insert((glyph.x, glyph.y));
            }
        }
    }

    /// The glyphs' outlines, by span, with the lines drawn along them.
    fn painted(&mut self, gathered: &Gathered, glyphs: &[Glyph], report: bool) -> Laid {
        let mut laid = Laid {
            painted: Vec::new(),
            bounds: Rect::EMPTY,
        };
        let sources = self.sources;
        let mut book = sources.fonts.borrow_mut();
        let mut from = 0;
        while from < glyphs.len() {
            let span_index = gathered.characters[glyphs[from].first].span;
            let mut to = from + 1;
            while to < glyphs.len()
                && gathered.characters[glyphs[to].first].span == span_index
            {
                to += 1;
            }
            let span = &gathered.spans[span_index];
            let style = &span.context.style;
            let mut path = Path::default();
            // Lines under and over go below the letters, one through them
            // above.
            let mut below: Vec<Painted> = Vec::new();
            let mut above: Vec<Painted> = Vec::new();
            for (line, owner) in &span.lines {
                let owner = &gathered.spans[*owner];
                let painted = Painted {
                    path: line_path(&mut book, gathered, &glyphs[from..to], *line, span),
                    style: owner.context.style.clone(),
                };
                match line {
                    Line::Through => above.push(painted),
                    _ => below.push(painted),
                }
            }
            for glyph in &glyphs[from..to] {
                let character = &gathered.characters[glyph.first];
                let Some(found) = glyph.face else {
                    if report && !character.char.is_whitespace() {
                        self.note_missing(character.char);
                    }
                    continue;
                };
                let Some(placed) = placed(gathered, span, glyph) else {
                    continue;
                };
                let face = book.face(found.face);
                if report && !character.char.is_whitespace() {
                    self.note_face(face, found, character.char, style);
                }
                let size = size_of(style, glyph.small);
                let em = f64::from(face.font.units_per_em);
                let scale = size / em;
                let (ascent, descent) = (
                    f64::from(face.font.ascent) * scale,
                    f64::from(face.font.descent) * scale,
                );
                let width = (glyph.advance - glyph.spacing).max(0.0);
                let cell = Rect::new(0.0, -ascent, width, ascent - descent);
                laid.bounds = laid.bounds.union(&cell.transformed(&placed));
                let mut to_user = placed.then(&Transform::scale(scale * glyph.widen, -scale));
                if style.text.italic && !face.description.italic {
                    // Leaned over, as browsers do for a face with no italic.
                    to_user = to_user.then(&Transform::skew_x(14.0));
                }
                let outline = face.outline(glyph.glyph);
                self.spend(outline.segments.len() as u64);
                if style.text.weight >= 600 && face.description.weight + 150 <= style.text.weight.min(700)
                {
                    path.append(&emboldened(&outline, em / 24.0), &to_user);
                } else {
                    path.append(&outline, &to_user);
                }
            }
            laid.painted.append(&mut below);
            let mut style = style.clone();
            style.fill_rule = crate::draw::raster::FillRule::NonZero;
            laid.painted.push(Painted { path, style });
            laid.painted.append(&mut above);
            from = to;
        }
        laid
    }

    fn note_missing(&mut self, char: char) {
        let source = if cfg!(target_arch = "wasm32") {
            "supplied (addFont)"
        } else {
            "installed or given (--font)"
        };
        self.notes.add(&format!(
            "{} text is not drawn: no font {source} has its characters",
            script(char)
        ));
    }

    /// Notes a font used in another's place, once for the pair.
    fn note_face(
        &mut self,
        face: &super::fonts::Face,
        found: Found,
        char: char,
        style: &Style,
    ) {
        if face.font.has_color_glyphs() && script(char) == "Emoji" {
            self.notes
                .add("an emoji is drawn in one colour or not at all: colour fonts are not read");
        }
        if !found.is_substitute {
            return;
        }
        let asked: String = style.text.family.chars().take(80).collect();
        let used: String = face.font.family.chars().take(80).collect();
        if self.substitutions.insert((asked.clone(), used.clone())) {
            self.notes.add(&if asked.is_empty() {
                format!("text that names no font is set in {used}")
            } else {
                format!("text in the font {asked} is set in {used}")
            });
        }
    }
}

impl Glyph {
    fn missing(first: usize, rotate: f64) -> Glyph {
        Glyph {
            face: None,
            glyph: 0,
            first,
            follows: false,
            x: 0.0,
            y: 0.0,
            advance: 0.0,
            spacing: 0.0,
            attached: None,
            rotate,
            widen: 1.0,
            small: false,
        }
    }
}

fn size_of(style: &Style, small: bool) -> f64 {
    style.font_size * if small { 0.8 } else { 1.0 }
}

/// A line along some glyphs, as one rectangle for each stretch of them
/// that is level.
fn line_path(
    book: &mut super::fonts::FontBook,
    gathered: &Gathered,
    glyphs: &[Glyph],
    line: Line,
    span: &Span,
) -> Path {
    let mut path = Path::default();
    let style = &span.context.style;
    let mut pending: Option<(Transform, f64)> = None;
    let found = book.face_for('x', &style.text);
    let (position, thickness) = match found {
        Some(found) => {
            let font = &book.face(found.face).font;
            let scale = style.font_size / f64::from(font.units_per_em);
            let (position, thickness) = match line {
                Line::Under => font.underline(),
                Line::Through => font.strikeout(),
                Line::Over => (f64::from(font.ascent), font.underline().1),
            };
            (position * scale, thickness * scale)
        }
        None => return path,
    };
    let mut finish = |(placed, width): (Transform, f64)| {
        let corners = Rect::new(0.0, -position - thickness / 2.0, width, thickness).corners();
        for (index, corner) in corners.iter().enumerate() {
            let corner = placed.apply(*corner);
            match index {
                0 => path.move_to(corner),
                _ => path.line_to(corner),
            }
        }
        path.close();
    };
    for glyph in glyphs {
        let span = &gathered.spans[gathered.characters[glyph.first].span];
        let Some(placed) = placed(gathered, span, glyph) else {
            continue;
        };
        if let Some((start, width)) = &mut pending {
            let end = start.apply(Point::new(*width, 0.0));
            let here = placed.apply(Point::default());
            let is_level = placed.b == start.b && placed.a == start.a;
            if is_level && end.minus(here).length() < 1e-6 * (1.0 + here.length()) {
                *width += glyph.advance;
                continue;
            }
            finish((*start, *width));
        }
        pending = Some((placed, glyph.advance));
    }
    if let Some(last) = pending {
        finish(last);
    }
    path
}

/// From a glyph's own place (its origin on the baseline, y down) to user
/// space; `None` when it falls off the path it is on.
fn placed(gathered: &Gathered, span: &Span, glyph: &Glyph) -> Option<Transform> {
    let turned = |transform: Transform| {
        if glyph.rotate == 0.0 {
            transform
        } else {
            transform.then(&Transform::rotate(glyph.rotate))
        }
    };
    let Some(track) = span.path.map(|index| &gathered.tracks[index]) else {
        return Some(turned(Transform::translate(glyph.x, glyph.y - span.shift)));
    };
    // The middle of the glyph sits on the path, upright to it there.
    let middle = track.start + glyph.x + glyph.advance / 2.0;
    let total = track.points.last()?.1;
    if middle < 0.0 || middle > total {
        return None;
    }
    let next = track
        .points
        .partition_point(|(_, along)| *along < middle)
        .clamp(1, track.points.len().checked_sub(1)?);
    let (from, start) = track.points[next - 1];
    let (to, end) = track.points[next];
    let along = if end > start {
        (middle - start) / (end - start)
    } else {
        0.0
    };
    let point = from.lerp(to, along);
    let delta = to.minus(from);
    let angle = delta.y.atan2(delta.x).to_degrees();
    Some(turned(
        Transform::translate(point.x, point.y)
            .then(&Transform::rotate(angle))
            .then(&Transform::translate(
                -glyph.advance / 2.0,
                glyph.y - span.shift,
            )),
    ))
}

/// An outline made heavier by a stroke `width` wide around it.
fn emboldened(path: &Path, width: f64) -> Path {
    let mut heavier = path.clone();
    let style = StrokeStyle {
        width,
        cap: LineCap::Butt,
        join: LineJoin::Miter,
        miter_limit: 4.0,
        dashes: Vec::new(),
        dash_offset: 0.0,
    };
    let area = |points: &[Point]| -> f64 {
        points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(from, to)| from.cross(*to))
            .sum()
    };
    let lines = path.flatten(&Transform::IDENTITY, width / 50.0);
    // Which way round the letter's outsides go: the stroke must wind the
    // same way, or it would cut into them.
    let own: f64 = lines.iter().map(|line| area(&line.points)).sum();
    let polygons = stroke(&lines, &style, width / 50.0);
    let around: f64 = polygons.iter().map(|polygon| area(polygon)).sum();
    for mut polygon in polygons {
        if own * around < 0.0 {
            polygon.reverse();
        }
        let mut points = polygon.into_iter();
        if let Some(first) = points.next() {
            heavier.segments.push(Segment::Move(first));
            heavier.segments.extend(points.map(Segment::Line));
            heavier.segments.push(Segment::Close);
        }
    }
    heavier
}

/// The OpenType tag of the script a character is laid out as.
fn layout_script(char: char) -> [u8; 4] {
    match script(char) {
        "Arabic" => *b"arab",
        "Hebrew" => *b"hebr",
        "Cyrillic" => *b"cyrl",
        "Greek" => *b"grek",
        "Thai" => *b"thai",
        "Devanagari" => *b"dev2",
        "Han" => *b"hani",
        "Kana" => *b"kana",
        "Hangul" => *b"hang",
        _ => *b"latn",
    }
}

/// A mark set on the letter before it.
fn is_mark(char: char) -> bool {
    matches!(u32::from(char),
        0x0300..=0x036F | 0x0591..=0x05BD | 0x05BF..=0x05C7 | 0x064B..=0x065F | 0x0670
        | 0x06D6..=0x06ED | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
        | 0x200C..=0x200D | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F)
}

fn is_right_to_left(char: char) -> bool {
    matches!(u32::from(char),
        0x0590..=0x08FF | 0x200F | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF
        | 0x1E800..=0x1EFFF)
        && !char.is_ascii_digit()
        && !matches!(u32::from(char), 0x0660..=0x0669 | 0x06F0..=0x06F9)
}

/// The bracket that faces the other way, in right-to-left text.
fn mirrored(char: char, style: &Style) -> char {
    if !style.text.right_to_left {
        return char;
    }
    match char {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        other => other,
    }
}

/// How an Arabic letter joins its neighbours: to the one after it, to the
/// one before.
fn joins(char: char) -> (bool, bool) {
    match u32::from(char) {
        // Joined on both sides whatever they are.
        0x0640 | 0x200D => (true, true),
        // Alef, dal, reh, waw and their kin join only the letter before.
        0x0622..=0x0625 | 0x0627 | 0x0629 | 0x062F..=0x0632 | 0x0648 | 0x0671..=0x0673
        | 0x0675..=0x0677 | 0x0688..=0x0699 | 0x06C0 | 0x06C3..=0x06CB | 0x06CD | 0x06CF
        | 0x06D2 | 0x06D3 | 0x06D5 => (false, true),
        0x0620 | 0x0626 | 0x0628 | 0x062A..=0x062E | 0x0633..=0x063F | 0x0641..=0x0647
        | 0x0649..=0x064A | 0x066E..=0x066F | 0x0678..=0x0687 | 0x069A..=0x06BF
        | 0x06C1..=0x06C2 | 0x06CC | 0x06CE | 0x06D0..=0x06D1 | 0x06FA..=0x06FC
        | 0x0750..=0x077F => (true, true),
        _ => (false, false),
    }
}

/// Gives each Arabic letter of a run the form its neighbours ask for.
fn join_arabic(
    face: &mut super::fonts::Face,
    characters: &[Character],
    from: usize,
    shaped: &mut Vec<Shaped>,
    around: &dyn Fn(Option<usize>) -> Option<char>,
) {
    let mut formed = Vec::with_capacity(shaped.len());
    for (index, part) in shaped.iter().enumerate() {
        let at = from + index;
        let (to_next, to_previous) = joins(characters[at].char);
        // Marks lie between letters that still join.
        let neighbour = |step: fn(usize) -> Option<usize>| {
            let mut found = step(at);
            while let Some(char) = around(found) {
                if !is_mark(char) || char == '\u{200d}' {
                    return Some(joins(char));
                }
                found = found.and_then(step);
            }
            None
        };
        let before = neighbour(|at| at.checked_sub(1));
        let after = neighbour(|at| at.checked_add(1));
        let joined_before = to_previous && before.is_some_and(|(to_next, _)| to_next);
        let joined_after = to_next && after.is_some_and(|(_, to_previous)| to_previous);
        let purpose = match (joined_before, joined_after) {
            (true, true) => Purpose::Medial,
            (true, false) => Purpose::Final,
            (false, true) => Purpose::Initial,
            (false, false) => Purpose::Isolated,
        };
        let mut form = vec![*part];
        face.substitute(*b"arab", purpose, &mut form);
        formed.append(&mut form);
    }
    *shaped = formed;
}

/// Puts a line's glyphs from reading order into the order they are seen
/// from left to right: right-to-left runs reversed, the numbers in them
/// not (the Unicode algorithm's outcome for text without embeddings).
fn into_visual_order(glyphs: &mut [Glyph], characters: &[Character], right_to_left: bool) {
    let base = u8::from(right_to_left);
    let is_rtl = |glyph: &Glyph| is_right_to_left(characters[glyph.first].char);
    if !right_to_left && !glyphs.iter().any(is_rtl) {
        return;
    }
    let mut levels: Vec<Option<u8>> = glyphs
        .iter()
        .map(|glyph| {
            let char = characters[glyph.first].char;
            if is_rtl(glyph) {
                Some(1)
            } else if char.is_alphabetic() {
                Some(2 * base)
            } else if char.is_numeric() {
                Some(2)
            } else {
                None
            }
        })
        .collect();
    // A number in left-to-right text is of it, unless Hebrew or Arabic
    // comes before it.
    let mut strong = base;
    for (level, glyph) in levels.iter_mut().zip(glyphs.iter()) {
        match level {
            Some(2) if characters[glyph.first].char.is_numeric() => {
                if strong == 0 {
                    *level = Some(0);
                }
            }
            Some(own) => strong = *own % 2,
            None => {}
        }
    }
    // What is neither takes the side it is between, or the line's.
    let mut resolved = Vec::with_capacity(levels.len());
    for index in 0..levels.len() {
        resolved.push(levels[index].unwrap_or_else(|| {
            let before = levels[..index].iter().rev().find_map(|level| *level);
            let after = levels[index + 1..].iter().find_map(|level| *level);
            let side = |level: Option<u8>| level.map_or(base, |level| u8::from(level > 0));
            if side(before) == 1 && side(after) == 1 {
                1
            } else {
                base
            }
        }));
        // Resolved once, a neutral need not be looked for past again.
        levels[index] = Some(resolved[index]);
    }
    for level in [2u8, 1] {
        let mut from = 0;
        while from < resolved.len() {
            if resolved[from] < level {
                from += 1;
                continue;
            }
            let mut to = from;
            while to < resolved.len() && resolved[to] >= level {
                to += 1;
            }
            glyphs[from..to].reverse();
            resolved[from..to].reverse();
            from = to;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The characters of `text` in the order they are seen.
    fn seen(text: &str, right_to_left: bool) -> String {
        let characters: Vec<Character> = text
            .chars()
            .map(|char| Character {
                char,
                span: 0,
                x: None,
                y: None,
                dx: 0.0,
                dy: 0.0,
                rotate: 0.0,
            })
            .collect();
        let mut glyphs: Vec<Glyph> = (0..characters.len())
            .map(|at| Glyph::missing(at, 0.0))
            .collect();
        into_visual_order(&mut glyphs, &characters, right_to_left);
        glyphs
            .iter()
            .map(|glyph| characters[glyph.first].char)
            .collect()
    }

    #[test]
    fn right_to_left_runs_are_turned_and_numbers_are_not() {
        assert_eq!(seen("abc 12", false), "abc 12");
        assert_eq!(seen("a אבג b", false), "a גבא b");
        assert_eq!(seen("אב 12 ג", false), "ג 12 בא");
        assert_eq!(seen("אב cd", true), "cd בא");
    }

    #[test]
    fn a_heavier_letter_covers_more_whichever_way_it_winds() {
        for reversed in [false, true] {
            let mut corners = Rect::new(0.0, 0.0, 10.0, 10.0).corners().to_vec();
            if reversed {
                corners.reverse();
            }
            let mut path = Path::default();
            path.move_to(corners[0]);
            corners[1..].iter().for_each(|corner| path.line_to(*corner));
            path.close();
            let heavier = emboldened(&path, 2.0);
            let shape = crate::draw::shape::Shape::fill(Rc::new(heavier), Transform::IDENTITY);
            let mut edges = Default::default();
            shape.edges_into(&mut edges);
            let region = crate::draw::raster::Region {
                left: -2,
                top: -2,
                width: 14,
                height: 14,
            };
            let mut coverage = Vec::new();
            crate::draw::raster::Rasterizer::default().fill(
                &edges,
                crate::draw::raster::FillRule::NonZero,
                region,
                &mut coverage,
                &mut Vec::new(),
            );
            let area: f32 = coverage.iter().sum();
            assert!((area - 144.0).abs() < 0.1, "{reversed}: {area}");
        }
    }
}
