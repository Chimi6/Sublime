//! ISO base media file format boxes (ISO/IEC 14496-12), the structure
//! under MP4, MOV, M4A, 3GP and HEIF: reading the boxes laid in a buffer
//! and the big-endian fields inside one, and writing boxes whose sizes
//! are filled in as they close. HEIF's reader and the MP4 demuxer both
//! stand on this.

/// Why a box could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoxError(pub &'static str);

impl std::fmt::Display for BoxError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for BoxError {}

/// A box: its four-character type and its payload.
pub struct BoxRef<'a> {
    pub kind: [u8; 4],
    pub payload: &'a [u8],
}

/// The boxes laid end to end in `data`.
pub fn boxes(data: &[u8]) -> Result<Vec<BoxRef<'_>>, BoxError> {
    let mut found = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size32 = u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let kind = [data[at + 4], data[at + 5], data[at + 6], data[at + 7]];
        let (header, size) = match size32 {
            0 => (8, data.len() - at),
            1 => {
                let large = data
                    .get(at + 8..at + 16)
                    .ok_or(BoxError("a box cut short"))?;
                let large = u64::from_be_bytes(large.try_into().unwrap_or([0; 8]));
                (
                    16,
                    usize::try_from(large).map_err(|_| BoxError("a box too large"))?,
                )
            }
            size => (8, size as usize),
        };
        // `at` is inside `data`; a 64-bit size may be anything.
        if size < header || size > data.len() - at {
            return Err(BoxError("a box running past its container"));
        }
        found.push(BoxRef {
            kind,
            payload: &data[at + header..at + size],
        });
        at += size;
    }
    Ok(found)
}

/// Reads big-endian fields.
pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, at: 0 }
    }

    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8], BoxError> {
        let end = self.at.checked_add(count);
        let slice = end
            .and_then(|end| self.data.get(self.at..end))
            .ok_or(BoxError("a box field past the box's end"))?;
        self.at += count;
        Ok(slice)
    }

    pub fn u8(&mut self) -> Result<u8, BoxError> {
        Ok(self.bytes(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16, BoxError> {
        let bytes = self.bytes(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    pub fn u32(&mut self) -> Result<u32, BoxError> {
        let bytes = self.bytes(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// An unsigned number of 0, 4, or 8 bytes (`iloc`'s sizes).
    pub fn sized(&mut self, size: u8) -> Result<u64, BoxError> {
        Ok(match size {
            0 => 0,
            4 => u64::from(self.u32()?),
            8 => {
                let bytes = self.bytes(8)?;
                u64::from_be_bytes(bytes.try_into().unwrap_or([0; 8]))
            }
            _ => return Err(BoxError("an item location field of an odd size")),
        })
    }

    /// A full box's version and flags.
    pub fn full_box(&mut self) -> Result<(u8, u32), BoxError> {
        let value = self.u32()?;
        Ok(((value >> 24) as u8, value & 0x00FF_FFFF))
    }

    /// A NUL-terminated string.
    pub fn string(&mut self) -> Result<&'a str, BoxError> {
        let rest = &self.data[self.at.min(self.data.len())..];
        let end = rest
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(rest.len());
        self.at += (end + 1).min(rest.len());
        Ok(std::str::from_utf8(&rest[..end]).unwrap_or(""))
    }

    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.at.min(self.data.len())..]
    }
}

impl<'a> Reader<'a> {
    pub fn u64(&mut self) -> Result<u64, BoxError> {
        let bytes = self.bytes(8)?;
        Ok(u64::from_be_bytes(bytes.try_into().unwrap_or([0; 8])))
    }

    pub fn i32(&mut self) -> Result<i32, BoxError> {
        Ok(self.u32()? as i32)
    }

    pub fn four(&mut self) -> Result<[u8; 4], BoxError> {
        let bytes = self.bytes(4)?;
        Ok([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    /// Passes over `count` bytes.
    pub fn skip(&mut self, count: usize) -> Result<(), BoxError> {
        self.bytes(count).map(|_| ())
    }

    /// The bytes left to read.
    pub fn left(&self) -> usize {
        self.data.len().saturating_sub(self.at)
    }
}

/// The first box of type `kind` among those laid in `data`.
pub fn find<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<Option<&'a [u8]>, BoxError> {
    Ok(boxes(data)?
        .into_iter()
        .find(|found| &found.kind == kind)
        .map(|found| found.payload))
}

/// Writes boxes into a buffer: `open` starts one, `close` fills in the
/// size of the one opened last.
#[derive(Default)]
pub struct BoxWriter {
    pub bytes: Vec<u8>,
    open: Vec<usize>,
}

impl BoxWriter {
    pub fn new() -> BoxWriter {
        BoxWriter::default()
    }

    #[inline(never)]
    pub fn open(&mut self, kind: &[u8; 4]) {
        self.open.push(self.bytes.len());
        self.bytes.extend_from_slice(&[0; 4]);
        self.bytes.extend_from_slice(kind);
    }

    /// Opens a full box: a version and 24 bits of flags after the type.
    #[inline(never)]
    pub fn open_full(&mut self, kind: &[u8; 4], version: u8, flags: u32) {
        self.open(kind);
        self.u32(u32::from(version) << 24 | (flags & 0x00FF_FFFF));
    }

    /// Closes the box opened last. A box past 4 GiB does not fit this
    /// writer (it builds indexes, not media data) and is cut to the
    /// largest size, which no caller reaches: an index is bounded by the
    /// sample limit long before.
    #[inline(never)]
    pub fn close(&mut self) {
        let Some(start) = self.open.pop() else {
            return;
        };
        let size = u32::try_from(self.bytes.len() - start).unwrap_or(u32::MAX);
        self.bytes[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }

    /// A whole box of `kind` holding `payload`.
    pub fn leaf(&mut self, kind: &[u8; 4], payload: &[u8]) {
        self.open(kind);
        self.raw(payload);
        self.close();
    }

    pub fn raw(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    pub fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    pub fn u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn zeros(&mut self, count: usize) {
        self.bytes.resize(self.bytes.len() + count, 0);
    }

    pub fn finish(mut self) -> Vec<u8> {
        while !self.open.is_empty() {
            self.close();
        }
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_boxes_read_back() {
        let mut writer = BoxWriter::new();
        writer.open(b"moov");
        writer.open_full(b"mvhd", 1, 7);
        writer.u64(9);
        writer.close();
        writer.leaf(b"free", &[1, 2, 3]);
        writer.close();
        let bytes = writer.finish();
        let top = boxes(&bytes).unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(&top[0].kind, b"moov");
        let inner = boxes(top[0].payload).unwrap();
        assert_eq!(inner.len(), 2);
        let mut reader = Reader::new(inner[0].payload);
        assert_eq!(reader.full_box().unwrap(), (1, 7));
        assert_eq!(reader.u64().unwrap(), 9);
        assert_eq!(
            find(top[0].payload, b"free").unwrap(),
            Some(&[1u8, 2, 3][..])
        );
        assert_eq!(find(top[0].payload, b"trak").unwrap(), None);
    }

    #[test]
    fn a_box_past_its_container_is_refused() {
        let bytes = [0, 0, 0, 20, b'f', b'r', b'e', b'e', 0, 0];
        assert!(boxes(&bytes).is_err());
        let wraps = [
            0, 0, 0, 1, b'm', b'd', b'a', b't', 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        assert!(boxes(&wraps).is_err());
    }
}
