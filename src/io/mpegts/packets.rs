//! Transport packets: 188 bytes behind a sync byte, read out of a window
//! on the source. A file may space them 192 apart (M2TS: four bytes of
//! arrival time before each) or 204 (sixteen bytes of error correction
//! after each); which is found from the sync bytes at the start, and
//! found again after damage.

use crate::audio::Source;
use crate::media::stream::{MediaError, Notes};

/// The bytes of a transport packet.
pub(super) const PACKET_BYTES: usize = 188;

const SYNC: u8 = 0x47;

/// The distances from one packet's sync byte to the next that files use.
const STRIDES: [usize; 3] = [188, 192, 204];

/// The bytes of the source held at once.
const WINDOW_BYTES: usize = 1 << 16;

/// The packets after a candidate whose sync bytes must be in place for
/// the start of the file to count as found.
const PROBE_PACKETS: usize = 4;

/// The most bytes passed over looking for the packets again after
/// damage; the rest of the file is left unread past it.
const RESYNC_LIMIT: u64 = 1 << 20;

/// Where the first packet starts and how far apart packets are: the
/// first offset where one of the strides has a sync byte at each of the
/// steps after it, or at two of them before damage.
fn detect(held: &[u8]) -> Option<(usize, usize)> {
    for (offset, &byte) in held.iter().enumerate() {
        if byte != SYNC {
            continue;
        }
        for stride in STRIDES {
            let mut confirmed = 0;
            let mut refuted = false;
            for step in 1..=PROBE_PACKETS {
                match held.get(offset + step * stride) {
                    Some(&SYNC) => confirmed += 1,
                    Some(_) => refuted = true,
                    None => {}
                }
                if refuted {
                    break;
                }
            }
            // A file of one packet has nothing after it to confirm it.
            let alone = offset <= 4 && held.len() - offset >= PACKET_BYTES;
            let found = if refuted {
                confirmed >= 2
            } else {
                confirmed > 0 || alone
            };
            if found {
                return Some((offset, stride));
            }
        }
    }
    None
}

/// Reads the source a packet at a time.
pub(super) struct PacketReader {
    /// Where the first packet's sync byte lies in the file.
    first: u64,
    /// Where the window's first byte lies in the file, and where the
    /// packet last handed out starts.
    base: u64,
    last: u64,
    window: Vec<u8>,
    start: usize,
    end: usize,
    at_end: bool,
    stride: usize,
    /// Whether the last packet was where it was expected: a sync byte
    /// alone is then trusted for the next.
    locked: bool,
    warned: bool,
}

impl PacketReader {
    /// Finds the packets at the start of `source`.
    pub(super) fn open(source: &mut Source<'_>) -> Result<PacketReader, MediaError> {
        let began = source.position();
        let mut reader = PacketReader {
            first: began,
            base: began,
            last: began,
            window: vec![0; WINDOW_BYTES],
            start: 0,
            end: 0,
            at_end: false,
            stride: PACKET_BYTES,
            locked: true,
            warned: false,
        };
        reader.refill(source)?;
        let Some((offset, stride)) = detect(reader.held()) else {
            return Err(MediaError::malformed(
                "not an MPEG transport stream: no run of packet sync bytes at its start",
            ));
        };
        reader.start = offset;
        reader.first = began + offset as u64;
        reader.stride = stride;
        Ok(reader)
    }

    /// The distance between packets found at the start.
    /// Where the first packet's sync byte lies in the file.
    pub(super) fn first(&self) -> u64 {
        self.first
    }

    pub(super) fn stride(&self) -> usize {
        self.stride
    }

    /// Where the packet `next` last handed out starts in the file.
    pub(super) fn last(&self) -> u64 {
        self.last
    }

    /// Forgets what is held: the source was moved to a packet's start,
    /// at `position`.
    pub(super) fn restart(&mut self, position: u64) {
        self.base = position;
        self.start = 0;
        self.end = 0;
        self.at_end = false;
        self.locked = true;
    }

    fn held(&self) -> &[u8] {
        self.window.get(self.start..self.end).unwrap_or(&[])
    }

    /// Moves what is held to the window's front and reads more behind
    /// it.
    #[inline(never)]
    fn refill(&mut self, source: &mut Source<'_>) -> Result<(), MediaError> {
        if self.at_end {
            return Ok(());
        }
        self.window.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.base += self.start as u64;
        self.start = 0;
        let read = source.fill(&mut self.window[self.end..])?;
        self.at_end = self.end + read < self.window.len();
        self.end += read;
        Ok(())
    }

    /// Whether a packet starts at the front of what is held. In lock,
    /// one of the two packets after it must be in place too (a single
    /// damaged sync byte loses one packet, not the lock); out of lock,
    /// both (as far as the file goes).
    fn aligned(&self) -> bool {
        let held = self.held();
        if held.first() != Some(&SYNC) {
            return false;
        }
        let in_place = |step: usize| {
            held.get(step * self.stride)
                .is_none_or(|&byte| byte == SYNC)
        };
        if self.locked {
            in_place(1) || in_place(2)
        } else {
            in_place(1) && in_place(2)
        }
    }

    /// The next packet; `None` at the end of the source, or when the
    /// packets cannot be found again after damage.
    pub(super) fn next(
        &mut self,
        source: &mut Source<'_>,
        notes: &mut Notes,
    ) -> Result<Option<[u8; PACKET_BYTES]>, MediaError> {
        let mut passed = 0u64;
        loop {
            if self.end - self.start < 3 * self.stride {
                self.refill(source)?;
            }
            let held = self.held();
            let Some(bytes) = held.get(..PACKET_BYTES) else {
                if !held.is_empty() {
                    notes.warn("the transport stream ends inside a packet; the piece is dropped");
                }
                return Ok(None);
            };
            if self.aligned() {
                let mut packet = [0u8; PACKET_BYTES];
                packet.copy_from_slice(bytes);
                let passed = self.stride.min(held.len());
                self.last = self.base + self.start as u64;
                self.start += passed;
                self.locked = true;
                return Ok(Some(packet));
            }
            if self.locked {
                // Looked at again, out of lock, before any byte is
                // passed.
                self.locked = false;
                continue;
            }
            if !self.warned {
                self.warned = true;
                notes.warn("bytes that are no transport packet are skipped");
            }
            self.start += 1;
            passed += 1;
            if passed > RESYNC_LIMIT {
                notes.warn("the transport packets are lost and not found again within 1 MiB; the rest of the file is not read");
                return Ok(None);
            }
        }
    }
}

/// The header of one transport packet, and its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Packet<'a> {
    pub(super) pid: u16,
    /// Whether a PES packet or a section starts in the payload.
    pub(super) unit_start: bool,
    /// The sender's mark that the packet has uncorrected errors.
    pub(super) damaged: bool,
    pub(super) scrambled: bool,
    pub(super) counter: u8,
    /// The adaptation field's notice that the counter and the clock
    /// start afresh here.
    pub(super) discontinuity: bool,
    /// The program clock reference's 33-bit base, in 90 kHz ticks.
    pub(super) clock: Option<u64>,
    /// `None` when the packet has only an adaptation field.
    pub(super) payload: Option<&'a [u8]>,
}

/// The PID of null packets, which pad a stream to a constant rate.
pub(super) const NULL_PID: u16 = 0x1FFF;

/// Reads a packet's header. `None` when its fields contradict the 188
/// bytes: an adaptation field longer than the packet.
pub(super) fn parse(packet: &[u8; PACKET_BYTES]) -> Option<Packet<'_>> {
    let control = (packet[3] >> 4) & 3;
    let mut parsed = Packet {
        pid: u16::from_be_bytes([packet[1], packet[2]]) & 0x1FFF,
        unit_start: packet[1] & 0x40 != 0,
        damaged: packet[1] & 0x80 != 0,
        scrambled: packet[3] & 0xC0 != 0,
        counter: packet[3] & 0x0F,
        discontinuity: false,
        clock: None,
        payload: None,
    };
    let mut payload_start = 4;
    if control & 2 != 0 {
        let length = usize::from(packet[4]);
        payload_start = 5 + length;
        let field = packet.get(5..payload_start)?;
        if let Some(&flags) = field.first() {
            parsed.discontinuity = flags & 0x80 != 0;
            if flags & 0x10 != 0 {
                let base = field.get(1..6)?;
                parsed.clock = Some(
                    (u64::from(base[0]) << 25)
                        | (u64::from(base[1]) << 17)
                        | (u64::from(base[2]) << 9)
                        | (u64::from(base[3]) << 1)
                        | (u64::from(base[4]) >> 7),
                );
            }
        }
    }
    if control & 1 != 0 {
        parsed.payload = Some(packet.get(payload_start..)?);
    }
    // Zero is reserved: such a packet carries nothing.
    (control != 0).then_some(parsed)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::Cursor;

    /// A packet of `pid` with `payload`, padded to 188 bytes with an
    /// adaptation field.
    pub(in crate::io::mpegts) fn packet(
        pid: u16,
        unit_start: bool,
        counter: u8,
        payload: &[u8],
    ) -> [u8; PACKET_BYTES] {
        assert!(payload.len() <= 184);
        let mut bytes = [0xFFu8; PACKET_BYTES];
        bytes[0] = SYNC;
        bytes[1] = (pid >> 8) as u8 | if unit_start { 0x40 } else { 0 };
        bytes[2] = pid as u8;
        let stuffing = 184 - payload.len();
        if stuffing == 0 {
            bytes[3] = 0x10 | (counter & 0x0F);
        } else {
            bytes[3] = 0x30 | (counter & 0x0F);
            bytes[4] = (stuffing - 1) as u8;
            if stuffing > 1 {
                bytes[5] = 0;
            }
        }
        bytes[PACKET_BYTES - payload.len()..].copy_from_slice(payload);
        bytes
    }

    fn read_all(bytes: &[u8]) -> (Vec<[u8; PACKET_BYTES]>, usize, Notes) {
        let mut cursor = Cursor::new(bytes);
        let mut source = Source::seekable(&mut cursor);
        let mut notes = Notes::default();
        let mut reader = PacketReader::open(&mut source).unwrap();
        let mut packets = Vec::new();
        while let Some(packet) = reader.next(&mut source, &mut notes).unwrap() {
            packets.push(packet);
        }
        (packets, reader.stride(), notes)
    }

    #[test]
    fn a_header_gives_the_pid_the_flags_and_the_payload() {
        let bytes = packet(0x1234 & 0x1FFF, true, 7, &[1, 2, 3]);
        let parsed = parse(&bytes).unwrap();
        assert_eq!(parsed.pid, 0x1234);
        assert!(parsed.unit_start && !parsed.damaged && !parsed.scrambled);
        assert_eq!(parsed.counter, 7);
        assert_eq!(parsed.payload, Some(&[1, 2, 3][..]));
        let full = packet(5, false, 0, &[9; 184]);
        assert_eq!(parse(&full).unwrap().payload.unwrap().len(), 184);
    }

    #[test]
    fn a_clock_reference_is_read_from_the_adaptation_field() {
        let mut bytes = packet(0x100, false, 0, &[]);
        // 183 bytes of adaptation field: flags, then the 33-bit base.
        bytes[5] = 0x90;
        bytes[6..12].copy_from_slice(&[0x80, 0, 0, 0x01, 0x80, 0]);
        let parsed = parse(&bytes).unwrap();
        assert_eq!(parsed.clock, Some((1 << 32) | 3));
        assert!(parsed.discontinuity);
        assert_eq!(parsed.payload, Some(&[][..]));
    }

    #[test]
    fn an_adaptation_field_longer_than_the_packet_is_no_packet() {
        let mut bytes = packet(0x100, false, 0, &[1]);
        bytes[4] = 255;
        assert_eq!(parse(&bytes), None);
        bytes[4] = 184;
        assert_eq!(parse(&bytes), None);
        // A clock reference the field has no room for.
        bytes[4] = 3;
        bytes[5] = 0x10;
        assert_eq!(parse(&bytes), None);
        // The reserved control value.
        bytes[3] &= 0x0F;
        assert_eq!(parse(&bytes), None);
    }

    #[test]
    fn packets_192_and_204_apart_are_found() {
        let one = packet(0x20, true, 0, &[1]);
        let two = packet(0x21, true, 0, &[2]);
        let mut spaced = Vec::new();
        for body in [&one, &two, &one] {
            spaced.extend_from_slice(&[0, 0, 0, 0]);
            spaced.extend_from_slice(body);
        }
        let (packets, stride, notes) = read_all(&spaced);
        assert_eq!((packets.len(), stride), (3, 192));
        assert_eq!(packets[1], two);
        assert!(notes.warnings.is_empty());
        let mut padded = Vec::new();
        for body in [&one, &two] {
            padded.extend_from_slice(body);
            padded.extend_from_slice(&[0x47; 16]);
        }
        let (packets, stride, _) = read_all(&padded);
        assert_eq!((packets.len(), stride), (2, 204));
    }

    #[test]
    fn damage_between_packets_is_passed_with_a_warning() {
        let one = packet(0x20, true, 0, &[1]);
        let mut bytes = Vec::new();
        for _ in 0..3 {
            bytes.extend_from_slice(&one);
        }
        bytes.extend_from_slice(&[0x47, 1, 2, 3, 4]);
        for _ in 0..3 {
            bytes.extend_from_slice(&one);
        }
        bytes.extend_from_slice(&[0x47; 20]);
        let (packets, _, notes) = read_all(&bytes);
        assert_eq!(packets.len(), 6);
        assert_eq!(notes.warnings.len(), 2);
    }

    #[test]
    fn what_is_no_transport_stream_is_refused() {
        for bytes in [&b""[..], &[0u8; 4000][..], &[0x47; 100][..]] {
            let mut cursor = Cursor::new(bytes);
            let mut source = Source::seekable(&mut cursor);
            assert!(PacketReader::open(&mut source).is_err());
        }
    }
}
