//! The writer: a version 1 header (3 when a name is not ASCII), padded so
//! the data starts on a multiple of 64 bytes, as NumPy writes it.

use std::io::{self, Write};

use crate::io::npy::MAGIC;
use crate::io::words::{add, put};

/// `'<f8'`, or a record's `[('name', '<f8'), ...]`.
pub fn descr_of(columns: &[(String, &str)]) -> String {
    let mut descr = "[".to_string();
    for (index, (name, code)) in columns.iter().enumerate() {
        if index > 0 {
            add(&mut descr, ", ");
        }
        put(&mut descr, '(');
        push_quoted(&mut descr, name);
        add(&mut descr, ", ");
        push_quoted(&mut descr, code);
        put(&mut descr, ')');
    }
    put(&mut descr, ']');
    descr
}

pub fn push_quoted(out: &mut String, text: &str) {
    put(out, '\'');
    for character in text.chars() {
        match character {
            '\'' | '\\' => {
                put(out, '\\');
                put(out, character);
            }
            '\n' => add(out, "\\n"),
            '\r' => add(out, "\\r"),
            '\t' => add(out, "\\t"),
            control if control.is_control() => {
                add(out, &format!("\\x{:02x}", u32::from(control)));
            }
            other => put(out, other),
        }
    }
    put(out, '\'');
}

/// Writes the signature and header of an array of `shape` in C order.
/// `descr` is the header's value as written (a quoted code, or a record's
/// list).
pub fn write_header(output: &mut dyn Write, descr: &str, shape: &[usize]) -> io::Result<()> {
    let mut sizes: Vec<String> = shape.iter().map(usize::to_string).collect();
    if sizes.len() == 1 {
        sizes.push(String::new());
    }
    let shape = sizes.join(", ");
    let mut header = format!(
        "{{'descr': {descr}, 'fortran_order': False, 'shape': ({}), }}",
        shape.trim_end()
    );
    let version: u8 = match (header.is_ascii(), header.len() < 65000) {
        (true, true) => 1,
        (true, false) => 2,
        (false, _) => 3,
    };
    let fixed = MAGIC.len() + 2 + if version == 1 { 2 } else { 4 };
    let length = (fixed + header.len() + 1).next_multiple_of(64) - fixed;
    while header.len() + 1 < length {
        put(&mut header, ' ');
    }
    put(&mut header, '\n');
    output.write_all(MAGIC)?;
    output.write_all(&[version, 0])?;
    match version {
        1 => output.write_all(&(header.len() as u16).to_le_bytes())?,
        _ => output.write_all(&(header.len() as u32).to_le_bytes())?,
    }
    output.write_all(header.as_bytes())
}
