//! A record: a row's values as SQLite packs them, a header of serial types
//! (what each value is and how long) and then the values themselves.

use std::borrow::Cow;

use super::SqliteError;
use super::pager::Encoding;

/// One value of a row, borrowed from the row where it can be.
#[derive(Debug, Clone, PartialEq)]
pub enum Value<'a> {
    Null,
    Integer(i64),
    /// Never NaN, which SQLite reads as NULL; infinities are values.
    Real(f64),
    Text(Cow<'a, str>),
    /// Text with bytes that are none in the database's encoding, each run
    /// of them replaced by U+FFFD.
    DamagedText(String),
    Blob(&'a [u8]),
    /// The row is older than its column, and the column's default is an
    /// expression this reader does not work out.
    Unknown,
}

/// A variable-length integer: seven bits a byte, high first, the ninth
/// byte whole. The value and how many bytes it took.
pub fn varint(bytes: &[u8]) -> Option<(u64, usize)> {
    let first = *bytes.first()?;
    if first < 0x80 {
        return Some((u64::from(first), 1));
    }
    let mut value = 0u64;
    for (index, byte) in bytes.iter().take(9).enumerate() {
        if index == 8 {
            return Some(((value << 8) | u64::from(*byte), 9));
        }
        value = (value << 7) | u64::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}

/// Where a value of a record is: its serial type and its first byte.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    serial: u64,
    at: usize,
}

/// The bytes a value of a serial type takes; `None` for the two types no
/// file holds.
fn length(serial: u64) -> Option<u64> {
    Some(match serial {
        0 | 8 | 9 => 0,
        1..=4 => serial,
        5 => 6,
        6 | 7 => 8,
        10 | 11 => return None,
        _ => (serial - 12) / 2,
    })
}

/// Finds the values of `payload`, each checked to lie within it.
pub fn fields(payload: &[u8], into: &mut Vec<Field>, page: u32) -> Result<(), SqliteError> {
    let damaged = |message| SqliteError::malformed(page, message);
    into.clear();
    let (header, mut at) = varint(payload).ok_or(damaged("holds an empty record"))?;
    let header = usize::try_from(header)
        .ok()
        .filter(|header| *header >= at)
        .and_then(|header| payload.get(..header))
        .ok_or(damaged("holds a record whose header is longer than it"))?;
    let mut start = header.len();
    while at < header.len() {
        let (serial, width) =
            varint(&header[at..]).ok_or(damaged("holds a record with a cut header"))?;
        at += width;
        let length = length(serial).ok_or(damaged("holds a value of no known type"))?;
        into.push(Field { serial, at: start });
        start = usize::try_from(length)
            .ok()
            .and_then(|length| start.checked_add(length))
            .filter(|end| *end <= payload.len())
            .ok_or(damaged("holds a value longer than its record"))?;
    }
    Ok(())
}

impl Field {
    pub fn value<'a>(&self, payload: &'a [u8], encoding: Encoding) -> Value<'a> {
        let length = length(self.serial).unwrap_or(0) as usize;
        let bytes = payload
            .get(self.at..)
            .and_then(|rest| rest.get(..length))
            .unwrap_or(&[]);
        match self.serial {
            0 | 10 | 11 => Value::Null,
            1..=6 => Value::Integer(signed(bytes)),
            7 => {
                let number = f64::from_bits(signed(bytes) as u64);
                if number.is_nan() {
                    Value::Null
                } else {
                    Value::Real(number)
                }
            }
            8 => Value::Integer(0),
            9 => Value::Integer(1),
            serial if serial % 2 == 0 => Value::Blob(bytes),
            _ => text(bytes, encoding),
        }
    }
}

/// A big-endian integer in two's complement, of at most eight bytes.
fn signed(bytes: &[u8]) -> i64 {
    let start = match bytes.first() {
        Some(first) if first & 0x80 != 0 => -1,
        _ => 0,
    };
    bytes
        .iter()
        .fold(start, |value, byte| (value << 8) | i64::from(*byte))
}

fn text(bytes: &[u8], encoding: Encoding) -> Value<'_> {
    if encoding == Encoding::Utf8 {
        return match String::from_utf8_lossy(bytes) {
            Cow::Borrowed(text) => Value::Text(Cow::Borrowed(text)),
            Cow::Owned(text) => Value::DamagedText(text),
        };
    }
    let units = bytes.chunks_exact(2).map(|pair| {
        let pair = [pair[0], pair[1]];
        if encoding == Encoding::Utf16Le {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    });
    let mut damaged = bytes.len() % 2 != 0;
    let mut text = String::with_capacity(bytes.len() / 2);
    for character in char::decode_utf16(units) {
        text.push(character.unwrap_or_else(|_| {
            damaged = true;
            char::REPLACEMENT_CHARACTER
        }));
    }
    if damaged {
        Value::DamagedText(text)
    } else {
        Value::Text(Cow::Owned(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_of_every_length() {
        assert_eq!(varint(&[0x7F]), Some((127, 1)));
        assert_eq!(varint(&[0x81, 0x00]), Some((128, 2)));
        assert_eq!(varint(&[0xFF; 9]), Some((u64::MAX, 9)));
        assert_eq!(varint(&[0xFF; 8]), None);
        assert_eq!(varint(&[]), None);
    }

    #[test]
    fn a_record_of_every_type() {
        let payload = [
            &[13u8, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 16, 17][..],
            &[0xFF],
            &[0x01, 0x00],
            &[0x80, 0x00, 0x00],
            &[0x7F, 0xFF, 0xFF, 0xFF],
            &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE],
            &i64::MIN.to_be_bytes(),
            &1.5f64.to_bits().to_be_bytes(),
            &[1, 2],
            b"hi",
        ]
        .concat();
        let mut found = Vec::new();
        fields(&payload, &mut found, 1).unwrap();
        let values: Vec<Value<'_>> = found
            .iter()
            .map(|field| field.value(&payload, Encoding::Utf8))
            .collect();
        assert_eq!(
            values,
            vec![
                Value::Null,
                Value::Integer(-1),
                Value::Integer(256),
                Value::Integer(-8_388_608),
                Value::Integer(2_147_483_647),
                Value::Integer(-2),
                Value::Integer(i64::MIN),
                Value::Real(1.5),
                Value::Integer(0),
                Value::Integer(1),
                Value::Blob(&[1, 2]),
                Value::Text("hi".into()),
            ]
        );
        for length in 0..payload.len() {
            assert!(fields(&payload[..length], &mut found, 1).is_err());
        }
    }

    #[test]
    fn records_that_lie_are_refused() {
        let mut found = Vec::new();
        // A type no file holds, a text of 2^60 bytes, a header past the end.
        assert!(fields(&[2, 10], &mut found, 1).is_err());
        let long = [10, 0x9F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        assert!(fields(&long, &mut found, 1).is_err());
        assert!(fields(&[9, 1], &mut found, 1).is_err());
        assert!(fields(&[0], &mut found, 1).is_err());
    }

    #[test]
    fn damaged_text_says_so() {
        assert_eq!(
            text(b"a\xFFb", Encoding::Utf8),
            Value::DamagedText("a\u{FFFD}b".to_string())
        );
        assert_eq!(
            text(&[0x3D, 0xD8, 0x00, 0xDE], Encoding::Utf16Le),
            Value::Text("\u{1F600}".into())
        );
        assert_eq!(
            text(&[0xD8, 0x3D], Encoding::Utf16Be),
            Value::DamagedText("\u{FFFD}".to_string())
        );
    }
}
