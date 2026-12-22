//! Packetised elementary stream packets: the header before each piece
//! of a stream, with the times it is presented and decoded at.

/// The fixed bytes of a PES header: the start code, the stream id, the
/// length, two bytes of flags and the length of what follows them.
const FIXED_BYTES: usize = 9;

/// What a PES packet's header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    /// 33-bit counts of 90 kHz ticks, as stored.
    pub(super) pts: Option<u64>,
    pub(super) dts: Option<u64>,
    /// Where the stream's bytes start.
    pub(super) payload_start: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parsed {
    Data(Header),
    /// A PES packet of a kind that holds no stream data: padding, a
    /// stream map, conditional access messages.
    Ignored,
    Damaged,
}

/// The whole length of the PES packet starting `unit`, when its header
/// states one (video may leave it open) and enough of it is held.
pub(super) fn declared_bytes(unit: &[u8]) -> Option<usize> {
    let field = unit.get(4..6)?;
    let length = usize::from(u16::from_be_bytes([field[0], field[1]]));
    (length != 0).then_some(6 + length)
}

fn timestamp(bytes: &[u8]) -> Option<u64> {
    let field = bytes.get(..5)?;
    Some(
        (u64::from(field[0] >> 1 & 7) << 30)
            | (u64::from(field[1]) << 22)
            | (u64::from(field[2] >> 1) << 15)
            | (u64::from(field[3]) << 7)
            | u64::from(field[4] >> 1),
    )
}

/// Reads the header of a whole PES packet.
pub(super) fn parse(unit: &[u8]) -> Parsed {
    let Some(fixed) = unit.get(..FIXED_BYTES) else {
        return Parsed::Damaged;
    };
    if fixed[..3] != [0, 0, 1] {
        return Parsed::Damaged;
    }
    // Program stream map, padding, private stream 2, ECM, EMM, DSM-CC,
    // H.222.1 type E, program stream directory: no optional header, and
    // nothing of an elementary stream.
    if matches!(
        fixed[3],
        0xBC | 0xBE | 0xBF | 0xF0 | 0xF1 | 0xF2 | 0xF8 | 0xFF
    ) {
        return Parsed::Ignored;
    }
    if fixed[6] & 0xC0 != 0x80 {
        return Parsed::Damaged;
    }
    let flags = fixed[7] >> 6;
    let payload_start = FIXED_BYTES + usize::from(fixed[8]);
    let Some(optional) = unit.get(FIXED_BYTES..payload_start) else {
        return Parsed::Damaged;
    };
    let pts = if flags & 2 != 0 {
        timestamp(optional)
    } else {
        None
    };
    let dts = if flags == 3 {
        optional.get(5..).and_then(timestamp)
    } else {
        None
    };
    Parsed::Data(Header {
        pts,
        dts,
        payload_start,
    })
}

/// The span of a 33-bit time stamp: it wraps every 26.5 hours.
const WRAP: i64 = 1 << 33;

/// A 33-bit time on an unbroken line: the value congruent to `raw` that
/// is nearest `reference` (the time before it), so a recording that
/// passes the wrap keeps counting up.
pub(super) fn unwrap(raw: u64, reference: Option<i64>) -> i64 {
    let raw = (raw & (WRAP as u64 - 1)) as i64;
    let Some(reference) = reference else {
        return raw;
    };
    let mut ahead = (raw - reference).rem_euclid(WRAP);
    if ahead >= WRAP / 2 {
        ahead -= WRAP;
    }
    reference.saturating_add(ahead)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn stamp(marker: u8, time: u64) -> [u8; 5] {
        [
            marker << 4 | ((time >> 29) as u8 & 0x0E) | 1,
            (time >> 22) as u8,
            ((time >> 14) as u8 & 0xFE) | 1,
            (time >> 7) as u8,
            ((time << 1) as u8) | 1,
        ]
    }

    /// A PES packet of `stream_id` with the times given and `payload`.
    /// `length` zero leaves the length open, as video does.
    pub(in crate::io::mpegts) fn pes(
        stream_id: u8,
        pts: Option<u64>,
        dts: Option<u64>,
        payload: &[u8],
        open_length: bool,
    ) -> Vec<u8> {
        let mut optional = Vec::new();
        let flags = match (pts, dts) {
            (Some(pts), Some(dts)) => {
                optional.extend_from_slice(&stamp(3, pts));
                optional.extend_from_slice(&stamp(1, dts));
                0xC0
            }
            (Some(pts), None) => {
                optional.extend_from_slice(&stamp(2, pts));
                0x80
            }
            _ => 0,
        };
        let length = if open_length {
            0
        } else {
            3 + optional.len() + payload.len()
        };
        let mut bytes = vec![0, 0, 1, stream_id, (length >> 8) as u8, length as u8];
        bytes.extend_from_slice(&[0x80, flags, optional.len() as u8]);
        bytes.extend_from_slice(&optional);
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn the_times_and_the_payload_are_found() {
        let top = (1u64 << 33) - 1;
        let unit = pes(0xE0, Some(top), Some(123_456), &[7, 8], false);
        let Parsed::Data(header) = parse(&unit) else {
            panic!("a PES header");
        };
        assert_eq!((header.pts, header.dts), (Some(top), Some(123_456)));
        assert_eq!(&unit[header.payload_start..], [7, 8]);
        assert_eq!(declared_bytes(&unit), Some(unit.len()));
        let open = pes(0xE0, Some(5), None, &[1], true);
        assert_eq!(declared_bytes(&open), None);
        let Parsed::Data(header) = parse(&open) else {
            panic!("a PES header");
        };
        assert_eq!((header.pts, header.dts), (Some(5), None));
    }

    #[test]
    fn headers_that_lie_are_damaged_and_padding_is_ignored() {
        assert_eq!(parse(&[0, 0, 1, 0xE0]), Parsed::Damaged);
        assert_eq!(parse(&[0, 0, 2, 0xE0, 0, 0, 0x80, 0, 0]), Parsed::Damaged);
        assert_eq!(
            parse(&[0, 0, 1, 0xBE, 0, 0, 0xFF, 0xFF, 0xFF]),
            Parsed::Ignored
        );
        // A header that claims 200 bytes of fields it does not have.
        assert_eq!(
            parse(&[0, 0, 1, 0xC0, 0, 0, 0x80, 0x80, 200, 1]),
            Parsed::Damaged
        );
        // A time the header flags but leaves no room for.
        let short = [0, 0, 1, 0xC0, 0, 0, 0x80, 0xC0, 2, 1, 2];
        let Parsed::Data(header) = parse(&short) else {
            panic!("a PES header");
        };
        assert_eq!((header.pts, header.dts), (None, None));
        // An MPEG-1 style header.
        assert_eq!(parse(&[0, 0, 1, 0xC0, 0, 0, 0x21, 0, 1]), Parsed::Damaged);
    }

    #[test]
    fn times_count_on_past_the_wrap() {
        let wrap = 1i64 << 33;
        assert_eq!(unwrap(100, None), 100);
        assert_eq!(unwrap(50, Some(wrap - 10)), wrap + 50);
        assert_eq!(unwrap((wrap - 10) as u64, Some(wrap + 50)), wrap - 10);
        assert_eq!(unwrap(7, Some(3 * wrap + 2)), 3 * wrap + 7);
        // A B-frame's time is a little behind its predecessor's.
        assert_eq!(unwrap(990, Some(1000)), 990);
    }
}
