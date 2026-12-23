//! The reader.

use std::fmt;

use crate::io::contentline::{self, Line, Lines};
use crate::io::vcard::{Card, Property, Shape, Value, is_base64, shape};
use crate::limits::Depth;
use crate::value::note_once;

/// Why a file is not contacts, and on which line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcardError {
    pub line: u64,
    pub message: String,
}

impl fmt::Display for VcardError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "line {}: {}", self.line, self.message)
    }
}

pub struct Parsed {
    pub cards: Vec<Card>,
    /// What was not kept, each said once.
    pub notes: Vec<String>,
}

/// Reads every card of a file.
pub fn parse(bytes: &[u8]) -> Result<Parsed, VcardError> {
    let text = contentline::unicode(bytes);
    let mut reader = Reader {
        lines: Lines::new(&text),
        buffer: Vec::new(),
        notes: Vec::new(),
        depth: Depth::default(),
    };
    let mut cards = Vec::new();
    while let Some(number) = reader.lines.logical(&mut reader.buffer, false) {
        if reader.buffer.trim_ascii().is_empty() {
            continue;
        }
        if is(&reader.buffer, b"BEGIN:VCARD") {
            cards.push(reader.card(number)?);
        } else {
            note_once(&mut reader.notes, "lines outside any card were dropped");
        }
    }
    if cards.is_empty() {
        return Err(VcardError {
            line: 1,
            message: "no BEGIN:VCARD: not a vCard file".to_string(),
        });
    }
    Ok(Parsed {
        cards,
        notes: reader.notes,
    })
}

fn is(line: &[u8], marker: &[u8]) -> bool {
    line.trim_ascii().eq_ignore_ascii_case(marker)
}

struct Reader<'a> {
    lines: Lines<'a>,
    buffer: Vec<u8>,
    notes: Vec<String>,
    depth: Depth,
}

impl Reader<'_> {
    /// The card whose `BEGIN` line was just read.
    fn card(&mut self, begun: u64) -> Result<Card, VcardError> {
        self.depth.enter().map_err(|error| VcardError {
            line: begun,
            message: error.to_string(),
        })?;
        let mut card = Card::default();
        // Whether unindented base64 may still follow (2.1 writers).
        let mut open_base64 = false;
        loop {
            let keep_space = card.version == "2.1" && !open_base64;
            let Some(number) = self.lines.logical(&mut self.buffer, keep_space) else {
                return Err(VcardError {
                    line: begun,
                    message: "the file ends inside this card (no END:VCARD)".to_string(),
                });
            };
            if self.buffer.trim_ascii().is_empty() {
                open_base64 = false;
                continue;
            }
            if is(&self.buffer, b"END:VCARD") {
                break;
            }
            if is(&self.buffer, b"BEGIN:VCARD") {
                let inner = self.card(number)?;
                match card.properties.last_mut() {
                    Some(property)
                        if property.name == "AGENT"
                            && property.value == Value::Text(String::new()) =>
                    {
                        property.value = Value::Card(Box::new(inner));
                    }
                    _ => note_once(&mut self.notes, "a card inside a card was dropped"),
                }
                continue;
            }
            let Some(line) = contentline::split(&self.buffer) else {
                match card.properties.last_mut() {
                    Some(Property {
                        value: Value::Text(data),
                        ..
                    }) if open_base64 && contentline::colon(&self.buffer).is_none() => {
                        data.extend(
                            self.buffer
                                .iter()
                                .filter(|byte| !byte.is_ascii_whitespace())
                                .map(|byte| char::from(*byte)),
                        );
                    }
                    _ => note_once(
                        &mut self.notes,
                        "lines that are not properties were dropped",
                    ),
                }
                continue;
            };
            if line.name.eq_ignore_ascii_case(b"VERSION") {
                card.version = String::from_utf8_lossy(line.value).trim().to_string();
                continue;
            }
            let (property, base64) = property(&line, &card.version, &mut self.notes);
            open_base64 = base64;
            card.properties.push(property);
        }
        self.depth.leave();
        Ok(card)
    }
}

/// The line as a property, and whether its value is base64.
fn property(line: &Line<'_>, version: &str, notes: &mut Vec<String>) -> (Property, bool) {
    let old = version == "2.1";
    let name = String::from_utf8_lossy(line.name).to_ascii_uppercase();
    let mut params = contentline::read_params(&line.params);
    let quoted_printable = contentline::param(&params, "ENCODING")
        .is_some_and(|encoding| encoding.eq_ignore_ascii_case("quoted-printable"));
    let decoded;
    let mut bytes = line.value;
    if quoted_printable {
        decoded = contentline::decode_quoted_printable(line.value);
        bytes = &decoded;
        params.retain(|(name, _)| name != "ENCODING");
    }
    let charset = contentline::param(&params, "CHARSET").map(str::to_string);
    params.retain(|(name, _)| name != "CHARSET");
    let mut text = contentline::decode(bytes, charset.as_deref(), notes);
    if quoted_printable {
        text = text.replace("\r\n", "\n");
    }
    let base64 = contentline::param(&params, "ENCODING").is_some_and(is_base64);
    if base64 {
        text.retain(|character| !character.is_ascii_whitespace());
    }
    let commas = matches!(name.as_str(), "N" | "ADR");
    let value = read_value(&text, shape(&name, &params), old, commas);
    let property = Property {
        group: String::from_utf8_lossy(line.group).into_owned(),
        name,
        params,
        value,
    };
    (property, base64)
}

/// `commas`: whether a component is itself a list (`N`, `ADR`).
fn read_value(text: &str, shape: Shape, old: bool, commas: bool) -> Value {
    // 2.1 escapes only the semicolon, and has no comma lists.
    let unescape = |piece: &str| match old {
        true => piece.replace("\\;", ";"),
        false => contentline::unescape(piece),
    };
    match shape {
        Shape::Structured => Value::Structured(
            contentline::split_escaped(text, ';')
                .into_iter()
                .map(|component| match old || !commas {
                    true => vec![unescape(component)],
                    false => contentline::split_escaped(component, ',')
                        .into_iter()
                        .map(unescape)
                        .collect(),
                })
                .collect(),
        ),
        Shape::List if !old => Value::List(
            contentline::split_escaped(text, ',')
                .into_iter()
                .map(unescape)
                .collect(),
        ),
        Shape::List => Value::List(
            contentline::split_escaped(text, ';')
                .into_iter()
                .map(unescape)
                .collect(),
        ),
        Shape::Text if !old => Value::Text(contentline::unescape(text)),
        Shape::Text | Shape::Raw => Value::Text(text.to_string()),
    }
}
