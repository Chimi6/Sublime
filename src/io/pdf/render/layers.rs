//! Optional content: which layers are on when the document is opened, as
//! its default configuration has it.

use std::collections::HashSet;

use crate::io::pdf::document::Document;
use crate::io::pdf::object::{Dictionary, Object};

/// The layers that are off, by object number.
#[derive(Default)]
pub struct Layers {
    off: HashSet<u32>,
}

impl Layers {
    pub fn read(document: &Document<'_>) -> Layers {
        let mut layers = Layers::default();
        let Some(properties) = document.catalog_entry(b"OCProperties") else {
            return layers;
        };
        let Some(properties) = properties.as_dictionary() else {
            return layers;
        };
        let groups = |dictionary: &Dictionary, key: &[u8]| -> Vec<u32> {
            let list = dictionary
                .get(key)
                .and_then(|object| document.resolve(object).ok());
            let list = list.as_ref().and_then(Object::as_array).unwrap_or(&[]);
            list.iter()
                .filter_map(|item| match item {
                    Object::Reference(number, _) => Some(*number),
                    _ => None,
                })
                .collect()
        };
        let default = properties
            .get(b"D")
            .and_then(|object| document.resolve(object).ok());
        let Some(default) = default.as_ref().and_then(Object::as_dictionary) else {
            return layers;
        };
        if default.get(b"BaseState").and_then(Object::as_name) == Some(b"OFF") {
            layers.off.extend(groups(properties, b"OCGs"));
            for number in groups(default, b"ON") {
                layers.off.remove(&number);
            }
        }
        layers.off.extend(groups(default, b"OFF"));
        layers
    }

    /// Whether content on `entry` (a layer, or a membership of several)
    /// shows.
    pub fn shows(&self, document: &Document<'_>, entry: &Object) -> bool {
        if self.off.is_empty() {
            return true;
        }
        self.is_on(document, entry, 0)
    }

    fn is_on(&self, document: &Document<'_>, entry: &Object, depth: usize) -> bool {
        if let Object::Reference(number, _) = entry
            && self.off.contains(number)
        {
            return false;
        }
        let Ok(resolved) = document.resolve(entry) else {
            return true;
        };
        let Some(dictionary) = resolved.as_dictionary() else {
            return true;
        };
        if dictionary.get(b"Type").and_then(Object::as_name) != Some(b"OCMD") || depth > 8 {
            return true;
        }
        if let Some(Ok(Object::Array(expression))) =
            dictionary.get(b"VE").map(|object| document.resolve(object))
        {
            return self.expression(document, &expression, depth + 1);
        }
        let members = match dictionary.get(b"OCGs") {
            Some(Object::Array(items)) => items.clone(),
            Some(one @ Object::Reference(..)) => match document.resolve(one) {
                Ok(Object::Array(items)) => items,
                _ => vec![one.clone()],
            },
            _ => return true,
        };
        let mut states = members
            .iter()
            .filter(|member| !matches!(member, Object::Null))
            .map(|member| self.is_on(document, member, depth + 1));
        if members.is_empty() {
            return true;
        }
        match dictionary.get(b"P").and_then(Object::as_name) {
            Some(b"AllOn") => states.all(|is_on| is_on),
            Some(b"AnyOff") => states.any(|is_on| !is_on),
            Some(b"AllOff") => states.all(|is_on| !is_on),
            _ => states.any(|is_on| is_on),
        }
    }

    /// `[/And a b]`, `[/Or a b]`, `[/Not a]`, nested.
    fn expression(&self, document: &Document<'_>, items: &[Object], depth: usize) -> bool {
        let Some((operator, rest)) = items.split_first() else {
            return true;
        };
        if depth > 32 {
            return true;
        }
        let mut states = rest.iter().map(|item| match document.resolve(item) {
            Ok(Object::Array(inner)) => self.expression(document, &inner, depth + 1),
            _ => self.is_on(document, item, 9),
        });
        match operator.as_name() {
            Some(b"Not") => !states.next().unwrap_or(false),
            Some(b"Or") => states.any(|is_on| is_on),
            _ => states.all(|is_on| is_on),
        }
    }
}
