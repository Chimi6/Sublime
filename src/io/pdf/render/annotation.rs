//! Annotations and form fields, drawn over the page by the appearances
//! the file gives them.

use std::rc::Rc;

use super::function::numbers;
use super::interpret::{Painter, Resources, State, box_path};
use crate::draw::blend::Blend;
use crate::draw::geom::{Rect, Transform};
use crate::draw::raster::FillRule;
use crate::io::pdf::document::Page;
use crate::io::pdf::object::{Dictionary, Object};
use crate::io::pdf::tables;

/// The most annotations a page has.
const MOST: usize = 50_000;

const HIDDEN: i64 = 1 << 1;
const NO_VIEW: i64 = 1 << 5;

impl Painter<'_, '_> {
    pub fn annotations(&mut self, page: &Page, state: &State) {
        let entries = page
            .dictionary
            .get(b"Annots")
            .and_then(|object| self.document.resolve(object).ok());
        let entries = entries.as_ref().and_then(Object::as_array).unwrap_or(&[]);
        for entry in entries.iter().take(MOST) {
            if self.failed.is_some() {
                return;
            }
            let Ok(annotation) = self.document.resolve(entry) else {
                continue;
            };
            if let Some(annotation) = annotation.as_dictionary() {
                self.annotation(annotation, state);
            }
        }
    }

    fn annotation(&mut self, annotation: &Dictionary, state: &State) {
        let flags = annotation
            .get(b"F")
            .and_then(Object::as_integer)
            .unwrap_or(0);
        let kind = annotation.get(b"Subtype").and_then(Object::as_name);
        // A popup is the viewer's own window, not the page's.
        if flags & (HIDDEN | NO_VIEW) != 0 || kind == Some(b"Popup") {
            return;
        }
        if let Some(layer) = annotation.get(b"OC")
            && !self.layers.shows(self.document, layer)
        {
            return;
        }
        let Some(appearance) = self.appearance(annotation) else {
            self.unseen(annotation, kind, state);
            return;
        };
        let Ok(form) = self.document.resolve(&appearance) else {
            return;
        };
        let Some(form) = form.as_dictionary() else {
            return;
        };
        let numbers_of = |object| numbers(self.document, object);
        let [x0, y0, x1, y1] = numbers_of(annotation.get(b"Rect"))[..] else {
            return;
        };
        let rect = Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
        let matrix = match numbers_of(form.get(b"Matrix"))[..] {
            [a, b, c, d, e, f] => Transform::new(a, b, c, d, e, f),
            _ => Transform::IDENTITY,
        };
        let [x0, y0, x1, y1] = numbers_of(form.get(b"BBox"))[..] else {
            return;
        };
        let bounds = Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
        let bounds = bounds.transformed(&matrix);
        if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
            return;
        }
        // The appearance's box, turned as its matrix has it, onto the
        // annotation's rectangle.
        let fitted = Transform::translate(rect.left, rect.top)
            .then(&Transform::scale(
                rect.width() / bounds.width(),
                rect.height() / bounds.height(),
            ))
            .then(&Transform::translate(-bounds.left, -bounds.top));
        let mut inner = state.clone();
        inner.ctm = state.ctm.then(&fitted);
        if kind == Some(b"Highlight") && form.get(b"Group").is_none() {
            // Highlights lie over the text as ink does.
            inner.blend = Blend::Multiply;
        }
        self.form(&appearance, form, &inner, false);
    }

    /// The normal appearance: a form, or the one for the state it is in.
    fn appearance(&self, annotation: &Dictionary) -> Option<Object> {
        let appearances = self.document.resolve(annotation.get(b"AP")?).ok()?;
        let normal = appearances.as_dictionary()?.get(b"N")?.clone();
        match self.document.resolve(&normal).ok()? {
            Object::Stream(..) => Some(normal),
            Object::Dictionary(states) => {
                let state = annotation.get(b"AS").and_then(Object::as_name);
                let state = state.unwrap_or(b"Off");
                states.get(state).cloned().or(Some(Object::Null))
            }
            _ => None,
        }
    }

    /// An annotation with no appearance: a plain mark is drawn as it
    /// describes itself, and what else would have shown is named.
    fn unseen(&mut self, annotation: &Dictionary, kind: Option<&[u8]>, state: &State) {
        let kind = match kind {
            // Links show nothing; notes and files are the viewer's icons.
            None | Some(b"Link" | b"Text" | b"FileAttachment" | b"Sound" | b"Movie") => return,
            Some(b"Widget") => {
                self.field(annotation, state);
                return;
            }
            Some(kind) => kind.to_vec(),
        };
        if let Some(content) = self.mark(annotation, &kind) {
            let mut inner = state.clone();
            let alpha = annotation
                .get(b"CA")
                .and_then(Object::as_number)
                .unwrap_or(1.0);
            inner.fill_alpha = alpha.clamp(0.0, 1.0) as f32;
            inner.stroke_alpha = inner.fill_alpha;
            if kind == b"Highlight" {
                inner.blend = Blend::Multiply;
            }
            self.run_apart(content.as_bytes(), None, inner, false);
            return;
        }
        let kind = String::from_utf8_lossy(&kind).into_owned();
        self.notes.add(&format!(
            "a {kind} annotation without an appearance is not drawn"
        ));
    }

    /// The content that draws a mark from its own entries.
    fn mark(&self, annotation: &Dictionary, kind: &[u8]) -> Option<String> {
        let list = |key: &[u8]| numbers(self.document, annotation.get(key));
        let ink = |parts: &[f64], operators: [&str; 3]| match *parts {
            [gray] => Some(format!("{gray} {}\n", operators[0])),
            [r, g, b] => Some(format!("{r} {g} {b} {}\n", operators[1])),
            [c, m, y, k] => Some(format!("{c} {m} {y} {k} {}\n", operators[2])),
            _ => None,
        };
        let stroke = ink(&list(b"C"), ["G", "RG", "K"]);
        let fill = ink(&list(b"C"), ["g", "rg", "k"]);
        let inside = ink(&list(b"IC"), ["g", "rg", "k"]);
        let style = annotation
            .get(b"BS")
            .and_then(|style| self.document.resolve(style).ok());
        let style = style.as_ref().and_then(Object::as_dictionary);
        let width = style
            .and_then(|style| style.get(b"W"))
            .and_then(Object::as_number)
            .or_else(|| list(b"Border").get(2).copied())
            .unwrap_or(1.0);
        let mut out = format!("{width} w\n");
        if let Some(style) = style
            && style.get(b"S").and_then(Object::as_name) == Some(b"D")
        {
            let dashes = numbers(self.document, style.get(b"D"));
            let dashes = if dashes.is_empty() { vec![3.0] } else { dashes };
            let dashes: Vec<String> = dashes.iter().map(f64::to_string).collect();
            out.push_str(&format!("[{}] 0 d\n", dashes.join(" ")));
        }
        // Stroked, filled, both, or neither.
        let paint = |has_stroke: bool| match (has_stroke && width > 0.0, inside.is_some()) {
            (true, true) => "B\n",
            (true, false) => "S\n",
            (false, true) => "f\n",
            (false, false) => "n\n",
        };
        let path = |points: &[f64]| {
            let mut path = String::new();
            for (index, point) in points.chunks_exact(2).enumerate() {
                let operator = if index == 0 { "m" } else { "l" };
                path.push_str(&format!("{} {} {operator}\n", point[0], point[1]));
            }
            path
        };
        let quads = list(b"QuadPoints");
        let quads = quads.chunks_exact(8);
        match kind {
            b"Highlight" => {
                out.push_str(&fill?);
                for q in quads {
                    out.push_str(&path(&[q[0], q[1], q[2], q[3], q[6], q[7], q[4], q[5]]));
                    out.push_str("f\n");
                }
            }
            b"Underline" | b"StrikeOut" | b"Squiggly" => {
                out.push_str(&stroke?);
                for q in quads {
                    // Along the lower edge, or half way up.
                    let up = if kind == b"StrikeOut" { 0.5 } else { 0.08 };
                    let between = |low: f64, high: f64| low + (high - low) * up;
                    let start = (between(q[4], q[0]), between(q[5], q[1]));
                    let end = (between(q[6], q[2]), between(q[7], q[3]));
                    if kind != b"Squiggly" {
                        out.push_str(&path(&[start.0, start.1, end.0, end.1]));
                        out.push_str("S\n");
                        continue;
                    }
                    let length = (end.0 - start.0).hypot(end.1 - start.1);
                    let steps = (length / 2.0).clamp(1.0, 2000.0) as usize;
                    let mut points = Vec::with_capacity(2 * steps + 2);
                    for step in 0..=steps {
                        let along = step as f64 / steps as f64;
                        points.push(start.0 + (end.0 - start.0) * along);
                        let lift = if step % 2 == 0 { 0.0 } else { 2.0 };
                        points.push(start.1 + (end.1 - start.1) * along + lift);
                    }
                    out.push_str(&path(&points));
                    out.push_str("S\n");
                }
            }
            b"Line" | b"PolyLine" | b"Polygon" => {
                let points = list(if kind == b"Line" { b"L" } else { b"Vertices" });
                out.push_str(&stroke.clone().unwrap_or_default());
                out.push_str(&path(&points));
                if kind == b"Polygon" {
                    out.push_str(inside.as_deref().unwrap_or(""));
                    out.push_str("h\n");
                    out.push_str(paint(stroke.is_some()));
                } else {
                    out.push_str("S\n");
                }
            }
            b"Ink" => {
                out.push_str(&stroke?);
                let lines = self.document.resolve(annotation.get(b"InkList")?).ok()?;
                for line in lines.as_array()? {
                    out.push_str(&path(&numbers(self.document, Some(line))));
                    out.push_str("S\n");
                }
            }
            b"Square" | b"Circle" => {
                let [x0, y0, x1, y1] = list(b"Rect")[..] else {
                    return None;
                };
                let half = width / 2.0;
                let (left, right) = (x0.min(x1) + half, x0.max(x1) - half);
                let (low, high) = (y0.min(y1) + half, y0.max(y1) - half);
                out.push_str(stroke.as_deref().unwrap_or(""));
                out.push_str(inside.as_deref().unwrap_or(""));
                if kind == b"Square" {
                    let sides = (right - left, high - low);
                    out.push_str(&format!("{left} {low} {} {} re\n", sides.0, sides.1));
                } else {
                    let (x, y) = ((left + right) / 2.0, (low + high) / 2.0);
                    // How far a circle's curves reach.
                    let (a, b) = ((right - left) * 0.276_142, (high - low) * 0.276_142);
                    out.push_str(&format!("{right} {y} m\n"));
                    for [p, q, r, s, t, u] in [
                        [right, y + b, x + a, high, x, high],
                        [x - a, high, left, y + b, left, y],
                        [left, y - b, x - a, low, x, low],
                        [x + a, low, right, y - b, right, y],
                    ] {
                        out.push_str(&format!("{p} {q} {r} {s} {t} {u} c\n"));
                    }
                }
                out.push_str(paint(stroke.is_some()));
            }
            _ => return None,
        }
        Some(out)
    }

    /// A form field that has a value and no appearance: a line of text is
    /// set as the field's own settings say.
    fn field(&mut self, annotation: &Dictionary, state: &State) {
        let Some(value) = self.inherited(annotation, b"V") else {
            return;
        };
        if self.line_of_text(annotation, &value, state).is_none() {
            self.notes
                .add("a form field without an appearance is not drawn");
        }
    }

    /// A field's entry, its own or that of a field above it.
    fn inherited(&self, field: &Dictionary, key: &[u8]) -> Option<Object> {
        let mut field = field.clone();
        for _ in 0..16 {
            if let Some(value) = field.get(key) {
                return self.document.resolve(value).ok();
            }
            let above = self.document.resolve(field.get(b"Parent")?).ok()?;
            field = above.as_dictionary()?.clone();
        }
        None
    }

    fn line_of_text(
        &mut self,
        annotation: &Dictionary,
        value: &Object,
        state: &State,
    ) -> Option<()> {
        let Object::String(value) = value else {
            return None;
        };
        let kind = self.inherited(annotation, b"FT")?;
        let flags = self
            .inherited(annotation, b"Ff")
            .and_then(|flags| flags.as_integer());
        // Several lines, a password, or a comb of cells: not one line.
        let is_one_line = flags.unwrap_or(0) & (1 << 12 | 1 << 13 | 1 << 24) == 0;
        if !matches!(kind.as_name(), Some(b"Tx" | b"Ch")) || !is_one_line {
            return None;
        }
        let text = crate::io::pdf::content::text_string(value);
        let mut coded = Vec::with_capacity(text.len());
        for character in text.chars() {
            let place = tables::WIN_ANSI
                .iter()
                .position(|known| u32::from(*known) == character as u32)?;
            coded.push(place as u8);
        }
        let form = self.document.catalog_entry(b"AcroForm")?;
        let form = form.as_dictionary()?;
        let style = match self.inherited(annotation, b"DA") {
            Some(style) => style,
            None => self.document.resolve(form.get(b"DA")?).ok()?,
        };
        let Object::String(style) = style else {
            return None;
        };
        let resources = form
            .get(b"DR")
            .and_then(|resources| self.document.resolve(resources).ok())
            .and_then(|resources| resources.as_dictionary().cloned())
            .map(Resources::new);
        let [x0, y0, x1, y1] = numbers(self.document, annotation.get(b"Rect"))[..] else {
            return None;
        };
        let (left, low, high) = (x0.min(x1), y0.min(y1), y0.max(y1));
        // A size of 0 is one that fits the field.
        let words: Vec<&[u8]> = style
            .split(u8::is_ascii_whitespace)
            .filter(|word| !word.is_empty())
            .collect();
        let at = words.iter().position(|word| *word == b"Tf")?;
        let size: f64 = std::str::from_utf8(words.get(at.checked_sub(1)?)?)
            .ok()?
            .parse()
            .ok()?;
        let fitted = if size > 0.0 {
            size
        } else {
            ((high - low) * 0.7).min(12.0)
        };
        let mut content = b"BT\n".to_vec();
        for (index, word) in words.iter().enumerate() {
            if index + 1 == at {
                content.extend_from_slice(fitted.to_string().as_bytes());
            } else {
                content.extend_from_slice(word);
            }
            content.push(b' ');
        }
        let base = (low + high) / 2.0 - fitted * 0.35;
        content.extend_from_slice(format!("\n{} {base} Td <", left + 2.0).as_bytes());
        for byte in coded {
            content.extend_from_slice(format!("{byte:02X}").as_bytes());
        }
        content.extend_from_slice(b"> Tj ET");
        let mut inner = state.clone();
        let path = Rc::new(box_path(x0, y0, x1, y1));
        self.clip_to(&path, FillRule::NonZero, &mut inner);
        self.run_apart(&content, resources, inner, false);
        Some(())
    }
}
