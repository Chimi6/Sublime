//! iCalendar (RFC 5545): components and their properties, text unescaped,
//! everything else (dates, durations, recurrence rules) as written and never
//! expanded.

use std::fmt;

use crate::io::contentline::{self, Lines, Params, param, push_escaped, push_folded, push_params};
use crate::limits::Depth;
use crate::value::note_once;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A text value unescaped; anything else as written.
    Text(String),
    /// `,` text values (`CATEGORIES`, `RESOURCES`).
    List(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    /// In capitals.
    pub name: String,
    pub params: Params,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Component {
    /// `VCALENDAR`, `VEVENT`, `VALARM`.
    pub name: String,
    pub properties: Vec<Property>,
    pub components: Vec<Component>,
}

impl Component {
    /// The first property of that name.
    pub fn property(&self, name: &str) -> Option<&Property> {
        self.properties
            .iter()
            .find(|property| property.name == name)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    List,
    Text,
    /// Kept as written.
    Raw,
}

pub fn shape(name: &str, params: &Params) -> Shape {
    if param(params, "ENCODING").is_some() {
        return Shape::Raw;
    }
    match name {
        "CATEGORIES" | "RESOURCES" => Shape::List,
        "SUMMARY" | "DESCRIPTION" | "LOCATION" | "COMMENT" | "CONTACT" | "UID" | "TZNAME"
        | "TZID" | "PRODID" | "RELATED-TO" => Shape::Text,
        _ => Shape::Raw,
    }
}

/// Why a file is not a calendar, and on which line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IcalError {
    pub line: u64,
    pub message: String,
}

impl fmt::Display for IcalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "line {}: {}", self.line, self.message)
    }
}

pub struct Parsed {
    /// The outermost components, `VCALENDAR` each.
    pub calendars: Vec<Component>,
    /// What was not kept, each said once.
    pub notes: Vec<String>,
}

pub fn parse(bytes: &[u8]) -> Result<Parsed, IcalError> {
    let text = contentline::unicode(bytes);
    let mut lines = Lines::new(&text);
    let mut buffer = Vec::new();
    let mut notes = Vec::new();
    let mut calendars = Vec::new();
    // The components open, outermost first, with the line each began on.
    let mut open: Vec<(Component, u64)> = Vec::new();
    let mut depth = Depth::default();
    while let Some(number) = lines.logical(&mut buffer, false) {
        if buffer.trim_ascii().is_empty() {
            continue;
        }
        let failure = |message: String| IcalError {
            line: number,
            message,
        };
        let Some(line) = contentline::split(&buffer) else {
            note_once(&mut notes, "lines that are not properties were dropped");
            continue;
        };
        let name = String::from_utf8_lossy(line.name).to_ascii_uppercase();
        let mut params = contentline::read_params(&line.params);
        if name == "BEGIN" {
            let kind = String::from_utf8_lossy(line.value)
                .trim()
                .to_ascii_uppercase();
            if open.is_empty() && kind != "VCALENDAR" {
                note_once(
                    &mut notes,
                    "components outside a calendar were kept as they are",
                );
            }
            depth.enter().map_err(|error| failure(error.to_string()))?;
            open.push((
                Component {
                    name: kind,
                    ..Component::default()
                },
                number,
            ));
            continue;
        }
        if name == "END" {
            let kind = String::from_utf8_lossy(line.value)
                .trim()
                .to_ascii_uppercase();
            let Some((component, _)) = open.pop() else {
                return Err(failure(format!("END:{kind} with nothing to end")));
            };
            if component.name != kind {
                return Err(failure(format!(
                    "END:{kind} where {} was to end",
                    component.name
                )));
            }
            depth.leave();
            match open.last_mut() {
                Some((parent, _)) => parent.components.push(component),
                None => calendars.push(component),
            }
            continue;
        }
        let Some((component, _)) = open.last_mut() else {
            note_once(&mut notes, "lines outside any component were dropped");
            continue;
        };
        // vCalendar 1.0 encodes as vCard 2.1 does.
        let quoted_printable = param(&params, "ENCODING")
            .is_some_and(|encoding| encoding.eq_ignore_ascii_case("quoted-printable"));
        let decoded;
        let mut bytes = line.value;
        if quoted_printable {
            decoded = contentline::decode_quoted_printable(line.value);
            bytes = &decoded;
            params.retain(|(name, _)| name != "ENCODING");
        }
        let charset = param(&params, "CHARSET").map(str::to_string);
        params.retain(|(name, _)| name != "CHARSET");
        let mut text = contentline::decode(bytes, charset.as_deref(), &mut notes);
        if quoted_printable {
            text = text.replace("\r\n", "\n");
        }
        let value = match shape(&name, &params) {
            Shape::List => Value::List(
                contentline::split_escaped(&text, ',')
                    .into_iter()
                    .map(contentline::unescape)
                    .collect(),
            ),
            Shape::Text => Value::Text(contentline::unescape(&text)),
            Shape::Raw => Value::Text(text),
        };
        component.properties.push(Property {
            name,
            params,
            value,
        });
    }
    if let Some((component, line)) = open.first() {
        return Err(IcalError {
            line: *line,
            message: format!("the file ends inside {} (no END)", component.name),
        });
    }
    if calendars.is_empty() {
        return Err(IcalError {
            line: 1,
            message: "no BEGIN:VCALENDAR: not an iCalendar file".to_string(),
        });
    }
    Ok(Parsed { calendars, notes })
}

/// Appends the component, CRLF lines folded at 75 octets. `notes` gathers
/// what could not be written as it was. Components nest only as deep as
/// the readers that make them allow.
pub fn write(out: &mut String, component: &Component, notes: &mut Vec<String>) {
    push_folded(out, &format!("BEGIN:{}", component.name));
    for property in &component.properties {
        let mut line = property.name.clone();
        push_params(&mut line, &property.params);
        line.push(':');
        match &property.value {
            Value::Text(text) if shape(&property.name, &property.params) == Shape::Text => {
                push_escaped(&mut line, text);
            }
            Value::Text(text) => {
                if text.contains(['\n', '\r']) {
                    note_once(
                        notes,
                        "line breaks in values that cannot hold them were removed",
                    );
                }
                line.extend(
                    text.chars()
                        .filter(|character| !matches!(character, '\n' | '\r')),
                );
            }
            Value::List(values) => {
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        line.push(',');
                    }
                    push_escaped(&mut line, value);
                }
            }
        }
        push_folded(out, &line);
    }
    for inner in &component.components {
        write(out, inner, notes);
    }
    push_folded(out, &format!("END:{}", component.name));
}
