//! Program-specific information: sections put back together from the
//! packets of a table's PID, their CRC, and the two tables read here: the
//! program association table (which PID holds each program's map) and
//! the program map (which PIDs hold its streams, and what they carry).

/// The most bytes a section takes: a 12-bit length after three bytes,
/// which may say 4093. The tables read here stop at 1024; private
/// sections reach this.
const MAX_SECTION_BYTES: usize = 3 + 4093;

/// The bytes before a table's entries, and of the CRC after them.
const SECTION_HEADER_BYTES: usize = 8;
const CRC_BYTES: usize = 4;

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = (index as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 0x8000_0000 != 0 {
                (value << 1) ^ 0x04C1_1DB7
            } else {
                value << 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
}

const CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32/MPEG-2: zero over a whole section that is intact.
pub(super) fn crc32(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0xFFFF_FFFF, |crc, &byte| {
        (crc << 8) ^ CRC_TABLE[usize::from((crc >> 24) as u8 ^ byte)]
    })
}

/// Whether `section` is long enough for a table's header, has the long
/// syntax, and passes its CRC.
pub(super) fn verified(section: &[u8]) -> bool {
    let long_syntax = section.get(1).is_some_and(|byte| byte & 0x80 != 0);
    long_syntax && section.len() >= SECTION_HEADER_BYTES + CRC_BYTES && crc32(section) == 0
}

/// Puts the sections of one PID back together.
#[derive(Debug, Default)]
pub(super) struct Sections {
    buffer: Vec<u8>,
    /// Whether a section start has been seen, so the bytes that come
    /// belong to a section.
    active: bool,
}

impl Sections {
    /// Forgets a section in progress: packets were lost.
    pub(super) fn reset(&mut self) {
        self.buffer.clear();
        self.active = false;
    }

    /// Takes one packet's payload; every section it completes is added
    /// to `completed`, header and CRC included.
    pub(super) fn feed(&mut self, payload: &[u8], unit_start: bool, completed: &mut Vec<Vec<u8>>) {
        if !unit_start {
            self.append(payload, completed);
            return;
        }
        // A pointer field says where the first new section starts; what
        // is before it ends the section in progress.
        let Some((&pointer, after)) = payload.split_first() else {
            return;
        };
        let pointer = usize::from(pointer);
        if pointer > after.len() {
            self.reset();
            return;
        }
        let (tail, fresh) = after.split_at(pointer);
        self.append(tail, completed);
        self.reset();
        self.active = true;
        self.append(fresh, completed);
    }

    fn append(&mut self, bytes: &[u8], completed: &mut Vec<Vec<u8>>) {
        let mut rest = bytes;
        while self.active && !rest.is_empty() {
            // Stuffing fills a packet after its last section.
            if self.buffer.is_empty() && rest.first() == Some(&0xFF) {
                self.active = false;
                break;
            }
            let wanted = match self.total() {
                Some(total) => total.saturating_sub(self.buffer.len()),
                None => 3 - self.buffer.len(),
            };
            let taken = wanted.min(rest.len());
            let (now, later) = rest.split_at(taken);
            self.buffer.extend_from_slice(now);
            rest = later;
            match self.total() {
                Some(total) if total > MAX_SECTION_BYTES => self.reset(),
                Some(total) if self.buffer.len() >= total => {
                    completed.push(std::mem::take(&mut self.buffer));
                }
                _ => {}
            }
        }
    }

    /// The bytes of the section in progress, once its length field is
    /// held.
    fn total(&self) -> Option<usize> {
        let high = usize::from(*self.buffer.get(1)? & 0x0F);
        let low = usize::from(*self.buffer.get(2)?);
        Some(3 + ((high << 8) | low))
    }
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([pair[0], pair[1]]))
}

/// The programs of a program association section and the PID of each
/// one's map. The network PID (program zero) is not a program.
pub(super) fn parse_association(section: &[u8]) -> Vec<(u16, u16)> {
    let end = section.len().saturating_sub(CRC_BYTES);
    let entries = section.get(SECTION_HEADER_BYTES..end).unwrap_or(&[]);
    entries
        .chunks_exact(4)
        .map(|entry| {
            let program = u16::from_be_bytes([entry[0], entry[1]]);
            let pid = u16::from_be_bytes([entry[2], entry[3]]) & 0x1FFF;
            (program, pid)
        })
        .filter(|(program, _)| *program != 0)
        .collect()
}

/// One stream a program map declares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Declared {
    pub(super) pid: u16,
    pub(super) stream_type: u8,
    /// The ISO 639 language descriptor's code; empty without one.
    pub(super) language: String,
    /// The tags of the stream's descriptors, which say what a private
    /// stream (type 6) carries.
    pub(super) descriptors: Vec<u8>,
    /// The registration descriptor's format identifier.
    pub(super) registration: Option<[u8; 4]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct ProgramMap {
    pub(super) program: u16,
    /// The PID whose packets carry the program clock reference.
    pub(super) clock_pid: u16,
    pub(super) streams: Vec<Declared>,
}

pub(super) const TABLE_ASSOCIATION: u8 = 0;
pub(super) const TABLE_PROGRAM_MAP: u8 = 2;
const DESCRIPTOR_REGISTRATION: u8 = 0x05;
const DESCRIPTOR_LANGUAGE: u8 = 0x0A;

/// A program map section; `None` when it is some other table or is cut
/// short of its fixed fields.
pub(super) fn parse_map(section: &[u8]) -> Option<ProgramMap> {
    if section.first() != Some(&TABLE_PROGRAM_MAP) {
        return None;
    }
    let end = section.len().checked_sub(CRC_BYTES)?;
    let mut map = ProgramMap {
        program: be16(section, 3)?,
        clock_pid: be16(section, 8)? & 0x1FFF,
        streams: Vec::new(),
    };
    let program_info = usize::from(be16(section, 10)? & 0x0FFF);
    let mut position = 12 + program_info;
    // Each entry: the type, the PID, and its descriptors' length.
    while position + 5 <= end {
        let stream_type = *section.get(position)?;
        let pid = be16(section, position + 1)? & 0x1FFF;
        let info = usize::from(be16(section, position + 3)? & 0x0FFF);
        let start = position + 5;
        if start + info > end {
            break;
        }
        let descriptors = section.get(start..start + info)?;
        let mut declared = Declared {
            pid,
            stream_type,
            ..Declared::default()
        };
        read_descriptors(descriptors, &mut declared);
        map.streams.push(declared);
        position = start + info;
    }
    Some(map)
}

fn read_descriptors(mut descriptors: &[u8], declared: &mut Declared) {
    while let [tag, length, rest @ ..] = descriptors {
        let length = usize::from(*length);
        let Some(body) = rest.get(..length) else {
            break;
        };
        declared.descriptors.push(*tag);
        match *tag {
            DESCRIPTOR_LANGUAGE => {
                let code = body.get(..3).unwrap_or(&[]);
                if code.len() == 3 && code.iter().all(u8::is_ascii_alphabetic) {
                    declared.language = code
                        .iter()
                        .map(|byte| char::from(byte.to_ascii_lowercase()))
                        .collect();
                }
            }
            DESCRIPTOR_REGISTRATION => {
                declared.registration = body
                    .get(..4)
                    .and_then(|identifier| identifier.try_into().ok());
            }
            _ => {}
        }
        descriptors = rest.get(length..).unwrap_or(&[]);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A section of `table` with `body` after the eight header bytes
    /// and a right CRC after it.
    pub(in crate::io::mpegts) fn section(table: u8, identifier: u16, body: &[u8]) -> Vec<u8> {
        let length = 5 + body.len() + CRC_BYTES;
        let mut bytes = vec![table, 0xB0 | (length >> 8) as u8, length as u8];
        bytes.extend_from_slice(&identifier.to_be_bytes());
        bytes.extend_from_slice(&[0xC1, 0, 0]);
        bytes.extend_from_slice(body);
        let crc = crc32(&bytes);
        bytes.extend_from_slice(&crc.to_be_bytes());
        bytes
    }

    #[test]
    fn the_crc_is_the_mpeg_2_one() {
        assert_eq!(crc32(b"123456789"), 0x0376_E6E7);
        let whole = section(0, 1, &[0, 1, 0xE1, 0]);
        assert!(verified(&whole));
        let mut damaged = whole.clone();
        damaged[9] ^= 1;
        assert!(!verified(&damaged));
        assert!(!verified(&whole[..7]));
    }

    #[test]
    fn an_association_lists_programs_and_skips_the_network_pid() {
        let whole = section(0, 1, &[0, 0, 0xE0, 0x10, 0, 1, 0xF0, 0, 0, 2, 0xE1, 0x23]);
        assert_eq!(parse_association(&whole), [(1, 0x1000), (2, 0x123)]);
        assert!(parse_association(&whole[..5]).is_empty());
    }

    #[test]
    fn a_map_lists_streams_with_language_and_descriptors() {
        let mut body = vec![0xE1, 0x00, 0xF0, 2, 0xFF, 0];
        body.extend_from_slice(&[0x1B, 0xE1, 0x00, 0xF0, 0]);
        body.extend_from_slice(&[0x0F, 0xE1, 0x01, 0xF0, 6, 0x0A, 4, b'E', b'n', b'g', 0]);
        body.extend_from_slice(&[0x06, 0xE1, 0x02, 0xF0, 8, 0x6A, 0]);
        body.extend_from_slice(&[0x05, 4, b'A', b'C', b'-', b'3']);
        let map = parse_map(&section(2, 7, &body)).unwrap();
        assert_eq!(
            (map.program, map.clock_pid, map.streams.len()),
            (7, 0x100, 3)
        );
        assert_eq!(
            (map.streams[0].pid, map.streams[0].stream_type),
            (0x100, 0x1B)
        );
        assert_eq!(map.streams[1].language, "eng");
        assert_eq!(map.streams[2].descriptors, [0x6A, 0x05]);
        assert_eq!(map.streams[2].registration, Some(*b"AC-3"));
        assert_eq!(parse_map(&section(0, 7, &body)), None);
    }

    #[test]
    fn a_map_whose_lengths_lie_keeps_what_fits() {
        // The second stream's descriptors claim to pass the section.
        let mut body = vec![0xE1, 0x00, 0xF0, 0];
        body.extend_from_slice(&[0x1B, 0xE1, 0x00, 0xF0, 0]);
        body.extend_from_slice(&[0x0F, 0xE1, 0x01, 0xFF, 0xFF, 0x0A]);
        let map = parse_map(&section(2, 1, &body)).unwrap();
        assert_eq!(map.streams.len(), 1);
        // Program descriptors that claim to pass the section leave none.
        let lying = section(2, 1, &[0xE1, 0x00, 0xFF, 0xFF, 0x1B, 0xE1, 0, 0xF0, 0]);
        assert!(parse_map(&lying).unwrap().streams.is_empty());
        // A descriptor longer than its loop ends the loop.
        let mut declared = Declared::default();
        read_descriptors(&[0x0A, 200, b'e', b'n', b'g'], &mut declared);
        assert_eq!(declared.language, "");
    }

    #[test]
    fn sections_are_put_together_across_packets() {
        let first = section(2, 1, &[7; 200]);
        let second = section(2, 2, &[9; 10]);
        let mut sections = Sections::default();
        let mut completed = Vec::new();
        // Bytes before any section start are not a section.
        sections.feed(&[1, 2, 3], false, &mut completed);
        let mut opening = vec![0];
        opening.extend_from_slice(&first[..150]);
        sections.feed(&opening, true, &mut completed);
        assert!(completed.is_empty());
        // The pointer field passes over the first section's end; the
        // second section follows it in the same packet, then stuffing.
        let tail = &first[150..];
        let mut closing = vec![tail.len() as u8];
        closing.extend_from_slice(tail);
        closing.extend_from_slice(&second);
        closing.extend_from_slice(&[0xFF; 20]);
        sections.feed(&closing, true, &mut completed);
        assert_eq!(completed, [first, second]);
    }

    #[test]
    fn a_pointer_or_length_that_lies_yields_nothing() {
        let mut sections = Sections::default();
        let mut completed = Vec::new();
        sections.feed(&[200, 1, 2, 3], true, &mut completed);
        sections.feed(&[], true, &mut completed);
        // A length of 4095 passes what a section may be.
        sections.feed(&[0, 2, 0xBF, 0xFF, 1, 2, 3], true, &mut completed);
        sections.feed(&[4; 184], false, &mut completed);
        assert!(completed.is_empty());
        // A length of zero is a section of three bytes.
        sections.feed(&[0, 2, 0xB0, 0, 0xFF], true, &mut completed);
        assert_eq!(completed, [vec![2, 0xB0, 0]]);
    }
}
