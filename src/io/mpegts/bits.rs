//! Bits of an H.264 or HEVC bitstream: the NAL units between Annex B
//! start codes, a NAL unit's payload with its emulation prevention bytes
//! removed, and the Exp-Golomb codes of the parameter sets. Every read
//! past the end is `None`: a parameter set is untrusted.

use crate::media::stream::Colour;

/// Where the next `00 00 01` starts at or after `from`.
pub(super) fn find_start_code(data: &[u8], from: usize) -> Option<usize> {
    let mut index = from.checked_add(2)?;
    while let Some(&byte) = data.get(index) {
        if byte > 1 {
            index += 3;
        } else if byte == 0 {
            index += 1;
        } else if data[index - 1] == 0 && data[index - 2] == 0 {
            return Some(index - 2);
        } else {
            index += 3;
        }
    }
    None
}

/// The NAL units of a byte stream (H.264 Annex B), without their start
/// codes and the zero bytes around them.
pub(super) struct AnnexB<'a> {
    data: &'a [u8],
    /// Where the next start code is, when there is one.
    next: Option<usize>,
}

impl<'a> AnnexB<'a> {
    pub(super) fn new(data: &'a [u8]) -> AnnexB<'a> {
        AnnexB {
            data,
            next: find_start_code(data, 0),
        }
    }
}

impl<'a> Iterator for AnnexB<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        loop {
            let start = self.next? + 3;
            self.next = find_start_code(self.data, start);
            let end = self.next.unwrap_or(self.data.len());
            let unit = self.data.get(start..end)?;
            // Zero bytes after a unit are padding, or the first byte of
            // a four-byte start code.
            let last = unit.iter().rposition(|&byte| byte != 0);
            if let Some(last) = last {
                return unit.get(..=last);
            }
        }
    }
}

/// A NAL unit's payload as an RBSP: each `03` of a `00 00 03` gone. At
/// most `most` bytes are read, since a parameter set is short.
pub(super) fn unescape(payload: &[u8], most: usize) -> Vec<u8> {
    let payload = payload.get(..most).unwrap_or(payload);
    let mut rbsp = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for &byte in payload {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        rbsp.push(byte);
    }
    rbsp
}

/// Reads bits MSB first.
pub(super) struct BitReader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> BitReader<'a> {
    pub(super) fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader { data, position: 0 }
    }

    pub(super) fn bit(&mut self) -> Option<u32> {
        let byte = self.data.get(self.position >> 3)?;
        let bit = (byte >> (7 - (self.position & 7))) & 1;
        self.position += 1;
        Some(u32::from(bit))
    }

    pub(super) fn flag(&mut self) -> Option<bool> {
        Some(self.bit()? == 1)
    }

    /// `count` bits (up to 32) as a number.
    pub(super) fn bits(&mut self, count: u32) -> Option<u32> {
        if count > 32 {
            return None;
        }
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | self.bit()?;
        }
        Some(value)
    }

    pub(super) fn skip(&mut self, count: usize) -> Option<()> {
        let target = self.position.checked_add(count)?;
        if target > self.data.len().checked_mul(8)? {
            return None;
        }
        self.position = target;
        Some(())
    }

    /// `ue(v)`: an unsigned Exp-Golomb code. A code over 32 bits is no
    /// value a parameter set holds.
    pub(super) fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let rest = self.bits(zeros)?;
        u32::try_from((1u64 << zeros) - 1 + u64::from(rest)).ok()
    }

    /// `se(v)`: a signed Exp-Golomb code.
    pub(super) fn se(&mut self) -> Option<i32> {
        let code = self.ue()?;
        let magnitude = i32::try_from(code.div_ceil(2)).ok()?;
        Some(if code & 1 == 1 { magnitude } else { -magnitude })
    }
}

/// The sample aspect ratio an `aspect_ratio_idc` names (H.264 table E-1,
/// which HEVC shares); `None` for unspecified and reserved values.
pub(super) fn sample_aspect(code: u32) -> Option<(u32, u32)> {
    const TABLE: [(u32, u32); 16] = [
        (1, 1),
        (12, 11),
        (10, 11),
        (16, 11),
        (40, 33),
        (24, 11),
        (20, 11),
        (32, 11),
        (80, 33),
        (18, 11),
        (15, 11),
        (64, 33),
        (160, 99),
        (4, 3),
        (3, 2),
        (2, 1),
    ];
    TABLE.get((code as usize).checked_sub(1)?).copied()
}

/// What a VUI says of the picture beside its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Usability {
    /// Width to height of one sample, when it is not square.
    pub(super) sample_aspect: Option<(u32, u32)>,
    pub(super) colour: Option<Colour>,
}

/// The start of `vui_parameters()`, which H.264 (E.1.1) and HEVC (E.2.1)
/// share as far as the colour description.
pub(super) fn read_usability(reader: &mut BitReader<'_>) -> Option<Usability> {
    let mut usability = Usability::default();
    if reader.flag()? {
        let code = reader.bits(8)?;
        let aspect = if code == 255 {
            let across = reader.bits(16)?;
            let down = reader.bits(16)?;
            Some((across, down))
        } else {
            sample_aspect(code)
        };
        usability.sample_aspect =
            aspect.filter(|(across, down)| across != down && *across > 0 && *down > 0);
    }
    if reader.flag()? {
        reader.skip(1)?;
    }
    if reader.flag()? {
        reader.skip(3)?;
        let full_range = reader.flag()?;
        let mut colour = Colour {
            matrix: 2,
            transfer: 2,
            primaries: 2,
            range: if full_range { 2 } else { 1 },
        };
        if reader.flag()? {
            colour.primaries = reader.bits(8)? as u8;
            colour.transfer = reader.bits(8)? as u8;
            colour.matrix = reader.bits(8)? as u8;
        }
        usability.colour = Some(colour);
    }
    Some(usability)
}

/// The width a picture of `width` coded samples is shown at when its
/// samples are `aspect` wide; zero when that is the coded width or does
/// not fit.
pub(super) fn display_width(width: u32, aspect: Option<(u32, u32)>) -> u32 {
    let Some((across, down)) = aspect else {
        return 0;
    };
    let down = u64::from(down.max(1));
    let scaled = (u64::from(width) * u64::from(across) + down / 2) / down;
    match u32::try_from(scaled) {
        Ok(shown) if shown != width && shown > 0 && shown <= 65_535 => shown,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Writes bits MSB first: the parameter sets the tests make up.
    #[derive(Default)]
    pub(in crate::io::mpegts) struct BitWriter {
        bytes: Vec<u8>,
        used: u32,
    }

    impl BitWriter {
        pub(in crate::io::mpegts) fn bits(mut self, value: u32, count: u32) -> BitWriter {
            for shift in (0..count).rev() {
                if self.used % 8 == 0 {
                    self.bytes.push(0);
                }
                let bit = ((value >> shift) & 1) as u8;
                *self.bytes.last_mut().unwrap() |= bit << (7 - self.used % 8);
                self.used += 1;
            }
            self
        }

        pub(in crate::io::mpegts) fn ue(self, value: u32) -> BitWriter {
            let code = u64::from(value) + 1;
            let length = 64 - code.leading_zeros();
            let zeros = self.bits(0, length - 1);
            let high = zeros.bits((code >> 16) as u32, length.saturating_sub(16));
            high.bits(code as u32 & 0xFFFF, length.min(16))
        }

        /// The bytes, after the stop bit that ends an RBSP.
        pub(in crate::io::mpegts) fn finish(self) -> Vec<u8> {
            self.bits(1, 1).bytes
        }
    }

    #[test]
    fn nal_units_are_found_between_three_and_four_byte_start_codes() {
        let stream = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 0, 0, 0,
        ];
        let units: Vec<&[u8]> = AnnexB::new(&stream).collect();
        assert_eq!(units, [&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65][..]]);
        assert_eq!(AnnexB::new(&[1, 2, 3]).count(), 0);
        assert_eq!(AnnexB::new(&[0, 0, 1]).count(), 0);
        assert_eq!(AnnexB::new(&[]).count(), 0);
        // An emulation prevention byte is not a start code.
        let escaped = [0, 0, 1, 0x65, 0, 0, 3, 1, 9];
        assert_eq!(AnnexB::new(&escaped).next(), Some(&escaped[3..]));
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        assert_eq!(unescape(&[1, 0, 0, 3, 0, 0, 3, 1], 64), [1, 0, 0, 0, 0, 1]);
        assert_eq!(unescape(&[0, 0, 3, 3], 3), [0, 0]);
    }

    #[test]
    fn exp_golomb_codes_read_and_stop_at_the_end() {
        // 1 | 010 | 011 | 00100 | 00101 | 1.
        let mut reader = BitReader::new(&[0b1010_0110, 0b0100_0010, 0b1100_0000]);
        assert_eq!(reader.ue(), Some(0));
        assert_eq!(reader.ue(), Some(1));
        assert_eq!(reader.se(), Some(-1));
        assert_eq!(reader.ue(), Some(3));
        assert_eq!(reader.se(), Some(-2));
        assert_eq!(reader.ue(), Some(0));
        assert_eq!(reader.ue(), None);
        // Forty zero bits are no code, nor are zeros to the end.
        assert_eq!(BitReader::new(&[0; 5]).ue(), None);
        assert_eq!(BitReader::new(&[0; 2]).ue(), None);
        let mut short = BitReader::new(&[0xFF]);
        assert_eq!(short.skip(9), None);
        assert_eq!(short.bits(33), None);
        assert_eq!(short.bits(8), Some(0xFF));
    }

    #[test]
    fn a_sample_aspect_scales_the_width() {
        assert_eq!(sample_aspect(0), None);
        assert_eq!(sample_aspect(14), Some((4, 3)));
        assert_eq!(sample_aspect(17), None);
        assert_eq!(display_width(720, Some((16, 11))), 1047);
        assert_eq!(display_width(720, None), 0);
        assert_eq!(display_width(65_535, Some((65_535, 1))), 0);
    }
}
