//! Ogg pages (RFC 3533): the 27-byte header, the segment table, the
//! checksum, and a builder that laces packets into pages.

use std::io::{self, Write};

use crate::io::tables::table;

/// The four bytes every page starts with.
pub const CAPTURE: &[u8; 4] = b"OggS";

/// A page's header without its segment table.
pub const HEADER_BYTES: usize = 27;

/// The most bytes a page takes: header, 255 segments of 255 bytes.
pub const MAX_PAGE_BYTES: usize = HEADER_BYTES + 255 + 255 * 255;

/// The page's first packet continues one from the page before.
pub const CONTINUED: u8 = 1;
/// The first page of a logical stream.
pub const BEGINNING: u8 = 2;
/// The last page of a logical stream.
pub const END: u8 = 4;

/// The granule position of a page on which no packet ends.
pub const NO_GRANULE: u64 = u64::MAX;

const fn crc_tables() -> [[u32; 256]; 8] {
    let mut tables = [[0u32; 256]; 8];
    let mut index = 0;
    while index < 256 {
        let mut crc = (index as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
            bit += 1;
        }
        tables[0][index] = crc;
        index += 1;
    }
    let mut table = 1;
    while table < 8 {
        let mut index = 0;
        while index < 256 {
            let before = tables[table - 1][index];
            tables[table][index] = (before << 8) ^ tables[0][(before >> 24) as usize];
            index += 1;
        }
        table += 1;
    }
    tables
}

table! {
    /// The checksum's tables, for eight bytes a step.
    fn tables() -> [[u32; 256]; 8] = crc_tables();
}

/// Ogg's checksum (the polynomial 0x04C11DB7, no reflection, zero at
/// the start and the end) of `bytes`, continuing from `crc`.
pub fn crc_update(mut crc: u32, bytes: &[u8]) -> u32 {
    let tables = tables();
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let head = crc ^ u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        crc = tables[7][(head >> 24) as usize]
            ^ tables[6][((head >> 16) & 0xFF) as usize]
            ^ tables[5][((head >> 8) & 0xFF) as usize]
            ^ tables[4][(head & 0xFF) as usize]
            ^ tables[3][usize::from(chunk[4])]
            ^ tables[2][usize::from(chunk[5])]
            ^ tables[1][usize::from(chunk[6])]
            ^ tables[0][usize::from(chunk[7])];
    }
    for byte in chunks.remainder() {
        crc = (crc << 8) ^ tables[0][((crc >> 24) as u8 ^ byte) as usize];
    }
    crc
}

/// The checksum of a whole page, its checksum field read as zero.
pub fn page_crc(page: &[u8]) -> u32 {
    if page.len() < HEADER_BYTES {
        return 0;
    }
    let crc = crc_update(0, &page[..22]);
    let crc = crc_update(crc, &[0; 4]);
    crc_update(crc, &page[26..])
}

/// The fields of a page header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageHeader {
    pub flags: u8,
    pub granule: u64,
    pub serial: u32,
    pub sequence: u32,
    pub checksum: u32,
    pub segments: usize,
}

/// Parses the 27 bytes at the start of `bytes`; `None` when they are
/// not a page header of version 0.
pub fn parse_header(bytes: &[u8]) -> Option<PageHeader> {
    let header = bytes.get(..HEADER_BYTES)?;
    if &header[..4] != CAPTURE || header[4] != 0 {
        return None;
    }
    Some(PageHeader {
        flags: header[5],
        granule: u64::from_le_bytes(header[6..14].try_into().ok()?),
        serial: u32::from_le_bytes(header[14..18].try_into().ok()?),
        sequence: u32::from_le_bytes(header[18..22].try_into().ok()?),
        checksum: u32::from_le_bytes(header[22..26].try_into().ok()?),
        segments: usize::from(header[26]),
    })
}

/// Laces one logical stream's packets into pages.
pub struct PageWriter {
    serial: u32,
    sequence: u32,
    /// The lacing values of the page being built.
    segments: Vec<u8>,
    body: Vec<u8>,
    /// The page being built starts inside a packet.
    continued: bool,
    /// The granule position of the last packet ending on this page.
    granule: u64,
    beginning: bool,
    scratch: Vec<u8>,
}

impl PageWriter {
    pub fn new(serial: u32) -> PageWriter {
        PageWriter {
            serial,
            sequence: 0,
            segments: Vec::with_capacity(255),
            body: Vec::with_capacity(MAX_PAGE_BYTES),
            continued: false,
            granule: NO_GRANULE,
            beginning: true,
            scratch: Vec::with_capacity(MAX_PAGE_BYTES),
        }
    }

    /// Whether nothing is waiting to be written.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// The bytes of packets waiting in the page being built.
    pub fn held_bytes(&self) -> usize {
        self.body.len()
    }

    /// The lacing values free in the page being built.
    pub fn free_segments(&self) -> usize {
        255 - self.segments.len()
    }

    /// Adds a packet that ends at `granule`, writing each page it fills.
    pub fn packet(&mut self, output: &mut dyn Write, data: &[u8], granule: u64) -> io::Result<()> {
        let mut rest = data;
        loop {
            if self.segments.len() == 255 {
                self.flush(output, false)?;
            }
            if rest.len() >= 255 {
                self.segments.push(255);
                self.body.extend_from_slice(&rest[..255]);
                rest = &rest[255..];
                if self.segments.len() == 255 {
                    // The page is full inside the packet: the next
                    // page continues it.
                    self.flush(output, false)?;
                    self.continued = true;
                }
                continue;
            }
            self.segments.push(rest.len() as u8);
            self.body.extend_from_slice(rest);
            self.granule = granule;
            return Ok(());
        }
    }

    /// Writes the page being built, if it holds anything; `end` marks
    /// it the stream's last.
    pub fn flush(&mut self, output: &mut dyn Write, end: bool) -> io::Result<()> {
        if self.segments.is_empty() && !end {
            return Ok(());
        }
        let mut flags = 0;
        if self.continued {
            flags |= CONTINUED;
        }
        if self.beginning {
            flags |= BEGINNING;
        }
        if end {
            flags |= END;
        }
        let page = &mut self.scratch;
        page.clear();
        page.extend_from_slice(CAPTURE);
        page.push(0);
        page.push(flags);
        page.extend_from_slice(&self.granule.to_le_bytes());
        page.extend_from_slice(&self.serial.to_le_bytes());
        page.extend_from_slice(&self.sequence.to_le_bytes());
        page.extend_from_slice(&[0; 4]);
        page.push(self.segments.len() as u8);
        page.extend_from_slice(&self.segments);
        page.extend_from_slice(&self.body);
        let crc = page_crc(page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        output.write_all(page)?;
        self.sequence = self.sequence.wrapping_add(1);
        self.segments.clear();
        self.body.clear();
        self.continued = false;
        self.beginning = false;
        self.granule = NO_GRANULE;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_oggs() {
        // The first page of a stream from the reference encoder.
        let mut page = Vec::new();
        page.extend_from_slice(b"OggS\0\x02");
        page.extend_from_slice(&0u64.to_le_bytes());
        page.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes());
        page.extend_from_slice(&[0; 4]);
        page.extend_from_slice(&[1, 3]);
        page.extend_from_slice(b"abc");
        // Bit by bit, the definition.
        let mut expected = 0u32;
        for byte in &page {
            expected ^= u32::from(*byte) << 24;
            for _ in 0..8 {
                expected = if expected & 0x8000_0000 != 0 {
                    (expected << 1) ^ 0x04C1_1DB7
                } else {
                    expected << 1
                };
            }
        }
        assert_eq!(page_crc(&page), expected);
        assert_eq!(crc_update(0, b"123456789"), 0x89A1_897F);
    }

    #[test]
    fn packets_lace_across_pages() {
        let mut out = Vec::new();
        let mut writer = PageWriter::new(7);
        writer.packet(&mut out, &[1; 10], 10).unwrap();
        writer.packet(&mut out, &[2; 255], 20).unwrap();
        // 70,000 bytes: 274 full segments and one of 130.
        writer.packet(&mut out, &[3; 70_000], 30).unwrap();
        writer.flush(&mut out, true).unwrap();
        let first = parse_header(&out).unwrap();
        assert_eq!(first.flags, BEGINNING);
        assert_eq!(first.segments, 255);
        assert_eq!(first.granule, 20);
        assert_eq!(&out[27..31], &[10, 255, 0, 255]);
        let second_at = 27 + 255 + 10 + 255 + 252 * 255;
        let second = parse_header(&out[second_at..]).unwrap();
        assert_eq!(second.flags, CONTINUED | END);
        assert_eq!(second.granule, 30);
        assert_eq!(second.sequence, 1);
        assert_eq!(second.segments, 23);
        assert_eq!(page_crc(&out[..second_at]), first.checksum);
        assert_eq!(page_crc(&out[second_at..]), second.checksum);
    }
}
