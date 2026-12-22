//! What the binary data readers (MessagePack, CBOR, binary plist) share: a
//! bounds-checked cursor, their errors, and how a value that is not a
//! string becomes a table key.

use crate::io::json::from_tree::compact_text;
use crate::value::{Data, Tree, push_float};

/// Why a binary document was refused, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryError {
    pub offset: usize,
    pub message: String,
}

impl BinaryError {
    pub fn new(offset: usize, message: impl Into<String>) -> BinaryError {
        BinaryError {
            offset,
            message: message.into(),
        }
    }
}

pub struct Cursor<'a> {
    pub bytes: &'a [u8],
    pub at: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8]) -> Cursor<'a> {
        Cursor { bytes, at: 0 }
    }

    pub fn error(&self, message: impl Into<String>) -> BinaryError {
        BinaryError::new(self.at, message)
    }

    /// The next `count` bytes; a length from the file is checked against
    /// what the file holds before anything is sized by it.
    pub fn take(&mut self, count: u64) -> Result<&'a [u8], BinaryError> {
        let end = usize::try_from(count)
            .ok()
            .and_then(|count| self.at.checked_add(count))
            .filter(|end| *end <= self.bytes.len());
        let Some(end) = end else {
            return Err(self.error("the file ends inside a value"));
        };
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    pub fn byte(&mut self) -> Result<u8, BinaryError> {
        Ok(self.take(1)?[0])
    }

    /// A big-endian unsigned integer of `width` bytes, at most eight.
    pub fn unsigned(&mut self, width: u64) -> Result<u64, BinaryError> {
        Ok(big_endian(self.take(width.min(8))?))
    }

    pub fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }
}

pub fn big_endian(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |number, byte| (number << 8) | u64::from(*byte))
}

/// The key `node` makes: a string as it is, anything else as its JSON
/// text.
pub fn key_text(tree: &Tree, node: u32) -> String {
    match tree.data(node) {
        Data::Text(span) | Data::Datetime(span) | Data::Binary(span) => tree.str(span).to_string(),
        Data::Float(number) => {
            let mut text = String::new();
            if number.is_finite() {
                push_float(&mut text, number);
            } else {
                text = number.to_string();
            }
            text
        }
        _ => compact_text(tree, node),
    }
}
