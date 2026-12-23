//! The writer: CRLF lines folded at 75 octets; a 2.1 card's long or
//! non-ASCII values as quoted-printable UTF-8.

use crate::io::contentline::{
    self, Params, param, push_escaped, push_folded, push_params, push_quoted_printable,
};
use crate::io::vcard::{Card, Property, Value, is_base64};
use crate::value::note_once;

/// The version written for a card that names none.
const VERSION: &str = "3.0";

/// Appends the card. `notes` gathers what could not be written as it was.
pub fn write(out: &mut String, card: &Card, notes: &mut Vec<String>) {
    let version = match card.version.as_str() {
        "" => VERSION,
        version => version,
    };
    out.push_str("BEGIN:VCARD\r\nVERSION:");
    out.extend(version.chars().filter(|character| !character.is_control()));
    out.push_str("\r\n");
    for property in &card.properties {
        write_property(out, property, version == "2.1", notes);
    }
    out.push_str("END:VCARD\r\n");
}

fn write_property(out: &mut String, property: &Property, old: bool, notes: &mut Vec<String>) {
    let mut head = String::new();
    if !property.group.is_empty() {
        head.push_str(&property.group);
        head.push('.');
    }
    head.push_str(&property.name);
    if old {
        push_old_params(&mut head, &property.params);
    } else {
        push_params(&mut head, &property.params);
    }
    let value = match &property.value {
        Value::Card(card) => {
            // At most as deep as the reader's limit.
            push_folded(out, &format!("{head}:"));
            write(out, card, notes);
            return;
        }
        Value::Text(text) => match crate::io::vcard::shape(&property.name, &property.params) {
            crate::io::vcard::Shape::Text if !old => escaped(text),
            _ => text.clone(),
        },
        Value::Structured(components) => {
            let components: Vec<String> = components
                .iter()
                .map(|values| {
                    let values: Vec<String> = values.iter().map(|value| one(value, old)).collect();
                    values.join(",")
                })
                .collect();
            components.join(";")
        }
        Value::List(values) => {
            let values: Vec<String> = values.iter().map(|value| one(value, old)).collect();
            values.join(if old { ";" } else { "," })
        }
    };
    let base64 = param(&property.params, "ENCODING").is_some_and(is_base64);
    if old {
        let plain = value.is_ascii()
            && !value.contains(['\n', '\r'])
            && head.len() + value.len() < 75
            && !value.ends_with('=');
        if base64 {
            push_folded(out, &format!("{head}:{}", one_line(&value, notes)));
            out.push_str("\r\n");
        } else if plain {
            push_folded(out, &format!("{head}:{value}"));
        } else {
            head.push_str(";CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:");
            out.push_str(&head);
            push_quoted_printable(out, &value, head.len());
        }
        return;
    }
    push_folded(out, &format!("{head}:{}", one_line(&value, notes)));
}

fn escaped(text: &str) -> String {
    let mut out = String::new();
    push_escaped(&mut out, text);
    out
}

/// One value of a list or component.
fn one(value: &str, old: bool) -> String {
    match old {
        true => value.replace(';', "\\;"),
        false => escaped(value),
    }
}

/// A value kept as written may not break its line.
fn one_line<'a>(value: &'a str, notes: &mut Vec<String>) -> std::borrow::Cow<'a, str> {
    if !value.contains(['\n', '\r']) {
        return value.into();
    }
    note_once(
        notes,
        "line breaks in values that cannot hold them were removed",
    );
    value.replace(['\n', '\r'], "").into()
}

/// 2.1 writes types as bare words and quotes nothing.
fn push_old_params(out: &mut String, params: &Params) {
    for (name, values) in params {
        if name == "TYPE" {
            for value in values {
                out.push(';');
                contentline::push_param_value(out, value);
            }
        } else {
            let single: Params = vec![(name.clone(), values.clone())];
            push_params(out, &single);
        }
    }
}
