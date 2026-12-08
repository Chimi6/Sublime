//! Raw Snappy block decoding.

use std::fmt;

use crate::io::protobuf::read_varint;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnappyError {
    /// The block ended in the middle of a tag or its payload.
    Truncated { offset: usize },
    /// A copy reached before the start of the output.
    BadOffset { offset: usize },
    /// The declared length does not match what the tags produced.
    LengthMismatch { declared: usize, actual: usize },
    /// Longer than the caller allows.
    TooLarge { declared: u64 },
}

impl fmt::Display for SnappyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SnappyError::Truncated { offset } => {
                write!(formatter, "snappy block truncated at byte {offset}")
            }
            SnappyError::BadOffset { offset } => write!(
                formatter,
                "snappy copy at byte {offset} reaches before the output"
            ),
            SnappyError::LengthMismatch { declared, actual } => {
                write!(
                    formatter,
                    "snappy block declares {declared} bytes but holds {actual}"
                )
            }
            SnappyError::TooLarge { declared } => write!(
                formatter,
                "snappy block declares {declared} bytes, over the limit"
            ),
        }
    }
}

impl std::error::Error for SnappyError {}

/// The uncompressed length a block declares, and the bytes it takes.
pub fn uncompressed_length(block: &[u8]) -> Result<(u64, usize), SnappyError> {
    read_varint(block, 0).map_err(|_| SnappyError::Truncated { offset: 0 })
}

/// Decompresses one block, appending to `out`. `limit` caps the declared
/// length, so a corrupt header cannot ask for arbitrary memory.
pub fn decompress_block(block: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<(), SnappyError> {
    let (declared, _) = uncompressed_length(block)?;
    if declared > limit as u64 {
        return Err(SnappyError::TooLarge { declared });
    }
    let start = out.len();
    out.resize(start + declared as usize, 0);
    decompress_block_into(block, &mut out[start..])
}

/// Decompresses one block into `out`, which is as long as the block
/// declares (`uncompressed_length`): the caller has sized it, so the
/// elements are written by position, a short one as sixteen bytes at once
/// wherever sixteen fit.
pub fn decompress_block_into(block: &[u8], out: &mut [u8]) -> Result<(), SnappyError> {
    let (_, header_length) = uncompressed_length(block)?;
    let declared = out.len();
    let mut position = header_length;
    let mut produced = 0usize;
    while position < block.len() {
        let tag = block[position];
        let tag_offset = position;
        position += 1;
        if tag & 0b11 == 0 {
            let short = usize::from(tag >> 2) + 1;
            // A literal of up to sixteen bytes with sixteen to read and
            // sixteen to write: one fixed copy; what it writes past the
            // literal, the next elements write over.
            if short <= 16
                && let Some(source) = block.get(position..position + 16)
                && let Some(target) = out.get_mut(produced..produced + 16)
            {
                target.copy_from_slice(source);
                position += short;
                produced += short;
                continue;
            }
            let length = literal_length(block, tag, &mut position, tag_offset)?;
            let end = position + length;
            match out.get_mut(produced..produced + length) {
                Some(target) => target.copy_from_slice(&block[position..end]),
                None => return overflowed(block, end, produced + length, declared),
            }
            position = end;
            produced += length;
            continue;
        }
        let (offset, length) = copy_element(block, tag, &mut position, tag_offset)?;
        if offset == 0 || offset > produced {
            return Err(SnappyError::BadOffset { offset: tag_offset });
        }
        let from = produced - offset;
        let end = produced + length;
        if offset >= 16 && produced + 64 <= declared {
            // Sixteen bytes at a time, up to the 64 a copy can be: the
            // source of each piece was written before the piece is, and
            // the bytes past the copy are written over by what follows.
            let mut done = 0usize;
            while done < length {
                out.copy_within(from + done..from + done + 16, produced + done);
                done += 16;
            }
        } else if end > declared {
            return overflowed(block, position, end, declared);
        } else if offset >= length {
            out.copy_within(from..from + length, produced);
        } else {
            // An overlapping copy repeats the last `offset` bytes; each
            // piece copied makes the next up to twice as long, so a run of
            // any length takes a few bulk copies, not a byte at a time.
            let mut written = produced;
            while written < end {
                let piece = (written - from).min(end - written);
                out.copy_within(from..from + piece, written);
                written += piece;
            }
        }
        produced = end;
    }
    if produced != declared {
        return Err(SnappyError::LengthMismatch {
            declared,
            actual: produced,
        });
    }
    Ok(())
}

/// The length of a literal from its tag and, past sixty bytes, from the
/// one to four bytes after it; `position` is left at the literal's first
/// byte, and the literal is known to lie inside the block.
#[inline(always)]
fn literal_length(
    block: &[u8],
    tag: u8,
    position: &mut usize,
    tag_offset: usize,
) -> Result<usize, SnappyError> {
    let mut length = usize::from(tag >> 2) + 1;
    if length > 60 {
        let extra = length - 60;
        let mut value = 0usize;
        for index in 0..extra {
            let byte = *block
                .get(*position + index)
                .ok_or(SnappyError::Truncated { offset: tag_offset })?;
            value |= usize::from(byte) << (8 * index);
        }
        *position += extra;
        length = value + 1;
    }
    let end = position
        .checked_add(length)
        .ok_or(SnappyError::Truncated { offset: tag_offset })?;
    if end > block.len() {
        return Err(SnappyError::Truncated { offset: tag_offset });
    }
    Ok(length)
}

/// A copy's offset back and its length, from its tag and the one, two, or
/// four bytes after it.
#[inline(always)]
fn copy_element(
    block: &[u8],
    tag: u8,
    position: &mut usize,
    tag_offset: usize,
) -> Result<(usize, usize), SnappyError> {
    let truncated = SnappyError::Truncated { offset: tag_offset };
    match tag & 0b11 {
        1 => {
            let length = 4 + usize::from((tag >> 2) & 0b111);
            let high = usize::from(tag >> 5);
            let low = usize::from(*block.get(*position).ok_or(truncated)?);
            *position += 1;
            Ok(((high << 8) | low, length))
        }
        2 => {
            let length = usize::from(tag >> 2) + 1;
            let bytes = block.get(*position..*position + 2).ok_or(truncated)?;
            *position += 2;
            Ok((usize::from(bytes[0]) | (usize::from(bytes[1]) << 8), length))
        }
        _ => {
            let length = usize::from(tag >> 2) + 1;
            let bytes = block.get(*position..*position + 4).ok_or(truncated)?;
            *position += 4;
            let offset = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Ok((offset as usize, length))
        }
    }
}

/// The error of a block that produces more than it declares: its elements
/// from `position` on are read for their lengths alone, so the block
/// fails as it always has, by the first bad element or by the length it
/// would have had.
#[cold]
fn overflowed(
    block: &[u8],
    mut position: usize,
    mut produced: usize,
    declared: usize,
) -> Result<(), SnappyError> {
    while position < block.len() {
        let tag = block[position];
        let tag_offset = position;
        position += 1;
        if tag & 0b11 == 0 {
            let length = literal_length(block, tag, &mut position, tag_offset)?;
            position += length;
            produced = produced.saturating_add(length);
            continue;
        }
        let (offset, length) = copy_element(block, tag, &mut position, tag_offset)?;
        if offset == 0 || offset > produced {
            return Err(SnappyError::BadOffset { offset: tag_offset });
        }
        produced = produced.saturating_add(length);
    }
    Err(SnappyError::LengthMismatch {
        declared,
        actual: produced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(block: &[u8]) -> Result<Vec<u8>, SnappyError> {
        let mut out = Vec::new();
        decompress_block(block, &mut out, 1 << 20)?;
        Ok(out)
    }

    #[test]
    fn literals_and_copies() {
        // "abcabcabcabc": length 12, literal "abc", copy of 9 bytes from 3 back.
        let block = [12, 0x08, b'a', b'b', b'c', (5 << 2) | 1, 3];
        assert_eq!(decode(&block).unwrap(), b"abcabcabcabc");
    }

    #[test]
    fn long_literal_uses_extra_length_bytes() {
        let mut block = vec![100, (60 << 2), 99];
        block.extend(std::iter::repeat_n(b'x', 100));
        assert_eq!(decode(&block).unwrap(), vec![b'x'; 100]);
    }

    #[test]
    fn two_byte_offset_copy() {
        let mut block = vec![8, 0x0C, 1, 2, 3, 4];
        block.extend([(3 << 2) | 2, 4, 0]);
        assert_eq!(decode(&block).unwrap(), [1, 2, 3, 4, 1, 2, 3, 4]);
    }

    /// Every way an element is written (a short literal with and without
    /// room for sixteen bytes, a long one, copies near and far, overlapping
    /// and not, at the end of the output and before it) against a decoder
    /// that writes a byte at a time.
    #[test]
    fn every_element_decodes_as_byte_by_byte() {
        fn reference(block: &[u8]) -> Vec<u8> {
            let (_, mut position) = uncompressed_length(block).unwrap();
            let mut out = Vec::new();
            while position < block.len() {
                let tag = block[position];
                position += 1;
                if tag & 3 == 0 {
                    let mut length = usize::from(tag >> 2) + 1;
                    if length > 60 {
                        let extra = length - 60;
                        length = 1
                            + (0..extra)
                                .map(|index| usize::from(block[position + index]) << (8 * index))
                                .sum::<usize>();
                        position += extra;
                    }
                    out.extend_from_slice(&block[position..position + length]);
                    position += length;
                    continue;
                }
                let (offset, length) = match tag & 3 {
                    1 => {
                        position += 1;
                        let low = usize::from(block[position - 1]);
                        (
                            (usize::from(tag >> 5) << 8) | low,
                            4 + usize::from((tag >> 2) & 7),
                        )
                    }
                    _ => {
                        position += 2;
                        let offset = usize::from(block[position - 2])
                            | (usize::from(block[position - 1]) << 8);
                        (offset, usize::from(tag >> 2) + 1)
                    }
                };
                for _ in 0..length {
                    out.push(out[out.len() - offset]);
                }
            }
            out
        }
        // A deterministic mix of elements, cut at every length so each
        // kind also falls at the end of the output.
        let mut state = 0x2545_F491u32;
        let mut next = |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        let mut elements: Vec<u8> = Vec::new();
        let mut ends = Vec::new();
        let mut produced = 0usize;
        while produced < 6000 {
            let choice = next(10);
            if produced == 0 || choice < 3 {
                let length = 1 + next(if choice == 0 { 300 } else { 20 }) as usize;
                if length <= 60 {
                    elements.push(((length - 1) << 2) as u8);
                } else {
                    elements.push(61 << 2);
                    elements.extend_from_slice(&((length - 1) as u16).to_le_bytes());
                }
                elements.extend((0..length).map(|_| next(251) as u8));
                produced += length;
            } else {
                let reach = produced.min(if choice < 6 { 20 } else { 3000 });
                let offset = 1 + next(reach as u32) as usize;
                let length = 1 + next(64) as usize;
                elements.push((((length - 1) << 2) | 2) as u8);
                elements.extend_from_slice(&(offset as u16).to_le_bytes());
                produced += length;
            }
            ends.push((elements.len(), produced));
        }
        for (end, produced) in ends {
            let mut block = Vec::new();
            crate::io::protobuf::tree::write_varint(&mut block, produced as u64);
            block.extend_from_slice(&elements[..end]);
            let expected = reference(&block);
            assert_eq!(expected.len(), produced);
            assert_eq!(decode(&block).unwrap(), expected, "{end} bytes of elements");
            // One byte too few or too many declared is a length mismatch.
            for wrong in [produced - 1, produced + 1] {
                let mut block = Vec::new();
                crate::io::protobuf::tree::write_varint(&mut block, wrong as u64);
                block.extend_from_slice(&elements[..end]);
                assert_eq!(
                    decode(&block),
                    Err(SnappyError::LengthMismatch {
                        declared: wrong,
                        actual: produced
                    })
                );
            }
        }
    }

    #[test]
    fn bad_input_is_an_error() {
        assert_eq!(
            decode(&[3, 0x08, b'a']),
            Err(SnappyError::Truncated { offset: 1 })
        );
        assert_eq!(
            decode(&[4, 0x00, b'a', 1, 9]),
            Err(SnappyError::BadOffset { offset: 3 })
        );
        assert!(matches!(
            decode(&[5, 0x00, b'a']),
            Err(SnappyError::LengthMismatch { .. })
        ));
    }
}
