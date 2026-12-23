//! MessagePack into the value hub. Every type of the specification is
//! read; what the hub cannot hold (an extension type, a key that is not a
//! string, an integer past 64-bit signed) is reshaped and noted.

use crate::limits::{Budget, Depth};
use crate::value::binary::{BinaryError, Cursor, KEY_TEXT, big_endian, budgeted_key};
use crate::value::{Data, Span, Tree, note_once, time};

#[derive(Debug)]
pub struct Parsed {
    pub tree: Tree,
    pub root: u32,
    /// What was lost, each said once.
    pub notes: Vec<String>,
}

struct Reader<'a> {
    cursor: Cursor<'a>,
    tree: Tree,
    notes: Vec<String>,
    depth: Depth,
    keys: Budget,
}

/// Parses one value, which must be the whole input.
pub fn parse(bytes: &[u8]) -> Result<Parsed, BinaryError> {
    let mut reader = Reader {
        cursor: Cursor::new(bytes),
        tree: Tree::with_capacity(bytes.len()),
        notes: Vec::new(),
        depth: Depth::default(),
        keys: Budget::new(KEY_TEXT),
    };
    let root = reader.value()?;
    if !reader.cursor.done() {
        return Err(reader.cursor.error("more data after the value"));
    }
    reader.tree.root = root;
    Ok(Parsed {
        tree: reader.tree,
        root,
        notes: reader.notes,
    })
}

impl Reader<'_> {
    fn leaf(&mut self, data: Data) -> u32 {
        self.tree.push(Span::default(), data)
    }

    fn value(&mut self) -> Result<u32, BinaryError> {
        let start = self.cursor.at;
        let head = self.cursor.byte()?;
        let data = match head {
            0x00..=0x7f => Data::Integer(i64::from(head)),
            0xe0..=0xff => Data::Integer(i64::from(head as i8)),
            0x80..=0x8f => return self.map(u64::from(head & 0x0f)),
            0x90..=0x9f => return self.array(u64::from(head & 0x0f)),
            0xa0..=0xbf => return self.string(u64::from(head & 0x1f)),
            0xc0 => Data::Null,
            0xc1 => return Err(BinaryError::new(start, "0xc1 is never used")),
            0xc2 => Data::Bool(false),
            0xc3 => Data::Bool(true),
            0xc4..=0xc6 => {
                let length = self.cursor.unsigned(1 << (head - 0xc4))?;
                let bytes = self.cursor.take(length)?;
                Data::Binary(self.tree.intern_base64(bytes))
            }
            0xc7..=0xc9 => {
                let length = self.cursor.unsigned(1 << (head - 0xc7))?;
                return self.extension(length);
            }
            0xca => {
                let bits = self.cursor.unsigned(4)? as u32;
                Data::Float(f64::from(f32::from_bits(bits)))
            }
            0xcb => Data::Float(f64::from_bits(self.cursor.unsigned(8)?)),
            0xcc..=0xcf => {
                let number = self.cursor.unsigned(1 << (head - 0xcc))?;
                match i64::try_from(number) {
                    Ok(number) => Data::Integer(number),
                    Err(_) => {
                        note_once(
                            &mut self.notes,
                            "an integer beyond 64-bit signed became a float",
                        );
                        Data::Float(number as f64)
                    }
                }
            }
            0xd0..=0xd3 => {
                let width = 1u64 << (head - 0xd0);
                let number = self.cursor.unsigned(width)?;
                // Sign-extend from the width read.
                let shift = 64 - width * 8;
                Data::Integer(((number << shift) as i64) >> shift)
            }
            0xd4..=0xd8 => return self.extension(1 << (head - 0xd4)),
            0xd9..=0xdb => {
                let length = self.cursor.unsigned(1 << (head - 0xd9))?;
                return self.string(length);
            }
            0xdc | 0xdd => {
                let count = self.cursor.unsigned(2 << (head - 0xdc))?;
                return self.array(count);
            }
            0xde | 0xdf => {
                let count = self.cursor.unsigned(2 << (head - 0xde))?;
                return self.map(count);
            }
        };
        Ok(self.leaf(data))
    }

    fn string(&mut self, length: u64) -> Result<u32, BinaryError> {
        let bytes = self.cursor.take(length)?;
        let data = match std::str::from_utf8(bytes) {
            Ok(text) => Data::Text(self.tree.intern(text)),
            Err(_) => {
                note_once(&mut self.notes, "a string that is not UTF-8 became binary");
                Data::Binary(self.tree.intern_base64(bytes))
            }
        };
        Ok(self.leaf(data))
    }

    fn extension(&mut self, length: u64) -> Result<u32, BinaryError> {
        let kind = self.cursor.byte()? as i8;
        let start = self.cursor.at;
        let bytes = self.cursor.take(length)?;
        if kind != -1 {
            note_once(
                &mut self.notes,
                &format!("extension type {kind} dropped, its data kept as binary"),
            );
            let data = Data::Binary(self.tree.intern_base64(bytes));
            return Ok(self.leaf(data));
        }
        let (seconds, nanos) = match bytes.len() {
            4 => (big_endian(bytes) as i64, 0),
            8 => {
                let both = big_endian(bytes);
                ((both & 0x3_ffff_ffff) as i64, (both >> 34) as u32)
            }
            12 => (
                big_endian(&bytes[4..]) as i64,
                big_endian(&bytes[..4]) as u32,
            ),
            _ => return Err(BinaryError::new(start, "a timestamp of the wrong length")),
        };
        if nanos >= 1_000_000_000 {
            return Err(BinaryError::new(
                start,
                "a timestamp of too many nanoseconds",
            ));
        }
        let data = match time::format_utc(seconds, nanos) {
            Some(text) => Data::Datetime(self.tree.intern(&text)),
            None => {
                note_once(
                    &mut self.notes,
                    "a timestamp outside the years 0 to 9999 became its seconds",
                );
                Data::Integer(seconds)
            }
        };
        Ok(self.leaf(data))
    }

    fn enter(&mut self) -> Result<(), BinaryError> {
        self.depth
            .enter()
            .map_err(|error| self.cursor.error(error.message()))
    }

    fn array(&mut self, count: u64) -> Result<u32, BinaryError> {
        self.enter()?;
        let array = self.tree.push_array(Span::default());
        // The count is only a count of reads: each item takes a byte.
        for _ in 0..count {
            let item = self.value()?;
            self.tree.append(array, item);
        }
        self.depth.leave();
        Ok(array)
    }

    fn map(&mut self, count: u64) -> Result<u32, BinaryError> {
        self.enter()?;
        let table = self.tree.push_table(Span::default());
        for _ in 0..count {
            let key = self.value()?;
            if !matches!(self.tree.data(key), Data::Text(_)) {
                note_once(&mut self.notes, "keys that are not strings became strings");
            }
            let span = match self.tree.data(key) {
                Data::Text(span) => span,
                _ => {
                    let text = budgeted_key(&self.tree, key, &mut self.keys)
                        .map_err(|error| self.cursor.error(error.message()))?;
                    self.tree.intern(&text)
                }
            };
            let value = self.value()?;
            self.tree.nodes[value as usize].key = span;
            self.tree.append(table, value);
        }
        self.depth.leave();
        self.tree.close_table(table);
        Ok(table)
    }
}
