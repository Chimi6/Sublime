//! Codec configurations made from what an encoder gives when it gives no
//! configuration record: WebCodecs hands over AV1 and VP9 with none, and
//! AAC sometimes. Each is the record an MP4 sample entry needs, in the
//! form `media::Codec` gives for the codec.

/// Reads bits, most significant first; past the end it reads zeros and
/// says so.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    overrun: bool,
}

impl Bits<'_> {
    fn bit(&mut self) -> u32 {
        let Some(byte) = self.data.get(self.at / 8) else {
            self.overrun = true;
            return 0;
        };
        let bit = (byte >> (7 - self.at % 8)) & 1;
        self.at += 1;
        u32::from(bit)
    }

    fn bits(&mut self, count: u32) -> u32 {
        (0..count).fold(0, |value, _| value << 1 | self.bit())
    }

    fn skip(&mut self, count: u32) {
        self.at += count as usize;
    }

    /// AV1's `uvlc()`.
    fn uvlc(&mut self) {
        let mut zeros = 0;
        while self.bit() == 0 && !self.overrun && zeros < 32 {
            zeros += 1;
        }
        if zeros < 32 {
            self.skip(zeros);
        }
    }
}

/// The sequence header OBU in a temporal unit, whole (header and size
/// field included), and its payload.
fn sequence_header(unit: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut rest = unit;
    while let Some(&header) = rest.first() {
        let kind = (header >> 3) & 15;
        let extended = header & 4 != 0;
        let sized = header & 2 != 0;
        let mut at = 1 + usize::from(extended);
        let length = if sized {
            let mut length = 0usize;
            for shift in 0..8 {
                let byte = *rest.get(at)?;
                at += 1;
                length |= usize::from(byte & 0x7F) << (7 * shift);
                if byte & 0x80 == 0 {
                    break;
                }
            }
            length
        } else {
            rest.len().checked_sub(at)?
        };
        let end = at.checked_add(length)?;
        let payload = rest.get(at..end)?;
        if kind == 1 {
            return Some((&rest[..end], payload));
        }
        rest = &rest[end..];
    }
    None
}

/// An `AV1CodecConfigurationRecord` for the stream a key frame starts:
/// read from the sequence header the key frame carries, which is copied
/// into the record. `None` when the unit has no sequence header (it is
/// not a key frame, or not AV1).
pub fn av1_record(key_frame: &[u8]) -> Option<Vec<u8>> {
    let (whole, payload) = sequence_header(key_frame)?;
    let mut bits = Bits {
        data: payload,
        at: 0,
        overrun: false,
    };
    let profile = bits.bits(3);
    bits.skip(1);
    let reduced = bits.bit() == 1;
    let mut level = 0;
    let mut tier = 0;
    if reduced {
        level = bits.bits(5);
    } else {
        let mut decoder_model = false;
        let mut delay_bits = 0;
        if bits.bit() == 1 {
            bits.skip(64);
            if bits.bit() == 1 {
                bits.uvlc();
            }
            decoder_model = bits.bit() == 1;
            if decoder_model {
                delay_bits = bits.bits(5) + 1;
                bits.skip(32 + 5 + 5);
            }
        }
        let display_delay = bits.bit() == 1;
        let points = bits.bits(5) + 1;
        for point in 0..points {
            bits.skip(12);
            let point_level = bits.bits(5);
            let point_tier = if point_level > 7 { bits.bit() } else { 0 };
            if point == 0 {
                level = point_level;
                tier = point_tier;
            }
            if decoder_model && bits.bit() == 1 {
                bits.skip(2 * delay_bits + 1);
            }
            if display_delay && bits.bit() == 1 {
                bits.skip(4);
            }
        }
    }
    let width_bits = bits.bits(4) + 1;
    let height_bits = bits.bits(4) + 1;
    bits.skip(width_bits + height_bits);
    if !reduced && bits.bit() == 1 {
        bits.skip(7);
    }
    bits.skip(3);
    if !reduced {
        bits.skip(4);
        let order_hint = bits.bit() == 1;
        if order_hint {
            bits.skip(2);
        }
        let screen_content = if bits.bit() == 1 { 2 } else { bits.bit() };
        if screen_content > 0 && bits.bit() == 0 {
            bits.skip(1);
        }
        if order_hint {
            bits.skip(3);
        }
    }
    bits.skip(3);
    let high_bitdepth = bits.bit();
    let twelve_bit = if profile == 2 && high_bitdepth == 1 {
        bits.bit()
    } else {
        0
    };
    let monochrome = if profile == 1 { 0 } else { bits.bit() };
    let (mut primaries, mut transfer, mut matrix) = (2, 2, 2);
    if bits.bit() == 1 {
        primaries = bits.bits(8);
        transfer = bits.bits(8);
        matrix = bits.bits(8);
    }
    let (mut subsampling_x, mut subsampling_y, mut chroma_position) = (1, 1, 0);
    if monochrome == 1 {
        bits.skip(1);
    } else if primaries == 1 && transfer == 13 && matrix == 0 {
        subsampling_x = 0;
        subsampling_y = 0;
    } else {
        bits.skip(1);
        match profile {
            0 => {}
            1 => {
                subsampling_x = 0;
                subsampling_y = 0;
            }
            _ if twelve_bit == 1 => {
                subsampling_x = bits.bit();
                subsampling_y = if subsampling_x == 1 { bits.bit() } else { 0 };
            }
            _ => subsampling_y = 0,
        }
        if subsampling_x == 1 && subsampling_y == 1 {
            chroma_position = bits.bits(2);
        }
    }
    if bits.overrun {
        return None;
    }
    let mut record = vec![
        0x81,
        (profile << 5 | level) as u8,
        (tier << 7
            | high_bitdepth << 6
            | twelve_bit << 5
            | monochrome << 4
            | subsampling_x << 3
            | subsampling_y << 2
            | chroma_position) as u8,
        0,
    ];
    record.extend_from_slice(whole);
    Some(record)
}

/// The record a `vp09.PP.LL.DD[.CC.cp.tc.mc.FF]` codec string
/// describes, in the model's form (`vpcC`'s payload after its version
/// and flags); `None` when the string is not one.
pub fn vp9_record(codec: &str) -> Option<Vec<u8>> {
    let mut parts = codec.split('.');
    if parts.next()? != "vp09" {
        return None;
    }
    let mut number = |default: u8| -> Option<u8> {
        match parts.next() {
            Some(part) => part.parse().ok(),
            None => Some(default),
        }
    };
    let profile = number(0)?;
    let level = number(10)?;
    let depth = number(8)?;
    let chroma = number(1)?;
    let primaries = number(1)?;
    let transfer = number(1)?;
    let matrix = number(1)?;
    let full_range = number(0)?;
    let packed = (depth & 15) << 4 | (chroma & 7) << 1 | (full_range & 1);
    Some(vec![
        profile, level, packed, primaries, transfer, matrix, 0, 0,
    ])
}

/// The `AudioSpecificConfig` of AAC-LC at a sample rate and channel
/// count, for an encoder that states only those; `None` for a rate or a
/// channel count AAC has no code for.
pub fn aac_config(sample_rate: u32, channels: u16) -> Option<Vec<u8>> {
    const RATES: [u32; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8000, 7350,
    ];
    let rate = RATES.iter().position(|rate| *rate == sample_rate)? as u16;
    let layout = match channels {
        1..=6 => channels,
        8 => 7,
        _ => return None,
    };
    let packed = 2u16 << 11 | rate << 7 | layout << 3;
    Some(packed.to_be_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_and_rates_make_records() {
        assert_eq!(
            vp9_record("vp09.00.10.08"),
            Some(vec![0, 10, 0x82, 1, 1, 1, 0, 0])
        );
        assert_eq!(
            vp9_record("vp09.02.41.10.01.09.16.09.01"),
            Some(vec![2, 41, 0xA3, 9, 16, 9, 0, 0])
        );
        assert_eq!(vp9_record("vp8"), None);
        assert_eq!(vp9_record("vp09.x"), None);
        assert_eq!(aac_config(44_100, 2), Some(vec![0x12, 0x10]));
        assert_eq!(aac_config(48_000, 1), Some(vec![0x11, 0x88]));
        assert_eq!(aac_config(12_345, 2), None);
        assert_eq!(aac_config(48_000, 0), None);
    }

    #[test]
    fn a_unit_without_a_sequence_header_makes_no_record() {
        assert_eq!(av1_record(&[]), None);
        // A temporal delimiter and nothing else.
        assert_eq!(av1_record(&[0x12, 0x00]), None);
        // A sequence header cut short, and a size past the unit.
        assert_eq!(av1_record(&[0x0A, 0x01, 0x00]), None);
        assert_eq!(av1_record(&[0x0A, 0x7F, 0x00]), None);
    }
}
