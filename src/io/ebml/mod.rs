//! EBML (RFC 8794): the element syntax Matroska and WebM are written in.
//! An element is an id (one to four bytes, its length marker kept), a
//! size (one to eight bytes, marker removed; all ones means "not
//! known") and a body: more elements, an integer, a float, text or
//! bytes. This module reads elements from a slice and builds them into a
//! vector; what the ids mean is `io::matroska`'s.

use crate::limits::{Depth, LimitError};

/// The size of an element that did not state one.
pub const UNKNOWN: u64 = u64::MAX;

/// The most bytes an element's header takes: a four-byte id and an
/// eight-byte size.
pub const MAX_HEADER_BYTES: usize = 12;

/// An element id at the start of `bytes`, with its length; `None` when
/// the bytes are not one (no marker in the first byte's top four bits,
/// or too few bytes).
pub fn read_id(bytes: &[u8]) -> Option<(u32, usize)> {
    let first = *bytes.first()?;
    let length = first.leading_zeros() as usize + 1;
    if length > 4 {
        return None;
    }
    let field = bytes.get(..length)?;
    let mut id = 0u32;
    for byte in field {
        id = (id << 8) | u32::from(*byte);
    }
    Some((id, length))
}

/// An element size at the start of `bytes`, with its length; `UNKNOWN`
/// when every value bit is set.
pub fn read_size(bytes: &[u8]) -> Option<(u64, usize)> {
    let first = *bytes.first()?;
    let length = first.leading_zeros() as usize + 1;
    if length > 8 {
        return None;
    }
    let field = bytes.get(..length)?;
    let mut value = u64::from(first) & (0xFF >> length);
    let mut all_ones = value == (0xFF >> length);
    for byte in &field[1..] {
        value = (value << 8) | u64::from(*byte);
        all_ones &= *byte == 0xFF;
    }
    if all_ones {
        return Some((UNKNOWN, length));
    }
    Some((value, length))
}

/// The child elements of a master element's body, in order. Reading
/// stops at the first child that does not fit the body; `damaged` then
/// says so.
pub struct Elements<'a> {
    rest: &'a [u8],
    pub damaged: bool,
}

impl<'a> Elements<'a> {
    pub fn new(body: &'a [u8]) -> Elements<'a> {
        Elements {
            rest: body,
            damaged: false,
        }
    }
}

impl<'a> Iterator for Elements<'a> {
    type Item = (u32, &'a [u8]);

    fn next(&mut self) -> Option<(u32, &'a [u8])> {
        if self.rest.is_empty() {
            return None;
        }
        let header = read_id(self.rest).and_then(|(id, id_length)| {
            let (size, size_length) = read_size(self.rest.get(id_length..)?)?;
            Some((id, size, id_length + size_length))
        });
        let Some((id, size, header_length)) = header else {
            self.damaged = true;
            self.rest = &[];
            return None;
        };
        let after = &self.rest[header_length..];
        // A child of unknown size runs to the end of its parent.
        let length = if size == UNKNOWN {
            after.len()
        } else if size > after.len() as u64 {
            self.damaged = true;
            self.rest = &[];
            return None;
        } else {
            size as usize
        };
        let (body, rest) = after.split_at(length);
        self.rest = rest;
        Some((id, body))
    }
}

/// Enters one more level of nested masters, or refuses.
pub fn enter(depth: &mut Depth) -> Result<(), LimitError> {
    if depth.level() >= crate::limits::EBML_NESTING {
        return Err(LimitError::TooDeep);
    }
    depth.enter()
}

/// An unsigned integer body (zero to eight bytes, big-endian); a longer
/// body keeps its last eight.
pub fn uint(body: &[u8]) -> u64 {
    let mut value = 0u64;
    for byte in body {
        value = (value << 8) | u64::from(*byte);
    }
    value
}

/// A signed integer body, sign-extended from its length.
pub fn int(body: &[u8]) -> i64 {
    let length = body.len().min(8);
    if length == 0 {
        return 0;
    }
    let value = uint(&body[body.len() - length..]);
    let shift = 64 - 8 * length as u32;
    ((value << shift) as i64) >> shift
}

/// A float body: four or eight bytes; anything else is zero.
pub fn float(body: &[u8]) -> f64 {
    if let Ok(bytes) = <[u8; 4]>::try_from(body) {
        return f64::from(f32::from_be_bytes(bytes));
    }
    if let Ok(bytes) = <[u8; 8]>::try_from(body) {
        return f64::from_be_bytes(bytes);
    }
    0.0
}

/// A text body: UTF-8 up to the first NUL (a writer may pad with them).
pub fn text(body: &[u8]) -> String {
    let end = body
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(body.len());
    String::from_utf8_lossy(&body[..end]).into_owned()
}

/// Appends an id as it is written: its bytes without leading zeros.
pub fn write_id(out: &mut Vec<u8>, id: u32) {
    let bytes = id.to_be_bytes();
    let skip = (id.leading_zeros() / 8).min(3) as usize;
    out.extend_from_slice(&bytes[skip..]);
}

/// The bytes the shortest size field for `size` takes.
pub fn size_length(size: u64) -> usize {
    let mut length = 1;
    // A field of n bytes holds 7n bits, less the all-ones value.
    while length < 8 && size >= (1u64 << (7 * length)) - 1 {
        length += 1;
    }
    length
}

/// Appends a size in the shortest field that holds it.
pub fn write_size(out: &mut Vec<u8>, size: u64) {
    write_size_in(out, size, size_length(size));
}

/// Appends a size in a field of `length` bytes (one to eight).
pub fn write_size_in(out: &mut Vec<u8>, size: u64, length: usize) {
    let length = length.clamp(1, 8);
    let marker = 1u64 << (7 * length);
    let field = (size & (marker - 1)) | marker;
    let bytes = field.to_be_bytes();
    out.extend_from_slice(&bytes[8 - length..]);
}

/// The eight-byte size field that says "not known".
pub const UNKNOWN_SIZE: [u8; 8] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

/// Appends an element with `body`.
pub fn element(out: &mut Vec<u8>, id: u32, body: &[u8]) {
    write_id(out, id);
    write_size(out, body.len() as u64);
    out.extend_from_slice(body);
}

/// Appends an unsigned integer element in the fewest bytes (at least
/// one).
pub fn uint_element(out: &mut Vec<u8>, id: u32, value: u64) {
    let bytes = value.to_be_bytes();
    let skip = (value.leading_zeros() / 8).min(7) as usize;
    element(out, id, &bytes[skip..]);
}

/// Appends a signed integer element in the fewest bytes.
pub fn int_element(out: &mut Vec<u8>, id: u32, value: i64) {
    let bytes = value.to_be_bytes();
    let mut skip = 0;
    while skip < 7 {
        let sign_only = (bytes[skip] == 0x00 && bytes[skip + 1] & 0x80 == 0)
            || (bytes[skip] == 0xFF && bytes[skip + 1] & 0x80 != 0);
        if !sign_only {
            break;
        }
        skip += 1;
    }
    element(out, id, &bytes[skip..]);
}

/// Appends a double-precision float element.
pub fn float_element(out: &mut Vec<u8>, id: u32, value: f64) {
    element(out, id, &value.to_be_bytes());
}

/// Appends a text element.
pub fn text_element(out: &mut Vec<u8>, id: u32, value: &str) {
    element(out, id, value.as_bytes());
}

/// The id of a Void element: bytes to pass over.
pub const VOID: u32 = 0xEC;

/// Appends a Void element taking `total` bytes in all (at least two).
pub fn void(out: &mut Vec<u8>, total: usize) {
    let total = total.max(2);
    write_id(out, VOID);
    // A one-byte size holds up to 126; a longer void takes the
    // eight-byte field.
    if total - 2 < 127 {
        write_size_in(out, (total - 2) as u64, 1);
        out.resize(out.len() + total - 2, 0);
    } else {
        let body = total.saturating_sub(9);
        write_size_in(out, body as u64, 8);
        out.resize(out.len() + body, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_sizes_read_as_written() {
        for id in [0xECu32, 0x4286, 0x2AD7B1, 0x1A45DFA3] {
            let mut out = Vec::new();
            write_id(&mut out, id);
            assert_eq!(read_id(&out), Some((id, out.len())));
        }
        for size in [0u64, 1, 126, 127, 16_382, 16_383, 1 << 30, (1 << 56) - 2] {
            let mut out = Vec::new();
            write_size(&mut out, size);
            assert_eq!(read_size(&out), Some((size, out.len())), "{size}");
        }
        assert_eq!(read_size(&[0xFF]), Some((UNKNOWN, 1)));
        assert_eq!(read_size(&UNKNOWN_SIZE), Some((UNKNOWN, 8)));
        assert_eq!(read_size(&[0x00, 0x80]), None);
        assert_eq!(read_id(&[0x08, 1, 2, 3, 4]), None);
        assert_eq!(read_id(&[0x1A, 0x45]), None);
    }

    #[test]
    fn numbers_read_as_written() {
        let mut out = Vec::new();
        uint_element(&mut out, 0xD7, 0);
        uint_element(&mut out, 0xD7, 300);
        int_element(&mut out, 0xFB, -1);
        int_element(&mut out, 0xFB, -129);
        int_element(&mut out, 0xFB, 128);
        float_element(&mut out, 0x4489, 1.5);
        text_element(&mut out, 0x86, "A_OPUS");
        let mut elements = Elements::new(&out);
        assert_eq!(elements.next().map(|(_, body)| uint(body)), Some(0));
        assert_eq!(elements.next().map(|(_, body)| uint(body)), Some(300));
        assert_eq!(
            elements.next().map(|(_, body)| (body.len(), int(body))),
            Some((1, -1))
        );
        assert_eq!(
            elements.next().map(|(_, body)| (body.len(), int(body))),
            Some((2, -129))
        );
        assert_eq!(
            elements.next().map(|(_, body)| (body.len(), int(body))),
            Some((2, 128))
        );
        assert_eq!(elements.next().map(|(_, body)| float(body)), Some(1.5));
        assert_eq!(
            elements.next().map(|(_, body)| text(body)),
            Some("A_OPUS".to_string())
        );
        assert!(elements.next().is_none());
        assert!(!elements.damaged);
    }

    #[test]
    fn a_child_past_its_parent_is_damage() {
        let mut elements = Elements::new(&[0xD7, 0x85, 1, 2]);
        assert!(elements.next().is_none());
        assert!(elements.damaged);
    }

    #[test]
    fn voids_take_the_bytes_asked() {
        for total in [2usize, 3, 21, 128, 129, 5000] {
            let mut out = Vec::new();
            void(&mut out, total);
            assert_eq!(out.len(), total.max(2), "{total}");
            let mut elements = Elements::new(&out);
            assert_eq!(elements.next().map(|(id, _)| id), Some(VOID));
            assert!(elements.next().is_none());
            assert!(!elements.damaged);
        }
    }
}
