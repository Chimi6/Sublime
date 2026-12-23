//! `bplist00` from the value hub, object for object as Python's `plistlib`
//! lays it out: equal scalars are one object, and a dictionary's keys are
//! numbered before its values.

use std::collections::HashMap;

use crate::io::plist::{EPOCH_2001, uid};
use crate::value::number::{Place, Tally, place};
use crate::value::{Data, Tree, note_once, time};

enum Object<'a> {
    Bool(bool),
    Integer(i64),
    /// Past `i64`.
    Unsigned(u64),
    Float(u64),
    Date(u64),
    Text(&'a str),
    Bytes(&'a str),
    Uid(u64),
    Array(Vec<usize>),
    Dictionary(Vec<usize>, Vec<usize>),
}

/// What makes two scalars the same object.
#[derive(Hash, PartialEq, Eq)]
enum Shared<'a> {
    Bool(bool),
    Integer(i64),
    /// Past `i64`.
    Unsigned(u64),
    Float(u64),
    Date(u64),
    Text(&'a str),
    Bytes(&'a str),
    Uid(u64),
}

struct Table<'a> {
    tree: &'a Tree,
    numbers: &'a mut Tally,
    objects: Vec<Object<'a>>,
    shared: HashMap<Shared<'a>, usize>,
}

/// Appends a whole file holding the value at `node`, which must not be
/// null; `losses` gets what did not survive.
pub fn write_binary(
    tree: &Tree,
    node: u32,
    out: &mut Vec<u8>,
    losses: &mut Vec<String>,
    numbers: &mut Tally,
) {
    let mut table = Table {
        tree,
        numbers,
        objects: Vec::new(),
        shared: HashMap::new(),
    };
    table.add(node, losses);
    emit(&table.objects, out);
}

impl<'a> Table<'a> {
    fn scalar(&mut self, key: Shared<'a>) -> usize {
        let next = self.objects.len();
        let object = match key {
            Shared::Bool(flag) => Object::Bool(flag),
            Shared::Integer(number) => Object::Integer(number),
            Shared::Unsigned(number) => Object::Unsigned(number),
            Shared::Float(bits) => Object::Float(bits),
            Shared::Date(bits) => Object::Date(bits),
            Shared::Text(text) => Object::Text(text),
            Shared::Bytes(text) => Object::Bytes(text),
            Shared::Uid(number) => Object::Uid(number),
        };
        let found = *self.shared.entry(key).or_insert(next);
        if found == next {
            self.objects.push(object);
        }
        found
    }

    fn date(&mut self, text: &'a str, losses: &mut Vec<String>) -> usize {
        let moment = time::parse(text).filter(|moment| moment.offset.is_some());
        let Some(moment) = moment else {
            note_once(losses, "dates and times without an offset become strings");
            return self.scalar(Shared::Text(text));
        };
        if moment.offset != Some(0) {
            note_once(losses, "a plist date is in UTC: the offset is not kept");
        }
        let seconds = (moment.seconds - EPOCH_2001) as f64 + f64::from(moment.nanos) / 1e9;
        self.scalar(Shared::Date(seconds.to_bits()))
    }

    /// The object for `node`, a value that is not null.
    fn add(&mut self, node: u32, losses: &mut Vec<String>) -> usize {
        let tree = self.tree;
        match tree.data(node) {
            // Containers leave nulls out before they get here.
            Data::Null => self.scalar(Shared::Text("")),
            Data::Bool(flag) => self.scalar(Shared::Bool(flag)),
            Data::Integer(number) => self.scalar(Shared::Integer(number)),
            Data::Float(number) => self.scalar(Shared::Float(number.to_bits())),
            Data::Number(span) => {
                let text = tree.str(span);
                let scalar = match place(text, self.numbers) {
                    Place::Unsigned(number) => Shared::Unsigned(number),
                    Place::Double(number) => Shared::Float(number.to_bits()),
                    Place::Text => Shared::Text(text),
                };
                self.scalar(scalar)
            }
            Data::Text(span) => self.scalar(Shared::Text(tree.str(span))),
            Data::Datetime(span) => self.date(tree.str(span), losses),
            Data::Binary(span) => self.scalar(Shared::Bytes(tree.str(span))),
            Data::Array(_) => {
                let at = self.objects.len();
                self.objects.push(Object::Array(Vec::new()));
                let mut items = Vec::new();
                for item in tree.children(node) {
                    if self.present(item, losses) {
                        items.push(self.add(item, losses));
                    }
                }
                self.objects[at] = Object::Array(items);
                at
            }
            Data::Table(_) => {
                if let Some(number) = uid(tree, node) {
                    return self.scalar(Shared::Uid(number));
                }
                let at = self.objects.len();
                self.objects.push(Object::Array(Vec::new()));
                let members: Vec<u32> = tree
                    .children(node)
                    .filter(|member| self.present(*member, losses))
                    .collect();
                let keys = members
                    .iter()
                    .map(|member| self.scalar(Shared::Text(tree.key(*member))))
                    .collect();
                let values = members
                    .iter()
                    .map(|member| self.add(*member, losses))
                    .collect();
                self.objects[at] = Object::Dictionary(keys, values);
                at
            }
        }
    }

    fn present(&self, node: u32, losses: &mut Vec<String>) -> bool {
        let null = self.tree.data(node) == Data::Null;
        if null {
            note_once(losses, "nulls have no plist form and are dropped");
        }
        !null
    }
}

/// The fewest of 1, 2, 4, or 8 bytes that hold `number`.
fn width(number: u64) -> usize {
    match number {
        0..=0xff => 1,
        0x100..=0xffff => 2,
        0x1_0000..=0xffff_ffff => 4,
        _ => 8,
    }
}

fn big_endian(number: u64, width: usize, out: &mut Vec<u8>) {
    out.extend_from_slice(&number.to_be_bytes()[8 - width..]);
}

/// An object's marker with its count, in the marker or after it.
fn marker(kind: u8, count: usize, out: &mut Vec<u8>) {
    if count < 15 {
        out.push(kind | count as u8);
        return;
    }
    out.push(kind | 0x0f);
    integer(count as i64, out);
}

fn integer(number: i64, out: &mut Vec<u8>) {
    // Negative numbers take all eight bytes.
    let size = u64::try_from(number).map_or(8, width);
    out.push(0x10 | size.trailing_zeros() as u8);
    big_endian(number as u64, size, out);
}

fn emit(objects: &[Object<'_>], out: &mut Vec<u8>) {
    let start = out.len();
    out.extend_from_slice(b"bplist00");
    let reference = width(objects.len() as u64);
    let mut offsets = Vec::with_capacity(objects.len());
    let references = |items: &[usize], out: &mut Vec<u8>| {
        for item in items {
            big_endian(*item as u64, reference, out);
        }
    };
    for object in objects {
        offsets.push((out.len() - start) as u64);
        match object {
            Object::Bool(flag) => out.push(if *flag { 0x09 } else { 0x08 }),
            Object::Integer(number) => integer(*number, out),
            Object::Unsigned(number) => {
                // Eight bytes are signed, so this takes sixteen.
                out.push(0x14);
                big_endian(0, 8, out);
                big_endian(*number, 8, out);
            }
            Object::Float(bits) => {
                out.push(0x23);
                big_endian(*bits, 8, out);
            }
            Object::Date(bits) => {
                out.push(0x33);
                big_endian(*bits, 8, out);
            }
            Object::Text(text) if text.is_ascii() => {
                marker(0x50, text.len(), out);
                out.extend_from_slice(text.as_bytes());
            }
            Object::Text(text) => {
                marker(0x60, text.encode_utf16().count(), out);
                for unit in text.encode_utf16() {
                    out.extend_from_slice(&unit.to_be_bytes());
                }
            }
            Object::Bytes(encoded) => {
                let mut bytes = Vec::new();
                // The hub's binary is base64 by construction.
                let _ = crate::io::base64::decode(encoded, &mut bytes);
                marker(0x40, bytes.len(), out);
                out.extend_from_slice(&bytes);
            }
            Object::Uid(number) => {
                let size = width(*number);
                out.push(0x80 | (size - 1) as u8);
                big_endian(*number, size, out);
            }
            Object::Array(items) => {
                marker(0xa0, items.len(), out);
                references(items, out);
            }
            Object::Dictionary(keys, values) => {
                marker(0xd0, keys.len(), out);
                references(keys, out);
                references(values, out);
            }
        }
    }
    let table = (out.len() - start) as u64;
    let offset_width = width(table);
    for offset in offsets {
        big_endian(offset, offset_width, out);
    }
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0, offset_width as u8, reference as u8]);
    big_endian(objects.len() as u64, 8, out);
    big_endian(0, 8, out);
    big_endian(table, 8, out);
}
