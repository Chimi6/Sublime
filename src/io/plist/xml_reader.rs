//! The XML property list: a `<plist>` holding one value.

use crate::converter::Location;
use crate::io::digits::Digits;
use crate::io::plist::Parsed;
use crate::io::xml::XmlError;
use crate::io::xml::reader::{XmlEvent, XmlReader};
use crate::limits::Depth;
use crate::value::{Data, Span, Tree, note_once, time};

struct Reader<'a> {
    events: XmlReader<'a>,
    tree: Tree,
    notes: Vec<String>,
    depth: Depth,
}

/// An element as it opens: its name, and whether it closed itself.
type Opening<'a> = (&'a str, bool);

pub fn parse(text: &str) -> Result<Parsed, XmlError> {
    let mut reader = Reader {
        events: XmlReader::new(text.strip_prefix('\u{feff}').unwrap_or(text)),
        tree: Tree::with_capacity(text.len()),
        notes: Vec::new(),
        depth: Depth::default(),
    };
    let Some(("plist", false)) = reader.open("plist")? else {
        return reader.error("expected a <plist> element");
    };
    let Some(opening) = reader.open("plist")? else {
        return reader.error("an empty <plist>");
    };
    let root = reader.value(opening)?;
    if reader.open("plist")?.is_some() {
        return reader.error("a <plist> holds one value");
    }
    for event in reader.events.by_ref() {
        match event {
            XmlEvent::Text(text) if text.trim().is_empty() => {}
            _ => return reader.error("content after </plist>"),
        }
    }
    reader.tree.root = root;
    Ok(Parsed {
        tree: reader.tree,
        root,
        notes: reader.notes,
    })
}

impl<'a> Reader<'a> {
    fn error<T>(&self, message: impl Into<String>) -> Result<T, XmlError> {
        let read = &self.events.text()[..self.events.position()];
        let line = read.bytes().filter(|byte| *byte == b'\n').count() + 1;
        Err(XmlError {
            location: Location {
                line: line as u64,
                column: 0,
            },
            message: message.into(),
        })
    }

    /// The next element inside `parent`, or `None` at `parent`'s end.
    fn open(&mut self, parent: &str) -> Result<Option<Opening<'a>>, XmlError> {
        loop {
            match self.events.next() {
                Some(XmlEvent::Start {
                    name, self_closing, ..
                }) => return Ok(Some((name, self_closing))),
                Some(XmlEvent::End { name }) if name == parent => return Ok(None),
                Some(XmlEvent::Text(text)) if text.trim().is_empty() => {}
                Some(_) => return self.error(format!("unexpected content in <{parent}>")),
                None => return self.error("the file ends inside an element"),
            }
        }
    }

    /// The text of the element just opened, through its end tag.
    fn content(&mut self, opening: Opening<'a>) -> Result<String, XmlError> {
        let (element, self_closing) = opening;
        let mut content = String::new();
        if self_closing {
            return Ok(content);
        }
        loop {
            match self.events.next() {
                Some(XmlEvent::Text(text)) => content.push_str(&text),
                Some(XmlEvent::End { name }) if name == element => return Ok(content),
                Some(_) => return self.error(format!("unexpected element in <{element}>")),
                None => return self.error("the file ends inside an element"),
            }
        }
    }

    fn leaf(&mut self, data: Data) -> u32 {
        self.tree.push(Span::default(), data)
    }

    fn value(&mut self, opening: Opening<'a>) -> Result<u32, XmlError> {
        let data = match opening.0 {
            "dict" => return self.dictionary(opening.1),
            "array" => return self.array(opening.1),
            "string" => {
                let text = self.content(opening)?;
                Data::Text(self.tree.intern(&text))
            }
            "integer" => {
                let text = self.content(opening)?;
                self.integer(text.trim())?
            }
            "real" => match self.content(opening)?.trim().parse::<f64>() {
                Ok(number) => Data::Float(number),
                Err(_) => return self.error("a <real> that is not a number"),
            },
            "true" | "false" => {
                let flag = opening.0 == "true";
                if !self.content(opening)?.trim().is_empty() {
                    return self.error("a boolean with content");
                }
                Data::Bool(flag)
            }
            "date" => {
                let text = self.content(opening)?;
                let text = text.trim();
                if time::parse(text).is_none_or(|moment| moment.offset.is_none()) {
                    return self.error("a <date> that is not one");
                }
                Data::Datetime(self.tree.intern(text))
            }
            "data" => {
                let mut text = self.content(opening)?;
                text.retain(|character| !character.is_ascii_whitespace());
                let mut bytes = Vec::new();
                if crate::io::base64::decode(&text, &mut bytes).is_none() {
                    return self.error("<data> that is not base64");
                }
                Data::Binary(self.tree.intern_base64(&bytes))
            }
            other => return self.error(format!("<{other}> is not a property list element")),
        };
        Ok(self.leaf(data))
    }

    fn integer(&mut self, text: &str) -> Result<Data, XmlError> {
        let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
        let number = match hex {
            Some(hex) => u64::from_str_radix(hex, 16).ok().map(i128::from),
            None => text
                .signed::<i64>()
                .map(i128::from)
                .or_else(|| text.unsigned::<u64>().map(i128::from)),
        };
        let Some(number) = number else {
            return self.error("an <integer> that is not a 64-bit number");
        };
        Ok(match i64::try_from(number) {
            Ok(number) => Data::Integer(number),
            Err(_) => {
                note_once(
                    &mut self.notes,
                    "an integer beyond 64-bit signed became a float",
                );
                Data::Float(number as f64)
            }
        })
    }

    fn enter(&mut self) -> Result<(), XmlError> {
        match self.depth.enter() {
            Ok(()) => Ok(()),
            Err(error) => self.error(error.message()),
        }
    }

    fn array(&mut self, self_closing: bool) -> Result<u32, XmlError> {
        self.enter()?;
        let array = self.tree.push_array(Span::default());
        if !self_closing {
            while let Some(opening) = self.open("array")? {
                let item = self.value(opening)?;
                self.tree.append(array, item);
            }
        }
        self.depth.leave();
        Ok(array)
    }

    fn dictionary(&mut self, self_closing: bool) -> Result<u32, XmlError> {
        self.enter()?;
        let table = self.tree.push_table(Span::default());
        if !self_closing {
            while let Some(opening) = self.open("dict")? {
                if opening.0 != "key" {
                    return self.error("a <dict> entry starts with <key>");
                }
                let key = self.content(opening)?;
                let Some(opening) = self.open("dict")? else {
                    return self.error("a <key> with no value");
                };
                let value = self.value(opening)?;
                self.tree.nodes[value as usize].key = self.tree.intern(&key);
                self.tree.append(table, value);
            }
        }
        self.depth.leave();
        self.tree.close_table(table);
        Ok(table)
    }
}
