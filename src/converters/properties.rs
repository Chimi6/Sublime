//! The JSON a property of a vCard or an iCalendar file is, both ways:
//! `{"group": ..., "name": "TEL", "params": {"TYPE": [...]}, "value": ...}`.

use std::io::{self, Write};

use crate::converter::ConvertError;
use crate::io::contentline::Params;
use crate::io::json::JsonWriter;
use crate::value::{Data, Tree};

pub fn write_params<W: Write>(writer: &mut JsonWriter<W>, params: &Params) -> io::Result<()> {
    if params.is_empty() {
        return Ok(());
    }
    writer.key("params")?;
    writer.begin_object()?;
    for (name, values) in params {
        writer.key(name)?;
        write_one_or_many(writer, values)?;
    }
    writer.end_object()
}

/// One value as a string, any other number of them as an array.
pub fn write_one_or_many<W: Write>(
    writer: &mut JsonWriter<W>,
    values: &[String],
) -> io::Result<()> {
    if let [only] = values {
        return writer.string(only);
    }
    write_strings(writer, values)
}

pub fn write_strings<W: Write>(writer: &mut JsonWriter<W>, values: &[String]) -> io::Result<()> {
    writer.begin_array()?;
    for value in values {
        writer.string(value)?;
    }
    writer.end_array()
}

pub fn unsupported(message: impl Into<String>) -> ConvertError {
    ConvertError::Unsupported(message.into())
}

/// A scalar as the text it stands for.
pub fn text_of(tree: &Tree, node: u32) -> Result<String, ConvertError> {
    match tree.data(node) {
        Data::Text(span) => Ok(tree.str(span).to_string()),
        Data::Integer(number) => Ok(number.to_string()),
        Data::Float(number) => Ok(number.to_string()),
        Data::Bool(flag) => Ok(flag.to_string()),
        Data::Null => Ok(String::new()),
        _ => Err(unsupported("a value that should be text is not")),
    }
}

/// A string, or an array of them.
pub fn strings_of(tree: &Tree, node: u32) -> Result<Vec<String>, ConvertError> {
    match tree.data(node) {
        Data::Array(_) => tree
            .children(node)
            .map(|item| text_of(tree, item))
            .collect(),
        _ => Ok(vec![text_of(tree, node)?]),
    }
}

/// The member `name` of an object that must have it.
pub fn member(tree: &Tree, node: u32, name: &str) -> Result<u32, ConvertError> {
    if !tree.data(node).is_table() {
        return Err(unsupported("expected an object"));
    }
    tree.find_member(node, name)
        .ok_or_else(|| unsupported(format!("an object has no \"{name}\"")))
}

/// The items of the array member `name`, none when it is left out.
pub fn items<'a>(
    tree: &'a Tree,
    node: u32,
    name: &str,
) -> Result<impl Iterator<Item = u32> + 'a, ConvertError> {
    let array = tree.find_member(node, name);
    if array.is_some_and(|array| !matches!(tree.data(array), Data::Array(_))) {
        return Err(unsupported(format!("\"{name}\" is not an array")));
    }
    Ok(array.into_iter().flat_map(|array| tree.children(array)))
}

/// A property's or parameter's name: letters, digits and `-`, which no
/// line can be broken with.
pub fn token(text: &str) -> Result<String, ConvertError> {
    let fine = !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if !fine {
        let shown: String = text.chars().take(40).collect();
        return Err(unsupported(format!("'{shown}' cannot name a property")));
    }
    Ok(text.to_ascii_uppercase())
}

/// The `group`, `name` and `params` of a property object.
pub fn head(tree: &Tree, node: u32) -> Result<(String, String, Params), ConvertError> {
    let name = token(&text_of(tree, member(tree, node, "name")?)?)?;
    if matches!(name.as_str(), "BEGIN" | "END") {
        return Err(unsupported(format!("{name} cannot be a property")));
    }
    let group = match tree.find_member(node, "group") {
        Some(group) => {
            let group = text_of(tree, group)?;
            if !group.is_empty() {
                token(&group)?;
            }
            group
        }
        None => String::new(),
    };
    let mut params = Params::new();
    if let Some(object) = tree.find_member(node, "params") {
        if !tree.data(object).is_table() {
            return Err(unsupported("\"params\" is not an object"));
        }
        for member in tree.children(object) {
            params.push((token(tree.key(member))?, strings_of(tree, member)?));
        }
    }
    Ok((group, name, params))
}
