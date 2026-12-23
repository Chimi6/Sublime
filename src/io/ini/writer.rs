//! INI from the value hub. The root's plain members come first, then a
//! `[section]` per table. What INI cannot say is reshaped and reported.

use std::fmt::Write;

use crate::io::ini::reader::quoted;
use crate::io::json::from_tree::compact_text;
use crate::value::{ChunkedText, Data, Tree, note_once, push_double_quoted, push_float};

/// Writes the table at `root`; `losses` gets what did not survive.
pub fn write_document(tree: &Tree, root: u32, out: &mut ChunkedText<'_>, losses: &mut Vec<String>) {
    for member in tree.children(root) {
        if !tree.data(member).is_table() {
            write_member(tree, member, out, losses);
        }
    }
    for member in tree.children(root) {
        if tree.data(member).is_table() {
            write_section(tree, member, tree.key(member), out, losses);
        }
    }
}

fn write_section(
    tree: &Tree,
    table: u32,
    name: &str,
    out: &mut ChunkedText<'_>,
    losses: &mut Vec<String>,
) {
    let has_plain = tree.children(table).any(|id| !tree.data(id).is_table());
    let has_tables = tree.children(table).any(|id| tree.data(id).is_table());
    // A table holding only tables needs no header of its own.
    if has_plain || !has_tables {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push('[');
        out.push_str(&header_name(name, losses));
        out.push_str("]\n");
        for member in tree.children(table) {
            if !tree.data(member).is_table() {
                write_member(tree, member, out, losses);
            }
        }
    }
    for member in tree.children(table) {
        if tree.data(member).is_table() {
            note_once(
                losses,
                "nested tables are written as dotted section names, which read back as one name",
            );
            let nested = format!("{name}.{}", tree.key(member));
            write_section(tree, member, &nested, out, losses);
        }
    }
}

/// The name as a header carries it: one line, no outer blanks, and no `]`
/// a reader would close on.
fn header_name(name: &str, losses: &mut Vec<String>) -> String {
    let mut clean: String = name
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    let closes_early = clean.match_indices(']').any(|(at, _)| {
        let after = clean[at + 1..].trim_start();
        after.starts_with([';', '#'])
    });
    if closes_early {
        clean = clean.replace(']', ")");
    }
    let clean = clean.trim();
    if clean != name {
        note_once(losses, "a section name INI cannot hold was changed");
    }
    clean.to_string()
}

fn write_member(tree: &Tree, member: u32, out: &mut ChunkedText<'_>, losses: &mut Vec<String>) {
    let key = tree.key(member);
    if !matches!(tree.data(member), Data::Array(_)) {
        write_line(tree, key, member, out, losses);
        return;
    }
    match tree.child_count(member) {
        0 => note_once(losses, "empty arrays are dropped"),
        1 => note_once(losses, "an array of one item reads back as that item"),
        _ => {}
    }
    for item in tree.children(member) {
        write_line(tree, key, item, out, losses);
    }
}

fn write_line(
    tree: &Tree,
    key: &str,
    node: u32,
    out: &mut ChunkedText<'_>,
    losses: &mut Vec<String>,
) {
    let mut line = String::new();
    push_key(&mut line, key);
    let mut text = String::new();
    let value = match tree.data(node) {
        Data::Null => None,
        Data::Text(span) => Some(tree.str(span)),
        Data::Binary(span) => {
            note_once(losses, "binary data becomes base64 text");
            Some(tree.str(span))
        }
        Data::Bool(flag) => {
            note_once(losses, "booleans become text");
            Some(if flag { "true" } else { "false" })
        }
        Data::Integer(number) => {
            note_once(losses, "numbers become text");
            let _ = write!(text, "{number}");
            Some(text.as_str())
        }
        Data::Float(number) => {
            note_once(losses, "numbers become text");
            if number.is_finite() {
                push_float(&mut text, number);
            } else {
                let _ = write!(text, "{number}");
            }
            Some(text.as_str())
        }
        Data::Number(span) => {
            note_once(losses, "numbers become text");
            Some(tree.str(span))
        }
        Data::Datetime(span) => {
            note_once(losses, "dates and times become text");
            Some(tree.str(span))
        }
        Data::Array(_) | Data::Table(_) => {
            note_once(losses, "arrays and tables inside arrays become JSON text");
            text = compact_text(tree, node);
            Some(text.as_str())
        }
    };
    if let Some(value) = value {
        line.push_str(" =");
        if !value.is_empty() {
            line.push(' ');
        }
        push_value(&mut line, value);
    }
    line.push('\n');
    out.push_str(&line);
}

fn needs_quotes(text: &str) -> bool {
    text.trim() != text || text.chars().any(|c| c.is_control() && c != '\t')
}

fn push_key(line: &mut String, key: &str) {
    let plain = !key.is_empty()
        && !needs_quotes(key)
        && !key.starts_with(['[', ';', '#', '"', '\''])
        && !key.contains(['=', ':']);
    if plain {
        line.push_str(key);
    } else {
        push_double_quoted(line, key);
    }
}

fn push_value(line: &mut String, value: &str) {
    // A value that is itself a whole quoted string would lose its quotes.
    let reads_as_quoted = quoted(value).is_some_and(|(_, after)| {
        let after = after.trim_start();
        after.is_empty() || after.starts_with([';', '#'])
    });
    if !needs_quotes(value) && !reads_as_quoted {
        line.push_str(value);
        return;
    }
    // Only the escapes the reader knows; other controls are written as
    // they are.
    line.push('"');
    for character in value.chars() {
        match character {
            '\\' => line.push_str("\\\\"),
            '"' => line.push_str("\\\""),
            '\n' => line.push_str("\\n"),
            '\r' => line.push_str("\\r"),
            '\t' => line.push_str("\\t"),
            other => line.push(other),
        }
    }
    line.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::ini::parse;
    use crate::io::json;

    fn render(text: &str) -> (String, Vec<String>) {
        let tree = json::parse(text.as_bytes()).unwrap();
        let mut bytes = Vec::new();
        let mut losses = Vec::new();
        let mut out = ChunkedText::new(&mut bytes);
        write_document(&tree, tree.root, &mut out, &mut losses);
        out.finish().unwrap();
        (String::from_utf8(bytes).unwrap(), losses)
    }

    #[test]
    fn strings_nulls_and_repeats_read_back_with_no_loss() {
        let json = r##"{"a":"  padded ","[k":"'x'","k=v":"line\none\\","n":null,"e":"","r":["1","2"],"s]":{"# h":"\"q\" ; c"},"t":{}}"##;
        let (ini, losses) = render(json);
        assert!(losses.is_empty(), "{losses:?}");
        let parsed = parse(&ini).unwrap();
        let tree = json::parse(json.as_bytes()).unwrap();
        assert_eq!(
            compact_text(&parsed.tree, parsed.tree.root),
            compact_text(&tree, tree.root),
            "{ini}"
        );
    }

    #[test]
    fn what_ini_cannot_say_is_reported() {
        let (ini, losses) = render(r#"{"n":1,"one":["x"],"none":[],"s":{"t":{"b":true}}}"#);
        assert_eq!(ini, "n = 1\none = x\n\n[s.t]\nb = true\n");
        assert_eq!(losses.len(), 5, "{losses:?}");
    }
}
