//! `bplist00`: a table of objects that containers point into by number.
//! Objects may be shared, so what is read out is budgeted, and a container
//! that holds itself runs into the nesting limit.

use crate::io::plist::{BINARY_MAGIC, EPOCH_2001, Parsed, UID_KEY};
use crate::limits::{Budget, Depth};
use crate::value::binary::{BinaryError, Cursor, KEY_TEXT, big_endian, budgeted_key};
use crate::value::{Data, Span, Tree, note_once, time};

const TRAILER: usize = 32;
/// The least a file may expand to: shared objects are copied.
const EXPANSION: u64 = 128 << 20;
/// What one value costs the budget beside its bytes.
const VALUE_COST: u64 = 32;

struct Reader<'a> {
    bytes: &'a [u8],
    offsets: &'a [u8],
    offset_width: usize,
    reference_width: u64,
    objects: u64,
    tree: Tree,
    notes: Vec<String>,
    depth: Depth,
    budget: Budget,
    keys: Budget,
}

pub fn parse(bytes: &[u8]) -> Result<Parsed, BinaryError> {
    let header = BINARY_MAGIC.len() + 2;
    if !bytes.starts_with(b"bplist0") {
        return Err(BinaryError::new(0, "not a bplist00 file"));
    }
    let Some(trailer_at) = bytes.len().checked_sub(TRAILER).filter(|at| *at >= header) else {
        return Err(BinaryError::new(
            bytes.len(),
            "the file ends before its trailer",
        ));
    };
    let trailer = &bytes[trailer_at..];
    let offset_width = usize::from(trailer[6]);
    let reference_width = u64::from(trailer[7]);
    let objects = big_endian(&trailer[8..16]);
    let top = big_endian(&trailer[16..24]);
    let table_at = big_endian(&trailer[24..32]);
    let bad = |message| Err(BinaryError::new(trailer_at, message));
    if !(1..=8).contains(&offset_width) || !(1..=8).contains(&reference_width) {
        return bad("an impossible offset or reference size");
    }
    let table = usize::try_from(table_at).ok().and_then(|start| {
        let length = usize::try_from(objects).ok()?.checked_mul(offset_width)?;
        bytes.get(start..start.checked_add(length)?)
    });
    let Some(offsets) = table else {
        return bad("the offset table is outside the file");
    };
    if top >= objects {
        return bad("the top object is not in the file");
    }
    let budget = EXPANSION.max((bytes.len() as u64).saturating_mul(16));
    let mut reader = Reader {
        bytes,
        offsets,
        offset_width,
        reference_width,
        objects,
        tree: Tree::with_capacity(bytes.len()),
        notes: Vec::new(),
        depth: Depth::default(),
        budget: Budget::new(budget),
        keys: Budget::new(KEY_TEXT),
    };
    let root = reader.object(top)?;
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

    fn spend(&mut self, cursor: &Cursor<'_>, units: u64) -> Result<(), BinaryError> {
        self.budget
            .take(units)
            .map_err(|error| cursor.error(error.message()))
    }

    /// The count in an object's marker, or in the integer after it.
    fn count(&mut self, cursor: &mut Cursor<'_>, low: u8) -> Result<u64, BinaryError> {
        if low != 0x0f {
            return Ok(u64::from(low));
        }
        let marker = cursor.byte()?;
        if marker >> 4 != 1 || marker & 0x0f > 3 {
            return Err(cursor.error("a length that is not an integer"));
        }
        cursor.unsigned(1 << (marker & 0x0f))
    }

    /// `count` object numbers.
    fn references(
        &mut self,
        cursor: &mut Cursor<'a>,
        count: u64,
    ) -> Result<impl Iterator<Item = u64> + use<'a>, BinaryError> {
        let width = self.reference_width;
        let length = count.saturating_mul(width);
        let bytes = cursor.take(length)?;
        Ok(bytes.chunks_exact(width as usize).map(big_endian))
    }

    fn object(&mut self, number: u64) -> Result<u32, BinaryError> {
        if number >= self.objects {
            return Err(BinaryError::new(0, "a reference to no object"));
        }
        let at = number as usize * self.offset_width;
        let offset = big_endian(&self.offsets[at..at + self.offset_width]);
        let mut cursor = Cursor::new(self.bytes);
        cursor.at = usize::try_from(offset)
            .ok()
            .filter(|offset| *offset < self.bytes.len())
            .ok_or_else(|| BinaryError::new(0, "an object outside the file"))?;
        self.spend(&cursor, VALUE_COST)?;
        let marker = cursor.byte()?;
        let (kind, low) = (marker >> 4, marker & 0x0f);
        let data = match (kind, low) {
            (0x0, 0x0) => Data::Null,
            (0x0, 0x8) => Data::Bool(false),
            (0x0, 0x9) => Data::Bool(true),
            (0x1, 0..=4) => self.integer(&mut cursor, 1 << low)?,
            (0x2, 2) => {
                let bits = cursor.unsigned(4)? as u32;
                Data::Float(f64::from(f32::from_bits(bits)))
            }
            (0x2, 3) => Data::Float(f64::from_bits(cursor.unsigned(8)?)),
            (0x3, 3) => self.date(f64::from_bits(cursor.unsigned(8)?)),
            (0x4, _) => {
                let count = self.count(&mut cursor, low)?;
                let bytes = cursor.take(count)?;
                self.spend(&cursor, count)?;
                Data::Binary(self.tree.intern_base64(bytes))
            }
            (0x5, _) => {
                let count = self.count(&mut cursor, low)?;
                let bytes = cursor.take(count)?;
                self.spend(&cursor, count)?;
                match std::str::from_utf8(bytes) {
                    Ok(text) => Data::Text(self.tree.intern(text)),
                    Err(_) => return Err(cursor.error("an ASCII string that is not")),
                }
            }
            (0x6, _) => {
                let count = self.count(&mut cursor, low)?;
                let bytes = cursor.take(count.saturating_mul(2))?;
                self.spend(&cursor, count.saturating_mul(3))?;
                let units = bytes
                    .chunks_exact(2)
                    .map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
                let mut lone = false;
                let text: String = char::decode_utf16(units)
                    .map(|unit| {
                        unit.unwrap_or_else(|_| {
                            lone = true;
                            char::REPLACEMENT_CHARACTER
                        })
                    })
                    .collect();
                if lone {
                    note_once(&mut self.notes, "an unpaired surrogate was replaced");
                }
                Data::Text(self.tree.intern(&text))
            }
            (0x8, _) => return self.uid(&mut cursor, u64::from(low) + 1),
            (0xa..=0xc, _) => {
                let count = self.count(&mut cursor, low)?;
                if kind != 0xa {
                    note_once(&mut self.notes, "sets became arrays");
                }
                return self.array(&mut cursor, count);
            }
            (0xd, _) => {
                let count = self.count(&mut cursor, low)?;
                return self.dictionary(&mut cursor, count);
            }
            _ => return Err(cursor.error("an unknown object type")),
        };
        Ok(self.leaf(data))
    }

    fn integer(&mut self, cursor: &mut Cursor<'_>, width: u64) -> Result<Data, BinaryError> {
        // One, two, and four bytes are unsigned; eight and sixteen signed.
        let number = if width == 16 {
            let high = cursor.unsigned(8)? as i64;
            let low = cursor.unsigned(8)?;
            (i128::from(high) << 64) | i128::from(low)
        } else if width == 8 {
            i128::from(cursor.unsigned(8)? as i64)
        } else {
            i128::from(cursor.unsigned(width)?)
        };
        Ok(match i64::try_from(number) {
            Ok(number) => Data::Integer(number),
            Err(_) => {
                note_once(
                    &mut self.notes,
                    "an integer beyond 64-bit signed became a float",
                );
                Data::Float(number as f64)
            }
        })
    }

    fn date(&mut self, seconds: f64) -> Data {
        if seconds.is_finite() && seconds.abs() < 1e12 {
            let whole = seconds.floor();
            let nanos = ((seconds - whole) * 1e9).round().min(999_999_999.0);
            if let Some(text) = time::format_utc(whole as i64 + EPOCH_2001, nanos as u32) {
                return Data::Datetime(self.tree.intern(&text));
            }
        }
        note_once(
            &mut self.notes,
            "a date outside the years 0 to 9999 became its seconds",
        );
        Data::Float(seconds)
    }

    fn uid(&mut self, cursor: &mut Cursor<'_>, width: u64) -> Result<u32, BinaryError> {
        if width > 8 {
            return Err(cursor.error("a UID too long"));
        }
        let number = cursor.unsigned(width)?;
        let Ok(number) = i64::try_from(number) else {
            return Err(cursor.error("a UID too large"));
        };
        let table = self.tree.push_table(Span::default());
        let key = self.tree.intern(UID_KEY);
        let value = self.tree.push(key, Data::Integer(number));
        self.tree.append(table, value);
        Ok(table)
    }

    fn enter(&mut self, cursor: &Cursor<'_>) -> Result<(), BinaryError> {
        self.depth
            .enter()
            .map_err(|error| cursor.error(error.message()))
    }

    fn array(&mut self, cursor: &mut Cursor<'a>, count: u64) -> Result<u32, BinaryError> {
        self.enter(cursor)?;
        let array = self.tree.push_array(Span::default());
        for reference in self.references(cursor, count)? {
            let item = self.object(reference)?;
            self.tree.append(array, item);
        }
        self.depth.leave();
        Ok(array)
    }

    fn dictionary(&mut self, cursor: &mut Cursor<'a>, count: u64) -> Result<u32, BinaryError> {
        self.enter(cursor)?;
        let table = self.tree.push_table(Span::default());
        let keys = self.references(cursor, count)?;
        let values = self.references(cursor, count)?;
        for (key, value) in keys.zip(values) {
            let key = self.object(key)?;
            let span = match self.tree.data(key) {
                Data::Text(span) => span,
                _ => {
                    note_once(&mut self.notes, "keys that are not strings became strings");
                    let text = budgeted_key(&self.tree, key, &mut self.keys)
                        .map_err(|error| cursor.error(error.message()))?;
                    self.tree.intern(&text)
                }
            };
            let value = self.object(value)?;
            self.tree.nodes[value as usize].key = span;
            self.tree.append(table, value);
        }
        self.depth.leave();
        self.tree.close_table(table);
        Ok(table)
    }
}
