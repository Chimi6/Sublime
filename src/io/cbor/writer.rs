//! CBOR from the value hub in the preferred serialisation of RFC 8949
//! section 4.1: definite lengths, the shortest heads, and the shortest
//! float that holds the value. Dates are tagged 0 (with an offset) or
//! 1004 (a date alone).

use crate::io::cbor::reader::half;
use crate::value::{Data, Tree, note_once, time};

/// Appends the subtree at `node`; `losses` gets what did not survive.
pub fn write_document(tree: &Tree, node: u32, out: &mut Vec<u8>, losses: &mut Vec<String>) {
    match tree.data(node) {
        Data::Null => out.push(0xf6),
        Data::Bool(flag) => out.push(if flag { 0xf5 } else { 0xf4 }),
        Data::Integer(number) if number >= 0 => head(0, number as u64, out),
        Data::Integer(number) => head(1, !(number as u64), out),
        Data::Float(number) => float(number, out),
        Data::Text(span) => text(tree.str(span), out),
        Data::Datetime(span) => datetime(tree.str(span), out, losses),
        Data::Binary(span) => {
            let bytes = tree.bytes(span);
            head(2, bytes.len() as u64, out);
            out.extend_from_slice(&bytes);
        }
        Data::Array(_) => {
            head(4, tree.child_count(node) as u64, out);
            for item in tree.children(node) {
                write_document(tree, item, out, losses);
            }
        }
        Data::Table(_) => {
            head(5, tree.child_count(node) as u64, out);
            for member in tree.children(node) {
                text(tree.key(member), out);
                write_document(tree, member, out, losses);
            }
        }
    }
}

fn head(major: u8, argument: u64, out: &mut Vec<u8>) {
    let major = major << 5;
    if argument < 24 {
        out.push(major | argument as u8);
        return;
    }
    let (low, width) = if argument <= 0xff {
        (24, 1)
    } else if argument <= 0xffff {
        (25, 2)
    } else if argument <= 0xffff_ffff {
        (26, 4)
    } else {
        (27, 8)
    };
    out.push(major | low);
    out.extend_from_slice(&argument.to_be_bytes()[8 - width..]);
}

fn text(value: &str, out: &mut Vec<u8>) {
    head(3, value.len() as u64, out);
    out.extend_from_slice(value.as_bytes());
}

fn float(number: f64, out: &mut Vec<u8>) {
    if number.is_nan() {
        out.extend_from_slice(&[0xf9, 0x7e, 0x00]);
        return;
    }
    let single = number as f32;
    if f64::from(single).to_bits() != number.to_bits() {
        out.push(0xfb);
        out.extend_from_slice(&number.to_bits().to_be_bytes());
    } else if let Some(bits) = as_half(single) {
        out.push(0xf9);
        out.extend_from_slice(&bits.to_be_bytes());
    } else {
        out.push(0xfa);
        out.extend_from_slice(&single.to_bits().to_be_bytes());
    }
}

/// The half-precision bits of `number` when they hold it exactly.
fn as_half(number: f32) -> Option<u16> {
    let bits = number.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let fraction = bits & 0x7f_ffff;
    let candidate = match exponent {
        0xff => sign | 0x7c00,
        // Normal in half precision.
        113..=142 => sign | (((exponent - 112) as u16) << 10) | (fraction >> 13) as u16,
        // Subnormal in half precision.
        103..=112 => sign | ((fraction | 0x80_0000) >> (126 - exponent)) as u16,
        _ => sign,
    };
    (half(candidate).to_bits() == f64::from(number).to_bits()).then_some(candidate)
}

fn datetime(value: &str, out: &mut Vec<u8>, losses: &mut Vec<String>) {
    match time::parse(value) {
        Some(moment) if moment.date_only => {
            head(6, 1004, out);
            text(value, out);
        }
        Some(moment) if moment.offset.is_some() => {
            head(6, 0, out);
            // RFC 3339 as tag 0 wants it: TOML allows a space and lower case.
            let value = value.replace([' ', 't'], "T").replace('z', "Z");
            text(&value, out);
        }
        _ => {
            note_once(losses, "dates and times without an offset become strings");
            text(value, out);
        }
    }
}
