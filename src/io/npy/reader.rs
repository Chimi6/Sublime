//! The reader: the header's dtype and shape checked against the bytes that
//! are there, then elements decoded on demand.

use std::fmt;

use crate::io::npy::MAGIC;
use crate::io::npy::literal::{self, Literal};
use crate::limits::Depth;
use crate::value::push_float;

/// The most dimensions an array may have (NumPy's own limit).
const DIMENSIONS: usize = 64;
/// The longest header read; NumPy refuses one past 10,000 bytes unless told
/// otherwise.
const HEADER_BYTES: usize = 1 << 20;
/// The longest field name kept: a name is repeated on every row written.
const NAME_BYTES: usize = 256;
/// The most values one record may spread into (a spreadsheet's columns).
pub const COLUMNS: u64 = 16384;
/// The most elements (or empty rows) an array of empty elements may claim,
/// since no bytes hold it to them.
const EMPTY_ELEMENTS: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NpyError {
    Malformed(String),
    Unsupported(String),
}

impl fmt::Display for NpyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NpyError::Malformed(message) | NpyError::Unsupported(message) => {
                formatter.write_str(message)
            }
        }
    }
}

fn malformed(message: impl Into<String>) -> NpyError {
    NpyError::Malformed(message.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Uint,
    Float,
    Complex,
    /// `S`: bytes, trailing NULs not part of the string.
    Bytes,
    /// `U`: UCS-4, trailing NULs not part of the string.
    Unicode,
    /// `V`: bytes of no type.
    Void,
}

/// One scalar type: what it is, its bytes, and their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scalar {
    pub kind: Kind,
    pub size: usize,
    pub big: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Dtype {
    Scalar(Scalar),
    Record(Vec<Field>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    /// Bytes from the start of the record.
    pub offset: usize,
    /// The field's own shape; empty for a single value.
    pub shape: Vec<usize>,
    /// The bytes of one element of it.
    pub item: usize,
    pub dtype: Dtype,
}

/// One flattened column of a record: `position.x`, `weights[1]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub offset: usize,
    pub scalar: Scalar,
}

/// A decoded element, its text in the caller's buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    /// An integer or finite float, written as it is read.
    Number,
    /// `nan`, `inf`, `-inf`.
    NonFinite,
    Complex,
    Text,
    /// Text decoded from bytes that were not UTF-8, or from code points
    /// that are none.
    DamagedText,
    /// Untyped bytes, as base64.
    Binary,
    /// An extended float, rounded to 64 bits.
    Rounded,
}

#[derive(Debug)]
pub struct Array<'a> {
    pub shape: Vec<usize>,
    pub dtype: Dtype,
    fortran: bool,
    /// The bytes of one element.
    pub item: usize,
    /// The elements there are.
    pub count: usize,
    data: &'a [u8],
    /// Bytes past the array's end.
    pub trailing: usize,
}

impl<'a> Array<'a> {
    /// The bytes of element `index`, counted in C order whatever the
    /// file's order.
    pub fn element(&self, index: usize) -> &'a [u8] {
        let mut place = index;
        if self.fortran && self.shape.len() > 1 {
            // The last index moves fastest in C order, the first in Fortran.
            let mut rest = index;
            let mut stride = self.count;
            place = 0;
            for length in self.shape.iter().rev() {
                stride /= (*length).max(1);
                place += rest % (*length).max(1) * stride;
                rest /= (*length).max(1);
            }
        }
        let start = place * self.item;
        self.data.get(start..start + self.item).unwrap_or_default()
    }

    /// The columns a table of this dtype has: none for a plain one.
    pub fn columns(&self) -> Vec<Column> {
        let mut columns = Vec::new();
        if let Dtype::Record(fields) = &self.dtype {
            flatten(fields, "", 0, &mut columns);
        }
        columns
    }
}

fn flatten(fields: &[Field], prefix: &str, base: usize, columns: &mut Vec<Column>) {
    for field in fields {
        let name = match prefix.is_empty() {
            true => field.name.clone(),
            false => format!("{prefix}.{}", field.name),
        };
        let elements: usize = field.shape.iter().product();
        for element in 0..elements {
            let mut label = name.clone();
            let mut stride = elements;
            let mut rest = element;
            for length in &field.shape {
                stride /= (*length).max(1);
                label.push_str(&format!("[{}]", rest / stride.max(1)));
                rest %= stride.max(1);
            }
            let offset = base + field.offset + element * field.item;
            match &field.dtype {
                Dtype::Scalar(scalar) => columns.push(Column {
                    name: label,
                    offset,
                    scalar: *scalar,
                }),
                Dtype::Record(inner) => flatten(inner, &label, offset, columns),
            }
        }
    }
}

/// Reads one `.npy` file.
pub fn parse(bytes: &[u8]) -> Result<Array<'_>, NpyError> {
    let Some(rest) = bytes.strip_prefix(MAGIC) else {
        return Err(malformed("not a NumPy array (no \\x93NUMPY signature)"));
    };
    let cut = || malformed("the file ends inside its header");
    let [major, _minor, rest @ ..] = rest else {
        return Err(cut());
    };
    let (length, rest) = match major {
        1 => {
            let [low, high, rest @ ..] = rest else {
                return Err(cut());
            };
            (usize::from(u16::from_le_bytes([*low, *high])), rest)
        }
        2 | 3 => {
            let [a, b, c, d, rest @ ..] = rest else {
                return Err(cut());
            };
            let length = u32::from_le_bytes([*a, *b, *c, *d]);
            (usize::try_from(length).unwrap_or(usize::MAX), rest)
        }
        other => {
            return Err(NpyError::Unsupported(format!(
                "NumPy format version {other} is not one this reads (1 to 3)"
            )));
        }
    };
    if length > rest.len() {
        return Err(malformed("the header's length is past the end of the file"));
    }
    if length > HEADER_BYTES {
        return Err(malformed("the header is longer than 1 MiB"));
    }
    let (header, data) = rest.split_at(length);
    // Version 3 is UTF-8; 1 and 2 are Latin-1.
    let header: String = match major {
        3 => std::str::from_utf8(header)
            .map_err(|_| malformed("the header is not UTF-8"))?
            .to_string(),
        _ => header.iter().map(|byte| char::from(*byte)).collect(),
    };
    let Literal::Dict(members) = literal::parse(&header).map_err(NpyError::Malformed)? else {
        return Err(malformed("the header is not a dictionary"));
    };
    let member = |name: &str| {
        members
            .iter()
            .find(|(key, _)| matches!(key, Literal::Text(text) if text == name))
            .map(|(_, value)| value)
            .ok_or_else(|| malformed(format!("the header has no '{name}'")))
    };
    let Literal::Bool(fortran) = member("fortran_order")? else {
        return Err(malformed("'fortran_order' is not True or False"));
    };
    let shape = shape_of(member("shape")?)?;
    let mut depth = Depth::default();
    let (dtype, item) = dtype_of(member("descr")?, &mut depth)?;
    if let Dtype::Record(fields) = &dtype {
        if leaves(fields) > COLUMNS {
            return Err(malformed("a record spreads into more than 16384 values"));
        }
    }
    let (count, extent) = extent_of(&shape)?;
    if (count == 0 || item == 0) && extent > EMPTY_ELEMENTS {
        return Err(malformed(
            "the shape claims more empty rows or elements than are read (1048576)",
        ));
    }
    let needed = count
        .checked_mul(item)
        .ok_or_else(|| malformed("the shape and type multiply past any file"))?;
    if needed > data.len() {
        return Err(malformed(format!(
            "the array needs {needed} bytes and the file has {}",
            data.len()
        )));
    }
    Ok(Array {
        shape,
        dtype,
        fortran: *fortran,
        item,
        count,
        data: &data[..needed],
        trailing: data.len() - needed,
    })
}

/// The elements of `shape`, and the same with each empty dimension counted
/// as one (what walking it costs).
fn extent_of(shape: &[usize]) -> Result<(usize, u64), NpyError> {
    let mut count = 1usize;
    let mut extent = 1usize;
    for length in shape {
        extent = extent
            .checked_mul((*length).max(1))
            .ok_or_else(|| malformed("the shape multiplies past any file"))?;
        count = match *length {
            0 => 0,
            length => count.saturating_mul(length),
        };
    }
    Ok((count, extent as u64))
}

fn shape_of(value: &Literal) -> Result<Vec<usize>, NpyError> {
    let bad = || malformed("a shape is not a tuple of sizes");
    let items = match value {
        Literal::Sequence(items) => items.as_slice(),
        single @ Literal::Integer(_) => std::slice::from_ref(single),
        _ => return Err(bad()),
    };
    if items.len() > DIMENSIONS {
        return Err(malformed("more than 64 dimensions"));
    }
    items
        .iter()
        .map(|item| match item {
            Literal::Integer(length) => usize::try_from(*length).map_err(|_| bad()),
            _ => Err(bad()),
        })
        .collect()
}

/// The values one record spreads into.
fn leaves(fields: &[Field]) -> u64 {
    let mut total = 0u64;
    for field in fields {
        let elements = field
            .shape
            .iter()
            .fold(1u64, |total, length| total.saturating_mul(*length as u64));
        let each = match &field.dtype {
            Dtype::Scalar(_) => 1,
            Dtype::Record(inner) => leaves(inner),
        };
        total = total.saturating_add(elements.saturating_mul(each));
    }
    total
}

fn objects() -> NpyError {
    NpyError::Unsupported(
        "object arrays (dtype 'O') hold Python pickles, which are never loaded".to_string(),
    )
}

/// A dtype and its bytes, from the header's `descr`.
fn dtype_of(value: &Literal, depth: &mut Depth) -> Result<(Dtype, usize), NpyError> {
    match value {
        Literal::Text(text) => {
            let scalar = scalar_of(text)?;
            Ok((Dtype::Scalar(scalar), scalar.size))
        }
        Literal::Sequence(entries) => {
            depth
                .enter()
                .map_err(|error| malformed(error.to_string()))?;
            let record = record_of(entries, depth)?;
            depth.leave();
            Ok(record)
        }
        _ => Err(malformed("'descr' is not a type")),
    }
}

fn record_of(entries: &[Literal], depth: &mut Depth) -> Result<(Dtype, usize), NpyError> {
    let bad = || malformed("a field of the record type is not (name, type) or (name, type, shape)");
    let mut fields = Vec::new();
    let mut offset = 0usize;
    for entry in entries {
        let Literal::Sequence(parts) = entry else {
            return Err(bad());
        };
        let (name, descr, shape) = match parts.as_slice() {
            [name, descr] => (name, descr, None),
            [name, descr, shape] => (name, descr, Some(shape)),
            _ => return Err(bad()),
        };
        // `(title, name)` names a field twice.
        let name = match name {
            Literal::Text(name) => name,
            Literal::Sequence(pair) => match pair.as_slice() {
                [_, Literal::Text(name)] => name,
                _ => return Err(bad()),
            },
            _ => return Err(bad()),
        };
        if name.len() > NAME_BYTES {
            return Err(malformed("a field name is longer than 256 bytes"));
        }
        let shape = match shape {
            Some(shape) => shape_of(shape)?,
            None => Vec::new(),
        };
        let (dtype, item) = dtype_of(descr, depth)?;
        let total = shape
            .iter()
            .try_fold(item, |total, length| total.checked_mul(*length))
            .ok_or_else(|| malformed("a field's size multiplies past any file"))?;
        // An unnamed void field is padding between the others.
        let padding = name.is_empty()
            && matches!(
                dtype,
                Dtype::Scalar(Scalar {
                    kind: Kind::Void,
                    ..
                })
            );
        if !padding {
            if item == 0 || shape.contains(&0) {
                return Err(NpyError::Unsupported(format!(
                    "the record's field '{name}' is empty"
                )));
            }
            fields.push(Field {
                name: name.clone(),
                offset,
                shape,
                item,
                dtype,
            });
        }
        offset = offset
            .checked_add(total)
            .ok_or_else(|| malformed("the record's size adds past any file"))?;
    }
    Ok((Dtype::Record(fields), offset))
}

fn scalar_of(text: &str) -> Result<Scalar, NpyError> {
    let unsupported = || {
        NpyError::Unsupported(format!(
            "the dtype '{text}' is not one this reads (numbers, booleans, strings, records)"
        ))
    };
    let (order, rest) = match text.as_bytes().first() {
        Some(b'<' | b'>' | b'=' | b'|') => (text.as_bytes()[0], &text[1..]),
        _ => (b'=', text),
    };
    let mut characters = rest.chars();
    let letter = characters.next().ok_or_else(unsupported)?;
    let digits = characters.as_str();
    if letter == 'O' {
        return Err(objects());
    }
    let count: usize = match digits {
        "" if letter == '?' => 1,
        "" => return Err(unsupported()),
        digits => digits.parse().map_err(|_| unsupported())?,
    };
    let (kind, size, allowed): (Kind, Option<usize>, &[usize]) = match letter {
        '?' => (Kind::Bool, Some(count), &[1]),
        'b' if count == 1 => (Kind::Bool, Some(1), &[1]),
        'i' => (Kind::Int, Some(count), &[1, 2, 4, 8]),
        'u' => (Kind::Uint, Some(count), &[1, 2, 4, 8]),
        'f' => (Kind::Float, Some(count), &[2, 4, 8, 12, 16]),
        'c' => (Kind::Complex, Some(count), &[8, 16, 24, 32]),
        'S' | 'a' => (Kind::Bytes, Some(count), &[]),
        'U' => (Kind::Unicode, count.checked_mul(4), &[]),
        'V' => (Kind::Void, Some(count), &[]),
        'M' | 'm' => {
            return Err(NpyError::Unsupported(format!(
                "dates and durations (dtype '{text}') are not read yet"
            )));
        }
        _ => return Err(unsupported()),
    };
    let size = size
        .filter(|size| *size <= crate::limits::BUDGET as usize)
        .filter(|size| allowed.is_empty() || allowed.contains(size))
        .ok_or_else(unsupported)?;
    Ok(Scalar {
        kind,
        size,
        big: order == b'>',
    })
}

impl Scalar {
    /// Decodes the value at the start of `bytes` into `out` as text.
    pub fn read(&self, bytes: &[u8], out: &mut String) -> Value {
        out.clear();
        let bytes = bytes.get(..self.size).unwrap_or_default();
        match self.kind {
            Kind::Bool => {
                let flag = bytes.first().is_some_and(|byte| *byte != 0);
                out.push_str(if flag { "True" } else { "False" });
                Value::Bool(flag)
            }
            Kind::Int => {
                let value = self.integer(bytes);
                let shift = 64 - 8 * self.size.min(8) as u32;
                let value = ((value << shift) as i64) >> shift;
                out.push_str(&value.to_string());
                Value::Number
            }
            Kind::Uint => {
                out.push_str(&self.integer(bytes).to_string());
                Value::Number
            }
            Kind::Float => self.float(bytes, out),
            Kind::Complex => {
                let half = Scalar {
                    kind: Kind::Float,
                    size: self.size / 2,
                    big: self.big,
                };
                let (real, imaginary) = bytes.split_at(bytes.len() / 2);
                let rounded = half.float(real, out) == Value::Rounded;
                let mut second = String::new();
                half.float(imaginary, &mut second);
                if !second.starts_with('-') {
                    out.push('+');
                }
                out.push_str(&second);
                out.push('j');
                if rounded {
                    Value::Rounded
                } else {
                    Value::Complex
                }
            }
            Kind::Bytes => {
                let end = bytes.iter().rposition(|byte| *byte != 0);
                let bytes = &bytes[..end.map_or(0, |at| at + 1)];
                match std::str::from_utf8(bytes) {
                    Ok(text) => {
                        out.push_str(text);
                        Value::Text
                    }
                    Err(_) => {
                        out.extend(bytes.iter().map(|byte| char::from(*byte)));
                        Value::DamagedText
                    }
                }
            }
            Kind::Unicode => {
                let mut damaged = false;
                for unit in bytes.chunks_exact(4) {
                    let unit = [unit[0], unit[1], unit[2], unit[3]];
                    let code = match self.big {
                        true => u32::from_be_bytes(unit),
                        false => u32::from_le_bytes(unit),
                    };
                    out.push(char::from_u32(code).unwrap_or_else(|| {
                        damaged = true;
                        '\u{FFFD}'
                    }));
                }
                out.truncate(out.trim_end_matches('\0').len());
                if damaged {
                    Value::DamagedText
                } else {
                    Value::Text
                }
            }
            Kind::Void => {
                crate::io::base64::encode(bytes, out);
                Value::Binary
            }
        }
    }

    /// Up to eight bytes as an unsigned integer.
    fn integer(&self, bytes: &[u8]) -> u64 {
        let fold = |value: u64, byte: &u8| (value << 8) | u64::from(*byte);
        match self.big {
            true => bytes.iter().fold(0, fold),
            false => bytes.iter().rev().fold(0, fold),
        }
    }

    fn float(&self, bytes: &[u8], out: &mut String) -> Value {
        out.clear();
        match self.size {
            2 => {
                let value = half(self.integer(bytes) as u16);
                if !value.is_finite() {
                    return non_finite(f64::from(value), out);
                }
                push_half(out, value);
                Value::Number
            }
            4 => {
                let value = f32::from_bits(self.integer(bytes) as u32);
                if !value.is_finite() {
                    return non_finite(f64::from(value), out);
                }
                push_single(out, value);
                Value::Number
            }
            8 => {
                let value = f64::from_bits(self.integer(bytes));
                if !value.is_finite() {
                    return non_finite(value, out);
                }
                push_float(out, value);
                Value::Number
            }
            _ => {
                let value = extended(bytes, self.big);
                if !value.is_finite() {
                    non_finite(value, out);
                } else {
                    push_float(out, value);
                }
                Value::Rounded
            }
        }
    }
}

fn non_finite(value: f64, out: &mut String) -> Value {
    out.push_str(if value.is_nan() {
        "nan"
    } else if value > 0.0 {
        "inf"
    } else {
        "-inf"
    });
    Value::NonFinite
}

/// A half-precision float's value.
fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 0x1F);
    let fraction = f32::from(bits & 0x3FF);
    match exponent {
        0 => sign * fraction * 2f32.powi(-24),
        31 if fraction == 0.0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1024.0 + fraction) * 2f32.powi(exponent - 25),
    }
}

/// The half nearest `value`, ties to even.
fn nearest_half(value: f32) -> f32 {
    let magnitude = value.abs();
    if magnitude >= 65520.0 {
        return f32::INFINITY.copysign(value);
    }
    let exponent = ((magnitude.to_bits() >> 23) as i32 - 127).max(-14);
    let step = 2f32.powi(exponent - 10);
    ((magnitude / step).round_ties_even() * step).copysign(value)
}

/// The shortest decimal that reads back to the same half.
fn push_half(out: &mut String, value: f32) {
    for digits in 0..6 {
        let text = format!("{value:.digits$e}");
        if let Ok(short) = text.parse::<f32>() {
            if nearest_half(short) == value {
                push_single(out, short);
                return;
            }
        }
    }
    push_single(out, value);
}

/// `push_float` for a single: the shortest form that reads back to it.
fn push_single(out: &mut String, number: f32) {
    use std::fmt::Write;
    let magnitude = number.abs();
    if magnitude != 0.0 && !(1e-6..1e21).contains(&magnitude) {
        let _ = write!(out, "{number:e}");
        return;
    }
    let start = out.len();
    let _ = write!(out, "{number}");
    if !out[start..].contains('.') {
        out.push_str(".0");
    }
}

/// An x87 80-bit float in its 12 or 16 byte slot (`long double` on x86),
/// rounded to 64 bits.
fn extended(bytes: &[u8], big: bool) -> f64 {
    let mut ordered = [0u8; 16];
    for (slot, byte) in ordered.iter_mut().zip(bytes) {
        *slot = *byte;
    }
    if big {
        ordered = [0u8; 16];
        for (slot, byte) in ordered.iter_mut().zip(bytes.iter().rev()) {
            *slot = *byte;
        }
    }
    let mut mantissa = [0u8; 8];
    mantissa.copy_from_slice(&ordered[..8]);
    let mantissa = u64::from_le_bytes(mantissa);
    let top = u16::from_le_bytes([ordered[8], ordered[9]]);
    let sign = if top & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from(top & 0x7FFF);
    if exponent == 0x7FFF {
        return match mantissa << 1 {
            0 => sign * f64::INFINITY,
            _ => f64::NAN,
        };
    }
    // Scaled in two steps, so neither power leaves the range on its own.
    let power = exponent.max(1) - 16383 - 63;
    let first = power / 2;
    sign * (mantissa as f64) * 2f64.powi(first) * 2f64.powi(power - first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_print_as_numpy_prints_them() {
        let text = |bits: u16| {
            let scalar = Scalar {
                kind: Kind::Float,
                size: 2,
                big: false,
            };
            let mut out = String::new();
            scalar.read(&bits.to_le_bytes(), &mut out);
            out
        };
        assert_eq!(text(0x2E66), "0.1");
        assert_eq!(text(0x3C00), "1.0");
        assert_eq!(text(0x7BFF), "65500.0");
        assert_eq!(text(0x0001), "6e-8");
        assert_eq!(text(0xFC00), "-inf");
        // Every half reads back to itself.
        for bits in 0..=u16::MAX {
            let value = half(bits);
            if value.is_finite() {
                let back: f32 = text(bits).parse().unwrap();
                assert_eq!(nearest_half(back), value, "{bits:04x}");
            }
        }
    }
}
