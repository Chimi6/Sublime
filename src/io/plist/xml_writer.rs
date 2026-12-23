//! The XML property list from the value hub, laid out as `plutil` and
//! Python's `plistlib` write it: tabs, and `<data>` on lines of its own.

use std::fmt::Write;

use crate::io::digits::Digits;
use crate::io::plist::{UID_KEY, uid};
use crate::value::number::{Tally, is_integer};
use crate::value::{ChunkedText, Data, Tree, note_once, push_float, time};

const HEADER: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n";

/// Writes the value at `node`, which must not be null; `losses` gets what
/// did not survive.
pub fn write_xml(
    tree: &Tree,
    node: u32,
    out: &mut ChunkedText<'_>,
    losses: &mut Vec<String>,
    numbers: &mut Tally,
) {
    out.push_str(HEADER);
    value(tree, node, 0, out, losses, numbers);
    out.push_str("</plist>\n");
}

fn indent(level: usize, out: &mut ChunkedText<'_>) {
    for _ in 0..level {
        out.push('\t');
    }
}

fn element(level: usize, name: &str, content: &str, out: &mut ChunkedText<'_>) {
    indent(level, out);
    let _ = writeln!(out, "<{name}>{content}</{name}>");
}

/// Text escaped for XML; a character XML cannot hold is dropped.
fn escape(text: &str, losses: &mut Vec<String>) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\r' => escaped.push_str("&#13;"),
            '\t' | '\n' => escaped.push(character),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {
                note_once(losses, "characters XML cannot hold are dropped");
            }
            other => escaped.push(other),
        }
    }
    escaped
}

fn value(
    tree: &Tree,
    node: u32,
    level: usize,
    out: &mut ChunkedText<'_>,
    losses: &mut Vec<String>,
    numbers: &mut Tally,
) {
    match tree.data(node) {
        // Containers leave nulls out before they get here.
        Data::Null => {}
        Data::Bool(flag) => {
            indent(level, out);
            out.push_str(if flag { "<true/>\n" } else { "<false/>\n" });
        }
        Data::Integer(number) => element(level, "integer", &number.to_string(), out),
        Data::Float(number) => {
            let mut text = String::new();
            if number.is_nan() {
                text.push_str("nan");
            } else if number.is_infinite() {
                text.push_str(if number > 0.0 { "inf" } else { "-inf" });
            } else {
                push_float(&mut text, number);
            }
            element(level, "real", &text, out);
        }
        Data::Number(span) => number(tree.str(span), level, out, numbers),
        Data::Text(span) => {
            let text = escape(tree.str(span), losses);
            element(level, "string", &text, out);
        }
        Data::Datetime(span) => date(tree.str(span), level, out, losses),
        Data::Binary(span) => data(tree.str(span), level, out),
        Data::Array(_) => {
            indent(level, out);
            if tree
                .children(node)
                .all(|item| tree.data(item) == Data::Null)
            {
                if tree.child_count(node) > 0 {
                    note_once(losses, "nulls have no plist form and are dropped");
                }
                out.push_str("<array/>\n");
                return;
            }
            out.push_str("<array>\n");
            for item in tree.children(node) {
                if tree.data(item) == Data::Null {
                    note_once(losses, "nulls have no plist form and are dropped");
                }
                value(tree, item, level + 1, out, losses, numbers);
            }
            indent(level, out);
            out.push_str("</array>\n");
        }
        Data::Table(_) => dictionary(tree, node, level, out, losses, numbers),
    }
}

/// A number as written. An `<integer>` is 64 bits, signed or unsigned;
/// Apple's reader and `plistlib` refuse a file with a longer one.
fn number(text: &str, level: usize, out: &mut ChunkedText<'_>, numbers: &mut Tally) {
    let name = if !is_integer(text) {
        "real"
    } else if text == "-0" || text.unsigned::<u64>().is_some() {
        "integer"
    } else {
        numbers.as_text.add(text);
        "string"
    };
    element(level, name, text, out);
}

fn dictionary(
    tree: &Tree,
    node: u32,
    level: usize,
    out: &mut ChunkedText<'_>,
    losses: &mut Vec<String>,
    numbers: &mut Tally,
) {
    if let Some(number) = uid(tree, node) {
        // The XML form of a UID is this dictionary.
        indent(level, out);
        out.push_str("<dict>\n");
        element(level + 1, "key", UID_KEY, out);
        element(level + 1, "integer", &number.to_string(), out);
        indent(level, out);
        out.push_str("</dict>\n");
        return;
    }
    let mut members = tree
        .children(node)
        .filter(|member| tree.data(*member) != Data::Null)
        .peekable();
    if members.peek().is_none() {
        if tree.child_count(node) > 0 {
            note_once(losses, "nulls have no plist form and are dropped");
        }
        indent(level, out);
        out.push_str("<dict/>\n");
        return;
    }
    indent(level, out);
    out.push_str("<dict>\n");
    for member in tree.children(node) {
        if tree.data(member) == Data::Null {
            note_once(losses, "nulls have no plist form and are dropped");
            continue;
        }
        let key = escape(tree.key(member), losses);
        element(level + 1, "key", &key, out);
        value(tree, member, level + 1, out, losses, numbers);
    }
    indent(level, out);
    out.push_str("</dict>\n");
}

/// A `<date>` is UTC to the second.
fn date(text: &str, level: usize, out: &mut ChunkedText<'_>, losses: &mut Vec<String>) {
    let moment = time::parse(text).filter(|moment| moment.offset.is_some());
    let formatted = moment.and_then(|moment| {
        if moment.offset != Some(0) {
            note_once(losses, "a plist date is in UTC: the offset is not kept");
        }
        if moment.nanos != 0 {
            note_once(
                losses,
                "a plist date is whole seconds: the fraction is dropped",
            );
        }
        time::format_utc(moment.seconds, 0)
    });
    match formatted {
        Some(formatted) => element(level, "date", &formatted, out),
        None => {
            note_once(losses, "dates and times without an offset become strings");
            let text = escape(text, losses);
            element(level, "string", &text, out);
        }
    }
}

/// `plistlib`'s wrapping: lines of at most 76 columns, a tab counting as
/// eight, and never under 16 characters.
fn data(encoded: &str, level: usize, out: &mut ChunkedText<'_>) {
    let width = 76usize.saturating_sub(level * 8).max(16) / 4 * 4;
    indent(level, out);
    out.push_str("<data>\n");
    let mut rest = encoded;
    while !rest.is_empty() {
        let (line, after) = rest.split_at(width.min(rest.len()));
        indent(level, out);
        out.push_str(line);
        out.push('\n');
        rest = after;
    }
    indent(level, out);
    out.push_str("</data>\n");
}
