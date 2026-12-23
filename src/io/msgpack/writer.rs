//! MessagePack from the value hub, each value in its shortest form (floats
//! always as float 64). A date and time with an offset is a timestamp.

use crate::value::number::{Place, Tally, place};
use crate::value::{Data, Tree, note_once, time};

/// Appends the subtree at `node`; `losses` gets what did not survive.
pub fn write_document(
    tree: &Tree,
    node: u32,
    out: &mut Vec<u8>,
    losses: &mut Vec<String>,
    numbers: &mut Tally,
) {
    match tree.data(node) {
        Data::Null => out.push(0xc0),
        Data::Bool(flag) => out.push(if flag { 0xc3 } else { 0xc2 }),
        Data::Integer(number) => integer(number, out),
        Data::Float(number) => float(number, out),
        Data::Number(span) => match place(tree.str(span), numbers) {
            Place::Unsigned(number) => {
                out.push(0xcf);
                out.extend_from_slice(&number.to_be_bytes());
            }
            Place::Double(number) => float(number, out),
            Place::Text => string(tree.str(span), out),
        },
        Data::Text(span) => string(tree.str(span), out),
        Data::Datetime(span) => datetime(tree.str(span), out, losses),
        Data::Binary(span) => {
            let bytes = tree.bytes(span);
            sized(bytes.len(), [0xc4, 0xc5, 0xc6], out);
            out.extend_from_slice(&bytes);
        }
        Data::Array(_) => {
            container(tree.child_count(node), 0x90, [0xdc, 0xdd], out);
            for item in tree.children(node) {
                write_document(tree, item, out, losses, numbers);
            }
        }
        Data::Table(_) => {
            container(tree.child_count(node), 0x80, [0xde, 0xdf], out);
            for member in tree.children(node) {
                string(tree.key(member), out);
                write_document(tree, member, out, losses, numbers);
            }
        }
    }
}

fn float(number: f64, out: &mut Vec<u8>) {
    out.push(0xcb);
    out.extend_from_slice(&number.to_bits().to_be_bytes());
}

fn integer(number: i64, out: &mut Vec<u8>) {
    let bytes = number.to_be_bytes();
    if (-32..128).contains(&number) {
        out.push(number as u8);
        return;
    }
    let (marker, width) = if number >= 0 {
        match number {
            0..=0xff => (0xcc, 1),
            0x100..=0xffff => (0xcd, 2),
            0x1_0000..=0xffff_ffff => (0xce, 4),
            _ => (0xcf, 8),
        }
    } else if i8::try_from(number).is_ok() {
        (0xd0, 1)
    } else if i16::try_from(number).is_ok() {
        (0xd1, 2)
    } else if i32::try_from(number).is_ok() {
        (0xd2, 4)
    } else {
        (0xd3, 8)
    };
    out.push(marker);
    out.extend_from_slice(&bytes[8 - width..]);
}

/// A length behind the 8, 16, or 32-bit marker that holds it. Nothing the
/// hub holds is longer than 32 bits count.
fn sized(length: usize, markers: [u8; 3], out: &mut Vec<u8>) {
    if let Ok(length) = u8::try_from(length) {
        out.extend_from_slice(&[markers[0], length]);
    } else if let Ok(length) = u16::try_from(length) {
        out.push(markers[1]);
        out.extend_from_slice(&length.to_be_bytes());
    } else {
        out.push(markers[2]);
        out.extend_from_slice(&(length as u32).to_be_bytes());
    }
}

fn string(text: &str, out: &mut Vec<u8>) {
    if text.len() < 32 {
        out.push(0xa0 | text.len() as u8);
    } else {
        sized(text.len(), [0xd9, 0xda, 0xdb], out);
    }
    out.extend_from_slice(text.as_bytes());
}

fn container(count: usize, fix: u8, markers: [u8; 2], out: &mut Vec<u8>) {
    if count < 16 {
        out.push(fix | count as u8);
    } else if let Ok(count) = u16::try_from(count) {
        out.push(markers[0]);
        out.extend_from_slice(&count.to_be_bytes());
    } else {
        out.push(markers[1]);
        out.extend_from_slice(&(count as u32).to_be_bytes());
    }
}

fn datetime(text: &str, out: &mut Vec<u8>, losses: &mut Vec<String>) {
    let moment = time::parse(text).filter(|moment| moment.offset.is_some());
    let Some(moment) = moment else {
        note_once(losses, "dates and times without an offset become strings");
        string(text, out);
        return;
    };
    if moment.offset != Some(0) {
        note_once(losses, "a timestamp is in UTC: the offset is not kept");
    }
    let seconds = moment.seconds;
    if (0..1 << 34).contains(&seconds) {
        if moment.nanos == 0 && seconds <= i64::from(u32::MAX) {
            out.extend_from_slice(&[0xd6, 0xff]);
            out.extend_from_slice(&(seconds as u32).to_be_bytes());
        } else {
            out.extend_from_slice(&[0xd7, 0xff]);
            let both = (u64::from(moment.nanos) << 34) | seconds as u64;
            out.extend_from_slice(&both.to_be_bytes());
        }
        return;
    }
    out.extend_from_slice(&[0xc7, 12, 0xff]);
    out.extend_from_slice(&moment.nanos.to_be_bytes());
    out.extend_from_slice(&seconds.to_be_bytes());
}
