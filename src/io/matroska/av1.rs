//! The AV1 configuration record (`av1C`, what Matroska keeps as an AV1
//! track's CodecPrivate) made from a stream's first key frame, for an
//! encoder that hands out none: four bytes that restate the sequence
//! header's profile, level and colour format, then the sequence header
//! itself.

/// Reads bits most significant first; past the end every bit is zero and
/// `overrun` says so.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
    overrun: bool,
}

impl Bits<'_> {
    fn read(&mut self, count: u32) -> u32 {
        let mut value = 0;
        for _ in 0..count {
            let byte = match self.bytes.get(self.at / 8) {
                Some(byte) => *byte,
                None => {
                    self.overrun = true;
                    0
                }
            };
            let bit = (byte >> (7 - self.at % 8)) & 1;
            value = (value << 1) | u32::from(bit);
            self.at += 1;
        }
        value
    }

    fn flag(&mut self) -> bool {
        self.read(1) == 1
    }

    /// A variable-length unsigned number (`uvlc`): passed over.
    fn skip_uvlc(&mut self) {
        let mut zeros = 0;
        while zeros < 32 && !self.flag() {
            if self.overrun {
                return;
            }
            zeros += 1;
        }
        if zeros < 32 {
            self.read(zeros);
        }
    }
}

/// A number in LEB128 at the start of `bytes`, and its length.
fn leb128(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for (index, byte) in bytes.iter().take(8).enumerate() {
        value |= u64::from(byte & 0x7F) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
    }
    None
}

/// The first sequence header OBU in `frame` (a temporal unit of OBUs
/// that state their sizes): the whole OBU, and its payload.
fn sequence_header(frame: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut rest = frame;
    // A key frame starts with a temporal delimiter and the sequence
    // header; a few more OBUs are looked through in case.
    for _ in 0..8 {
        let header = *rest.first()?;
        let kind = (header >> 3) & 0x0F;
        let has_extension = header & 0x04 != 0;
        let has_size = header & 0x02 != 0;
        if header & 0x80 != 0 || !has_size {
            return None;
        }
        let start = 1 + usize::from(has_extension);
        let (size, size_length) = leb128(rest.get(start..)?)?;
        let payload_start = start + size_length;
        let end = payload_start.checked_add(usize::try_from(size).ok()?)?;
        let obu = rest.get(..end)?;
        if kind == 1 {
            return Some((obu, &obu[payload_start..]));
        }
        rest = &rest[end..];
    }
    None
}

/// The `av1C` record for the stream whose key frame `frame` is; `None`
/// when the frame does not start with a sequence header that parses.
pub fn configuration(frame: &[u8]) -> Option<Vec<u8>> {
    let (obu, payload) = sequence_header(frame)?;
    let mut bits = Bits {
        bytes: payload,
        at: 0,
        overrun: false,
    };
    let profile = bits.read(3);
    let _still_picture = bits.flag();
    let reduced = bits.flag();
    let mut level = 0;
    let mut tier = 0;
    if reduced {
        level = bits.read(5);
    } else {
        let mut decoder_model = false;
        let mut delay_bits = 0;
        if bits.flag() {
            // Timing information.
            bits.read(32);
            bits.read(32);
            if bits.flag() {
                bits.skip_uvlc();
            }
            decoder_model = bits.flag();
            if decoder_model {
                delay_bits = bits.read(5) + 1;
                bits.read(32);
                bits.read(5);
                bits.read(5);
            }
        }
        let display_delay = bits.flag();
        let points = bits.read(5) + 1;
        for point in 0..points {
            bits.read(12);
            let point_level = bits.read(5);
            let point_tier = if point_level > 7 { bits.read(1) } else { 0 };
            if decoder_model && bits.flag() {
                bits.read(delay_bits);
                bits.read(delay_bits);
                bits.read(1);
            }
            if display_delay && bits.flag() {
                bits.read(4);
            }
            if point == 0 {
                level = point_level;
                tier = point_tier;
            }
        }
    }
    let width_bits = bits.read(4) + 1;
    let height_bits = bits.read(4) + 1;
    bits.read(width_bits);
    bits.read(height_bits);
    if !reduced && bits.flag() {
        // Frame ids.
        bits.read(4);
        bits.read(3);
    }
    // 128 by 128 superblocks, the intra filter, the intra edge filter.
    bits.read(3);
    if !reduced {
        // Inter-intra, masked compound, warped motion, the dual filter.
        bits.read(4);
        let order_hint = bits.flag();
        if order_hint {
            bits.read(2);
        }
        let force_screen_content = if bits.flag() { 2 } else { bits.read(1) };
        if force_screen_content > 0 && !bits.flag() {
            bits.read(1);
        }
        if order_hint {
            bits.read(3);
        }
    }
    // Super-resolution, CDEF, loop restoration.
    bits.read(3);
    // The colour configuration.
    let high_bitdepth = bits.flag();
    let twelve_bit = profile == 2 && high_bitdepth && bits.flag();
    let monochrome = profile != 1 && bits.flag();
    let mut identity = false;
    if bits.flag() {
        let primaries = bits.read(8);
        let transfer = bits.read(8);
        let matrix = bits.read(8);
        // sRGB in identity matrix: full-range 4:4:4, nothing more read.
        identity = primaries == 1 && transfer == 13 && matrix == 0;
    }
    let (subsampling_x, subsampling_y, position) = if monochrome {
        bits.read(1);
        (1, 1, 0)
    } else if identity {
        (0, 0, 0)
    } else {
        bits.read(1);
        let (x, y) = match profile {
            0 => (1, 1),
            1 => (0, 0),
            _ if twelve_bit => {
                let x = bits.read(1);
                let y = if x == 1 { bits.read(1) } else { 0 };
                (x, y)
            }
            _ => (1, 0),
        };
        let position = if x == 1 && y == 1 { bits.read(2) } else { 0 };
        (x, y, position)
    };
    if bits.overrun {
        return None;
    }
    let mut record = Vec::with_capacity(4 + obu.len());
    // A marker bit and version 1.
    record.push(0x81);
    record.push(((profile << 5) | level) as u8);
    let format = (tier << 7)
        | (u32::from(high_bitdepth) << 6)
        | (u32::from(twelve_bit) << 5)
        | (u32::from(monochrome) << 4)
        | (subsampling_x << 3)
        | (subsampling_y << 2)
        | position;
    record.push(format as u8);
    // No initial presentation delay is stated.
    record.push(0);
    record.extend_from_slice(obu);
    Some(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Source;
    use crate::io::matroska::read_matroska;
    use crate::media::stream::{Codec, Collect};

    #[test]
    fn the_record_is_the_one_ffmpeg_wrote() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/containers/av1-opus.webm"
        );
        let bytes = std::fs::read(path).unwrap();
        let mut cursor = std::io::Cursor::new(&bytes);
        let mut source = Source::seekable(&mut cursor);
        let mut collect = Collect::default();
        read_matroska(&mut source, &mut collect).unwrap();
        let track = &collect.header.tracks[0];
        assert_eq!(track.codec, Codec::Av1);
        let first = collect
            .packets
            .iter()
            .find(|packet| packet.track == 0)
            .unwrap();
        let made = configuration(&first.data).expect("a sequence header");
        // ffmpeg's record states the same profile, level and format, and
        // holds a sequence header of the same length (the encoder's own
        // copy for the container, which differs from the one in the
        // stream in three tool flags); ours holds the stream's.
        assert_eq!(&made[..6], &track.private[..6]);
        assert_eq!(made.len(), track.private.len());
        assert!(
            first
                .data
                .windows(made.len() - 4)
                .any(|window| window == &made[4..])
        );
        // The push muxer makes the same record for a track given none.
        let config = crate::io::matroska::push::TrackConfig {
            codec: "av01.0.00M.08".to_string(),
            width: 160,
            height: 120,
            first_chunk: first.data.clone(),
            ..Default::default()
        };
        let pushed = crate::io::matroska::push::track_of(&config, 1).unwrap();
        assert_eq!(pushed.private, made);
    }

    #[test]
    fn frames_that_are_not_av1_give_nothing() {
        assert_eq!(configuration(&[]), None);
        assert_eq!(configuration(&[0x12, 0x00]), None);
        assert_eq!(configuration(&[0x0A, 0x05, 0xFF]), None);
        assert_eq!(configuration(&[0x0A, 0x01, 0x00]), None);
        assert_eq!(configuration(&[0xFF; 64]), None);
    }
}
