//! Annotations and form fields, drawn over the page by the appearances
//! the file gives them.

use super::function::numbers;
use super::interpret::{Painter, State};
use crate::draw::geom::{Rect, Transform};
use crate::io::pdf::document::Page;
use crate::io::pdf::object::{Dictionary, Object};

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
            self.unseen(annotation, kind);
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
            inner.blend = crate::draw::blend::Blend::Multiply;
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

    /// An annotation with no appearance: drawn when it is a plain mark,
    /// and named when something would have shown.
    fn unseen(&mut self, annotation: &Dictionary, kind: Option<&[u8]>) {
        let kind = match kind {
            // Links show nothing; notes and files are the viewer's icons.
            None | Some(b"Link" | b"Text" | b"FileAttachment" | b"Sound" | b"Movie") => return,
            Some(b"Widget") => {
                if annotation.get(b"V").is_some() {
                    self.notes
                        .add("a form field without an appearance is not drawn");
                }
                return;
            }
            Some(kind) => String::from_utf8_lossy(kind).into_owned(),
        };
        self.notes.add(&format!(
            "a {kind} annotation without an appearance is not drawn"
        ));
    }
}
