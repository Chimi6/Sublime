//! CBOR into the value hub. Definite and indefinite lengths are read; the
//! date tags become dates, the bignum and decimal fraction tags numbers;
//! any other tag is dropped and its value kept.

use crate::limits::{Budget, Depth};
use crate::value::binary::{BinaryError, Cursor, KEY_TEXT, budgeted_key};
use crate::value::{Data, Span, Tree, note_once, number, time};

#[derive(Debug)]
pub struct Parsed {
    pub tree: Tree,
    pub root: u32,
    /// What was lost, each said once.
    pub notes: Vec<String>,
}

const BREAK: u8 = 0xff;
/// The most notes before tags stop being named one by one.
const NAMED_NOTES: usize = 16;
/// Marks "what follows is a CBOR file"; it says nothing about the value.
const SELF_DESCRIBED: u64 = 55_799;

struct Reader<'a> {
    cursor: Cursor<'a>,
    tree: Tree,
    notes: Vec<String>,
    /// Containers and tags the value being read sits in.
    depth: Depth,
    keys: Budget,
}

/// Parses one data item, which must be the whole input.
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

impl<'a> Reader<'a> {
    fn leaf(&mut self, data: Data) -> u32 {
        self.tree.push(Span::default(), data)
    }

    /// The argument of a head: `None` for an indefinite length.
    fn argument(&mut self, low: u8) -> Result<Option<u64>, BinaryError> {
        match low {
            0..=23 => Ok(Some(u64::from(low))),
            24..=27 => Ok(Some(self.cursor.unsigned(1 << (low - 24))?)),
            31 => Ok(None),
            _ => Err(self.cursor.error("reserved additional information")),
        }
    }

    /// Consumes a "break" if one is next.
    fn broke(&mut self) -> bool {
        let is_break = self.cursor.bytes.get(self.cursor.at) == Some(&BREAK);
        if is_break {
            self.cursor.at += 1;
        }
        is_break
    }

    fn number(&mut self, number: u64, negative: bool) -> Data {
        if !negative {
            return self.tree.unsigned(number);
        }
        match i64::try_from(number) {
            Ok(number) => Data::Integer(-1 - number),
            Err(_) => {
                let number = -1 - i128::from(number);
                Data::Number(self.tree.intern(&number.to_string()))
            }
        }
    }

    /// A string of major type `major`, its chunks joined.
    fn chunks(&mut self, major: u8, length: Option<u64>) -> Result<Vec<u8>, BinaryError> {
        if let Some(length) = length {
            return Ok(self.chunk(major, length)?.to_vec());
        }
        let mut whole = Vec::new();
        while !self.broke() {
            let head = self.cursor.byte()?;
            let length = self.argument(head & 0x1f)?;
            let (Some(length), true) = (length, head >> 5 == major) else {
                return Err(self.cursor.error("a chunk of the wrong kind"));
            };
            whole.extend_from_slice(self.chunk(major, length)?);
        }
        Ok(whole)
    }

    fn chunk(&mut self, major: u8, length: u64) -> Result<&'a [u8], BinaryError> {
        let bytes = self.cursor.take(length)?;
        if major == 3 && std::str::from_utf8(bytes).is_err() {
            return Err(self.cursor.error("a text string that is not UTF-8"));
        }
        Ok(bytes)
    }

    fn value(&mut self) -> Result<u32, BinaryError> {
        let head = self.cursor.byte()?;
        let (major, low) = (head >> 5, head & 0x1f);
        if major == 7 {
            return self.simple(low);
        }
        let argument = self.argument(low)?;
        let data = match (major, argument) {
            (0, Some(number)) => self.number(number, false),
            (1, Some(number)) => self.number(number, true),
            (2, length) => {
                let bytes = self.chunks(2, length)?;
                Data::Binary(self.tree.intern_base64(&bytes))
            }
            (3, length) => {
                let bytes = self.chunks(3, length)?;
                // Every chunk was checked.
                let text = String::from_utf8_lossy(&bytes);
                Data::Text(self.tree.intern(&text))
            }
            (4, count) => return self.array(count),
            (5, count) => return self.map(count),
            (6, Some(tag)) => return self.tagged(tag),
            _ => return Err(self.cursor.error("an integer or tag of indefinite length")),
        };
        Ok(self.leaf(data))
    }

    fn simple(&mut self, low: u8) -> Result<u32, BinaryError> {
        let data = match low {
            20 => Data::Bool(false),
            21 => Data::Bool(true),
            22 => Data::Null,
            23 => {
                note_once(&mut self.notes, "undefined became null");
                Data::Null
            }
            0..=19 => self.simple_number(u64::from(low)),
            24 => {
                let value = self.cursor.byte()?;
                if value < 32 {
                    return Err(self.cursor.error("a simple value in the wrong form"));
                }
                self.simple_number(u64::from(value))
            }
            25 => Data::Float(half(self.cursor.unsigned(2)? as u16)),
            26 => {
                let bits = self.cursor.unsigned(4)? as u32;
                Data::Float(f64::from(f32::from_bits(bits)))
            }
            27 => Data::Float(f64::from_bits(self.cursor.unsigned(8)?)),
            _ => return Err(self.cursor.error("a break or reserved value out of place")),
        };
        Ok(self.leaf(data))
    }

    fn simple_number(&mut self, value: u64) -> Data {
        note_once(&mut self.notes, "a simple value became its number");
        Data::Integer(value as i64)
    }

    fn enter(&mut self) -> Result<(), BinaryError> {
        self.depth
            .enter()
            .map_err(|error| self.cursor.error(error.message()))
    }

    /// Whether another item of a container follows.
    fn more(&mut self, count: &mut Option<u64>) -> bool {
        match count {
            Some(0) => false,
            Some(left) => {
                *left -= 1;
                true
            }
            None => !self.broke(),
        }
    }

    fn array(&mut self, mut count: Option<u64>) -> Result<u32, BinaryError> {
        self.enter()?;
        let array = self.tree.push_array(Span::default());
        while self.more(&mut count) {
            let item = self.value()?;
            self.tree.append(array, item);
        }
        self.depth.leave();
        Ok(array)
    }

    fn map(&mut self, mut count: Option<u64>) -> Result<u32, BinaryError> {
        self.enter()?;
        let table = self.tree.push_table(Span::default());
        while self.more(&mut count) {
            let key = self.value()?;
            let span = match self.tree.data(key) {
                Data::Text(span) => span,
                _ => {
                    note_once(&mut self.notes, "keys that are not strings became strings");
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

    fn tagged(&mut self, tag: u64) -> Result<u32, BinaryError> {
        self.enter()?;
        let node = self.value()?;
        self.depth.leave();
        let replaced = match (tag, self.tree.data(node)) {
            (SELF_DESCRIBED, _) => return Ok(node),
            (0, Data::Text(span)) => time::parse(self.tree.str(span))
                .filter(|moment| moment.offset.is_some())
                .map(|_| Data::Datetime(span)),
            (1004, Data::Text(span)) => time::parse(self.tree.str(span))
                .filter(|moment| moment.date_only)
                .map(|_| Data::Datetime(span)),
            (1, Data::Integer(seconds)) => self.date(time::format_utc(seconds, 0)),
            (1, Data::Float(seconds)) => self.date(epoch_float(seconds)),
            (100, Data::Integer(days)) => self.date(time::format_date(days)),
            (2 | 3, Data::Binary(span)) => {
                let bytes = self.tree.bytes(span);
                self.bignum(&bytes, tag == 3)
            }
            (4, Data::Array(_)) => self.decimal(node),
            _ => None,
        };
        match replaced {
            Some(data) => self.tree.nodes[node as usize].data = data,
            // A file of many different tags names the first few.
            None if self.notes.len() < NAMED_NOTES => {
                note_once(&mut self.notes, &format!("tag {tag} dropped"));
            }
            None => note_once(&mut self.notes, "further tags dropped"),
        }
        Ok(node)
    }

    fn date(&mut self, text: Option<String>) -> Option<Data> {
        text.map(|text| Data::Datetime(self.tree.intern(&text)))
    }

    /// `None` for one too long to turn into digits: it stays bytes.
    fn bignum(&mut self, bytes: &[u8], negative: bool) -> Option<Data> {
        let start = bytes.iter().position(|byte| *byte != 0);
        let digits = &bytes[start.unwrap_or(bytes.len())..];
        if digits.len() <= 8 {
            let number = crate::value::binary::big_endian(digits);
            return Some(self.number(number, negative));
        }
        let text = number::big_integer(digits, negative)?;
        Some(Data::Number(self.tree.intern(&text)))
    }

    /// A decimal fraction: an array of an exponent and a mantissa.
    fn decimal(&mut self, array: u32) -> Option<Data> {
        let mut parts = self.tree.children(array);
        let (exponent, mantissa) = (parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let Data::Integer(exponent) = self.tree.data(exponent) else {
            return None;
        };
        let text = match self.tree.data(mantissa) {
            Data::Integer(mantissa) => number::scaled(&mantissa.to_string(), exponent),
            Data::Number(span) if number::is_integer(self.tree.str(span)) => {
                number::scaled(self.tree.str(span), exponent)
            }
            _ => return None,
        };
        Some(self.tree.number(&text))
    }
}

/// Seconds from the epoch with a fraction, to the nanosecond.
fn epoch_float(seconds: f64) -> Option<String> {
    // Far past the year 9999 either way; the cast below is exact inside.
    if !seconds.is_finite() || seconds.abs() > 1e12 {
        return None;
    }
    let whole = seconds.floor();
    let nanos = ((seconds - whole) * 1e9).round().min(999_999_999.0);
    time::format_utc(whole as i64, nanos as u32)
}

/// An IEEE 754 half-precision number.
pub(super) fn half(bits: u16) -> f64 {
    let exponent = i32::from((bits >> 10) & 0x1f);
    let fraction = f64::from(bits & 0x3ff);
    let magnitude = match exponent {
        0 => fraction * 2f64.powi(-24),
        31 if fraction == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1024.0 + fraction) * 2f64.powi(exponent - 25),
    };
    if bits & 0x8000 == 0 {
        magnitude
    } else {
        -magnitude
    }
}
