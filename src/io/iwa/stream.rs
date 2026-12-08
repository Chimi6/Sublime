//! IWA chunk framing and the object stream.
//!
//! Framing: a sequence of chunks, each `[type: 1 byte][length: 3 bytes
//! little-endian]` followed by that many bytes of one raw Snappy block.
//! Only type 0 is known. The decompressed chunks concatenate into the
//! protobuf stream.
//!
//! Stream: repeated `[varint length][ArchiveInfo][payload messages]`.
//! `ArchiveInfo` (TSP): field 1 `identifier` (uint64), field 2
//! `message_infos` (repeated `MessageInfo`). `MessageInfo`: field 1
//! `type` (uint32), field 2 `version` (packed uint32), field 3 `length`
//! (uint32), field 4 `field_infos`, field 5 `object_references` (packed
//! uint64), field 6 `data_references` (packed uint64). These are the two
//! schemas the container needs; everything else is a payload.

use std::fmt;

use crate::io::protobuf::{Field, FieldReader, ProtobufError, Value, read_varint};
use crate::io::snappy::{
    SnappyError, decompress_block, decompress_block_into, uncompressed_length,
};

/// Largest decompressed stream accepted, to bound memory on corrupt input
/// (512 MiB: Snappy copies expand a chunk about twentyfold, and iWork
/// splits large documents over many streams).
const STREAM_LIMIT: usize = (crate::limits::BUDGET / 4) as usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IwaError {
    Truncated {
        offset: usize,
        what: &'static str,
    },
    UnknownChunkType {
        offset: usize,
        kind: u8,
    },
    Snappy {
        offset: usize,
        error: SnappyError,
    },
    Protobuf {
        object_offset: usize,
        error: ProtobufError,
    },
    /// An object whose payloads extend past the stream.
    ObjectTruncated {
        object_offset: usize,
    },
}

impl fmt::Display for IwaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IwaError::Truncated { offset, what } => {
                write!(formatter, "IWA {what} truncated at byte {offset}")
            }
            IwaError::UnknownChunkType { offset, kind } => write!(
                formatter,
                "IWA chunk of unknown type {kind} at byte {offset}"
            ),
            IwaError::Snappy { offset, error } => {
                write!(formatter, "IWA chunk at byte {offset}: {error}")
            }
            IwaError::Protobuf {
                object_offset,
                error,
            } => write!(formatter, "IWA object at byte {object_offset}: {error}"),
            IwaError::ObjectTruncated { object_offset } => write!(
                formatter,
                "IWA object at byte {object_offset} runs past the stream"
            ),
        }
    }
}

impl std::error::Error for IwaError {}

/// Decompresses every chunk of an `.iwa` file into one protobuf stream.
pub fn decompress_stream(iwa: &[u8]) -> Result<Vec<u8>, IwaError> {
    // Allocated once and zeroed by the allocator, at the length the
    // chunks declare (`declared_length`); a chunk past that grows it.
    let mut out = vec![0u8; declared_length(iwa)];
    let mut produced = 0usize;
    let mut offset = 0usize;
    while offset < iwa.len() {
        let block = chunk_at(iwa, offset)?;
        let remaining_limit = STREAM_LIMIT.saturating_sub(produced);
        let snappy = |error| IwaError::Snappy { offset, error };
        let (declared, _) = uncompressed_length(block).map_err(snappy)?;
        if declared > remaining_limit as u64 {
            return Err(snappy(SnappyError::TooLarge { declared }));
        }
        let end = produced + declared as usize;
        if out.len() < end {
            out.resize(end, 0);
        }
        decompress_block_into(block, &mut out[produced..end]).map_err(snappy)?;
        produced = end;
        offset += 4 + block.len();
    }
    out.truncate(produced);
    Ok(out)
}

/// The Snappy block of the chunk at `offset`.
fn chunk_at(iwa: &[u8], offset: usize) -> Result<&[u8], IwaError> {
    let header = iwa.get(offset..offset + 4).ok_or(IwaError::Truncated {
        offset,
        what: "chunk header",
    })?;
    if header[0] != 0 {
        return Err(IwaError::UnknownChunkType {
            offset,
            kind: header[0],
        });
    }
    let length =
        usize::from(header[1]) | (usize::from(header[2]) << 8) | (usize::from(header[3]) << 16);
    iwa.get(offset + 4..offset + 4 + length)
        .ok_or(IwaError::Truncated {
            offset,
            what: "chunk",
        })
}

/// What the chunks of a stream declare they decompress to, added up as
/// far as they can be believed: up to the first chunk that is malformed,
/// that would pass the stream limit, or that declares more than Snappy
/// can make of its bytes (a copy is at most 64 bytes from three), so a
/// corrupt header cannot ask for memory the file does not account for.
fn declared_length(iwa: &[u8]) -> usize {
    let mut total = 0usize;
    let mut offset = 0usize;
    while offset < iwa.len() {
        let Ok(block) = chunk_at(iwa, offset) else {
            break;
        };
        let Ok((declared, _)) = uncompressed_length(block) else {
            break;
        };
        let believable = (block.len() as u64).saturating_mul(32);
        if declared > believable || declared > (STREAM_LIMIT - total) as u64 {
            break;
        }
        total += declared as usize;
        offset += 4 + block.len();
    }
    total
}

/// One message of an object: its type id and its bytes. The header's
/// versions and data references are not kept: nothing reads them, and a
/// document can hold an object or two per table cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageInfo<'a> {
    pub message_type: u32,
    /// Empty when read by `parse_object_payloads`.
    pub object_references: Vec<u64>,
    /// The serialized message, to be read with a schema.
    pub payload: &'a [u8],
}

/// One object of the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IwaObject<'a> {
    pub identifier: u64,
    pub messages: Vec<MessageInfo<'a>>,
    /// Byte offset of the object in the decompressed stream.
    pub offset: usize,
    /// The serialized `ArchiveInfo`, for readers that decode it whole.
    pub info: &'a [u8],
}

impl IwaObject<'_> {
    /// Type of the first message, which is the object's own type.
    pub fn message_type(&self) -> Option<u32> {
        self.messages.first().map(|message| message.message_type)
    }
}

/// Splits a decompressed stream into its objects.
pub fn parse_objects(stream: &[u8]) -> Result<Vec<IwaObject<'_>>, IwaError> {
    split_objects(stream, true)
}

/// `parse_objects` without the object references, for a reader that has
/// walked them already or never does: no list is allocated per object.
pub fn parse_object_payloads(stream: &[u8]) -> Result<Vec<IwaObject<'_>>, IwaError> {
    split_objects(stream, false)
}

fn split_objects(stream: &[u8], references: bool) -> Result<Vec<IwaObject<'_>>, IwaError> {
    let mut objects = Vec::new();
    let mut lengths: Vec<usize> = Vec::new();
    let mut offset = 0usize;
    while offset < stream.len() {
        let object_offset = offset;
        let (info_length, prefix) =
            read_varint(stream, offset).map_err(|error| IwaError::Protobuf {
                object_offset,
                error,
            })?;
        offset += prefix;
        let info_end = offset.saturating_add(info_length as usize);
        let info = stream
            .get(offset..info_end)
            .ok_or(IwaError::ObjectTruncated { object_offset })?;
        offset = info_end;
        let mut identifier = 0u64;
        let mut messages = Vec::new();
        lengths.clear();
        for field in FieldReader::new(info) {
            let field = field.map_err(|error| IwaError::Protobuf {
                object_offset,
                error,
            })?;
            match (field.number, field.value) {
                (1, Value::Varint(value)) => identifier = value,
                (2, Value::Bytes(bytes)) => {
                    let parsed = parse_message_info(bytes, references);
                    let (message, length) = parsed.map_err(|error| IwaError::Protobuf {
                        object_offset,
                        error,
                    })?;
                    messages.push(message);
                    lengths.push(length);
                }
                _ => {}
            }
        }
        for (message, length) in messages.iter_mut().zip(&lengths) {
            let end = offset.saturating_add(*length);
            message.payload = stream
                .get(offset..end)
                .ok_or(IwaError::ObjectTruncated { object_offset })?;
            offset = end;
        }
        objects.push(IwaObject {
            identifier,
            messages,
            offset: object_offset,
            info,
        });
    }
    Ok(objects)
}

/// Reads the identifier and type of every object of an `.iwa` file, in
/// order, from the file's bytes as they come (`push`) and a chunk
/// decompressed at a time: neither the file nor the stream is held
/// whole, so a pass over a package for where its objects are costs a
/// chunk of memory whatever a stream's size.
#[derive(Default)]
pub struct ObjectScan {
    /// File bytes not yet read: the start of a chunk.
    carry: Vec<u8>,
    /// How many file bytes were read before `carry`.
    offset: usize,
    piece: Vec<u8>,
    /// The decompressed bytes not yet read: the start of an object.
    window: Vec<u8>,
    /// Payload bytes of the last object still to come.
    skip: usize,
    total: usize,
}

impl ObjectScan {
    /// The next bytes of the file; `each` is told every object that
    /// begins in them.
    pub fn push(&mut self, bytes: &[u8], each: &mut dyn FnMut(u64, u32)) -> Result<(), IwaError> {
        self.carry.extend_from_slice(bytes);
        let mut at = 0usize;
        while let Some(header) = self.carry.get(at..at + 4) {
            let offset = self.offset + at;
            if header[0] != 0 {
                return Err(IwaError::UnknownChunkType {
                    offset,
                    kind: header[0],
                });
            }
            let length = usize::from(header[1])
                | (usize::from(header[2]) << 8)
                | (usize::from(header[3]) << 16);
            let Some(block) = self.carry.get(at + 4..at + 4 + length) else {
                break;
            };
            self.piece.clear();
            let limit = STREAM_LIMIT.saturating_sub(self.total);
            decompress_block(block, &mut self.piece, limit)
                .map_err(|error| IwaError::Snappy { offset, error })?;
            at += 4 + length;
            self.objects(each)?;
        }
        self.carry.drain(..at);
        self.offset += at;
        Ok(())
    }

    /// The objects that begin in the chunk just decompressed.
    fn objects(&mut self, each: &mut dyn FnMut(u64, u32)) -> Result<(), IwaError> {
        let object_offset = self.total;
        self.total += self.piece.len();
        let skipped = self.skip.min(self.piece.len());
        self.skip -= skipped;
        let window = &mut self.window;
        window.extend_from_slice(&self.piece[skipped..]);
        let mut at = 0usize;
        while at < window.len() {
            // An object's header: its length, then the `ArchiveInfo`.
            let Ok((info_length, prefix)) = read_varint(window, at) else {
                if window.len() - at >= 10 {
                    return Err(IwaError::ObjectTruncated { object_offset });
                }
                break;
            };
            let info_end = (at + prefix).saturating_add(info_length as usize);
            if info_end > STREAM_LIMIT {
                return Err(IwaError::ObjectTruncated { object_offset });
            }
            let Some(info) = window.get(at + prefix..info_end) else {
                break;
            };
            let failed = |error| IwaError::Protobuf {
                object_offset,
                error,
            };
            let mut identifier = 0u64;
            let mut object_type = None;
            let mut payloads = 0usize;
            for field in FieldReader::new(info) {
                match field.map_err(failed)? {
                    Field {
                        number: 1,
                        value: Value::Varint(value),
                    } => identifier = value,
                    Field {
                        number: 2,
                        value: Value::Bytes(bytes),
                    } => {
                        let mut message_type = 0u32;
                        for field in FieldReader::new(bytes) {
                            match field.map_err(failed)? {
                                Field {
                                    number: 1,
                                    value: Value::Varint(value),
                                } => message_type = value as u32,
                                Field {
                                    number: 3,
                                    value: Value::Varint(value),
                                } => payloads = payloads.saturating_add(value as usize),
                                _ => {}
                            }
                        }
                        object_type.get_or_insert(message_type);
                    }
                    _ => {}
                }
            }
            each(identifier, object_type.unwrap_or(0));
            let held = window.len() - info_end;
            self.skip = payloads.saturating_sub(held);
            at = info_end + payloads.min(held);
        }
        window.drain(..at);
        Ok(())
    }

    /// The stream's decompressed size, once the file has ended; an
    /// error when it ended inside a chunk or an object.
    pub fn finish(self) -> Result<usize, IwaError> {
        if !self.carry.is_empty() {
            return Err(IwaError::Truncated {
                offset: self.offset,
                what: "chunk",
            });
        }
        if self.skip > 0 || !self.window.is_empty() {
            return Err(IwaError::ObjectTruncated {
                object_offset: self.total,
            });
        }
        Ok(self.total)
    }
}

/// Where one object of a decompressed stream is: what a reader that
/// decodes objects one at a time keeps of each, with no allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectSlot {
    pub identifier: u64,
    /// Type of the first message, the object's own; 0 without one.
    pub message_type: u32,
    /// The object's bytes in the stream, length prefix to last payload:
    /// `parse_objects` of this range gives the object.
    pub start: u32,
    pub end: u32,
    /// The first message's payload.
    pub payload_start: u32,
    pub payload_end: u32,
}

/// Every object of a decompressed stream, in order, as `split_objects`
/// finds them: the identifier, the first message's type, and the ranges.
pub fn object_slots(stream: &[u8], each: &mut dyn FnMut(ObjectSlot)) -> Result<(), IwaError> {
    if stream.len() > u32::MAX as usize {
        return Err(IwaError::ObjectTruncated { object_offset: 0 });
    }
    let mut offset = 0usize;
    while offset < stream.len() {
        let object_offset = offset;
        let failed = |error| IwaError::Protobuf {
            object_offset,
            error,
        };
        let (info_length, prefix) = read_varint(stream, offset).map_err(failed)?;
        offset += prefix;
        let info_end = offset.saturating_add(info_length as usize);
        let info = stream
            .get(offset..info_end)
            .ok_or(IwaError::ObjectTruncated { object_offset })?;
        offset = info_end;
        let mut slot = ObjectSlot {
            identifier: 0,
            message_type: 0,
            start: object_offset as u32,
            end: 0,
            payload_start: info_end as u32,
            payload_end: info_end as u32,
        };
        let mut first = true;
        for field in FieldReader::new(info) {
            match field.map_err(failed)? {
                Field {
                    number: 1,
                    value: Value::Varint(value),
                } => slot.identifier = value,
                Field {
                    number: 2,
                    value: Value::Bytes(bytes),
                } => {
                    let mut message_type = 0u32;
                    let mut length = 0usize;
                    for field in FieldReader::new(bytes) {
                        match field.map_err(failed)? {
                            Field {
                                number: 1,
                                value: Value::Varint(value),
                            } => message_type = value as u32,
                            Field {
                                number: 3,
                                value: Value::Varint(value),
                            } => length = value as usize,
                            _ => {}
                        }
                    }
                    offset = offset.saturating_add(length);
                    if offset > stream.len() {
                        return Err(IwaError::ObjectTruncated { object_offset });
                    }
                    if first {
                        first = false;
                        slot.message_type = message_type;
                        slot.payload_end = offset as u32;
                    }
                }
                _ => {}
            }
        }
        slot.end = offset as u32;
        each(slot);
    }
    Ok(())
}

/// Reads a `MessageInfo`, returning it with an empty payload and the
/// declared payload length; `parse_objects` attaches the data.
fn parse_message_info(
    bytes: &[u8],
    references: bool,
) -> Result<(MessageInfo<'static>, usize), ProtobufError> {
    let mut message = MessageInfo {
        message_type: 0,
        object_references: Vec::new(),
        payload: &[],
    };
    let mut length = 0usize;
    for field in FieldReader::new(bytes) {
        let field = field?;
        match (field.number, field.value) {
            (1, Value::Varint(value)) => message.message_type = value as u32,
            (3, Value::Varint(value)) => length = value as usize,
            (5, Value::Varint(value)) if references => message.object_references.push(value),
            (5, Value::Bytes(packed)) if references => {
                // Packed varints read in place; each ends at a byte
                // without the continuation bit.
                let count = packed.iter().filter(|byte| **byte < 0x80).count();
                message.object_references.reserve_exact(count);
                let mut offset = 0usize;
                while offset < packed.len() {
                    let (value, length) = read_varint(packed, offset)?;
                    message.object_references.push(value);
                    offset += length;
                }
            }
            _ => {}
        }
    }
    Ok((message, length))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_and_objects_decode() {
        // One object: ArchiveInfo { identifier 7, message_infos [{type 10000, length 3}] } then payload 08 2A 00.
        let info = [0x08, 0x07, 0x12, 0x05, 0x08, 0x90, 0x4E, 0x18, 0x03];
        let mut stream = vec![info.len() as u8];
        stream.extend_from_slice(&info);
        stream.extend_from_slice(&[0x08, 0x2A, 0x00]);
        // Wrap in a Snappy literal block and an IWA chunk.
        let mut block = vec![stream.len() as u8, ((stream.len() as u8 - 1) << 2)];
        block.extend_from_slice(&stream);
        let mut iwa = vec![0, block.len() as u8, 0, 0];
        iwa.extend_from_slice(&block);
        let decompressed = decompress_stream(&iwa).unwrap();
        assert_eq!(decompressed, stream);
        let objects = parse_objects(&decompressed).unwrap();
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].identifier, 7);
        assert_eq!(objects[0].message_type(), Some(10000));
        assert_eq!(objects[0].messages[0].payload, &[0x08, 0x2A, 0x00]);
    }

    #[test]
    fn slots_are_where_the_objects_are() {
        // Two objects; the second has two messages.
        let mut stream = Vec::new();
        let first = [0x08, 0x07, 0x12, 0x05, 0x08, 0x90, 0x4E, 0x18, 0x03];
        stream.push(first.len() as u8);
        stream.extend_from_slice(&first);
        stream.extend_from_slice(&[0x08, 0x2A, 0x00]);
        let second = [
            0x08, 0x09, 0x12, 0x04, 0x08, 0x02, 0x18, 0x01, 0x12, 0x04, 0x08, 0x03, 0x18, 0x02,
        ];
        stream.push(second.len() as u8);
        stream.extend_from_slice(&second);
        stream.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let mut slots = Vec::new();
        object_slots(&stream, &mut |slot| slots.push(slot)).unwrap();
        let objects = parse_objects(&stream).unwrap();
        assert_eq!(slots.len(), objects.len());
        for (slot, object) in slots.iter().zip(&objects) {
            assert_eq!(slot.identifier, object.identifier);
            assert_eq!(Some(slot.message_type), object.message_type());
            let payload = &stream[slot.payload_start as usize..slot.payload_end as usize];
            assert_eq!(payload, object.messages[0].payload);
            let alone = parse_objects(&stream[slot.start as usize..slot.end as usize]).unwrap();
            assert_eq!(alone.len(), 1);
            assert_eq!(alone[0].messages, object.messages);
        }
        assert_eq!(slots[1].end as usize, stream.len());
        assert!(object_slots(&[0x09, 0x08], &mut |_| {}).is_err());
        // The same objects from the file, whatever its chunks are: one,
        // or one a byte.
        let chunked = |size: usize| {
            let mut iwa = Vec::new();
            for part in stream.chunks(size) {
                let mut block = Vec::new();
                crate::io::snappy::encode_literal_block(part, &mut block);
                iwa.push(0);
                iwa.extend_from_slice(&(block.len() as u32).to_le_bytes()[..3]);
                iwa.extend_from_slice(&block);
            }
            iwa
        };
        for (size, step) in [(stream.len(), usize::MAX), (7, 5), (1, 1), (9, 64)] {
            let iwa = chunked(size);
            let mut scanned = Vec::new();
            let mut scan = ObjectScan::default();
            for bytes in iwa.chunks(step.min(iwa.len())) {
                scan.push(bytes, &mut |identifier, kind| {
                    scanned.push((identifier, kind))
                })
                .unwrap();
            }
            assert_eq!(scan.finish(), Ok(stream.len()), "chunks of {size}");
            assert_eq!(scanned, [(7, 10000), (9, 2)], "chunks of {size}");
        }
        // A file that ends inside a chunk, and a stream inside an object.
        let iwa = chunked(stream.len());
        let mut scan = ObjectScan::default();
        scan.push(&iwa[..iwa.len() - 1], &mut |_, _| {}).unwrap();
        assert!(scan.finish().is_err());
        let iwa = chunked(1);
        let mut scan = ObjectScan::default();
        scan.push(&iwa[..iwa.len() - 6], &mut |_, _| {}).unwrap();
        assert!(scan.finish().is_err());
    }

    #[test]
    fn bad_chunk_types_and_truncation_are_errors() {
        assert_eq!(
            decompress_stream(&[1, 0, 0, 0]),
            Err(IwaError::UnknownChunkType { offset: 0, kind: 1 })
        );
        assert!(matches!(
            decompress_stream(&[0, 5, 0, 0, 1]),
            Err(IwaError::Truncated { .. })
        ));
        assert!(matches!(
            parse_objects(&[0x09, 0x08]),
            Err(IwaError::ObjectTruncated { .. })
        ));
    }
}
