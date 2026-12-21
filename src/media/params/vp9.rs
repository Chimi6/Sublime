//! VP9: the configuration record (`vpcC`, in the eight-byte form
//! `media::Codec::Vp9` gives) and the kind of a frame from its
//! uncompressed header (VP9 bitstream specification, 6.2).

use crate::media::MediaError;
use crate::media::index::{DAMAGED, DISPOSABLE, OPEN, SYNC};

use super::bits::{Bits, Short};
use super::{Chroma, Colour, SampleBytes, Stream};

/// What a configuration record says; the string of an 8-bit profile 0
/// stream at level 1 where there is none.
pub fn describe(config: &[u8]) -> Stream {
    let mut stream = Stream {
        codec_string: "vp09.00.10.08".to_string(),
        profile: "Profile 0".to_string(),
        level_tenths: 10,
        bit_depth: 8,
        ..Stream::default()
    };
    let Some(record) = config.get(..6) else {
        return stream;
    };
    let profile = record[0];
    let level = record[1];
    let depth = record[2] >> 4;
    let sampling = (record[2] >> 1) & 7;
    let full_range = record[2] & 1 != 0;
    stream.profile = format!("Profile {profile}");
    stream.level_tenths = u16::from(level);
    stream.bit_depth = depth;
    stream.chroma = match sampling {
        2 => Chroma::C422,
        3 => Chroma::C444,
        _ => Chroma::C420,
    };
    let colour = Colour {
        primaries: record[3],
        transfer: record[4],
        matrix: record[5],
        full_range,
    };
    let unstated = colour.primaries == 2 && colour.transfer == 2 && colour.matrix == 2;
    if !unstated {
        stream.colour = Some(colour);
    }
    let mut text = format!("vp09.{profile:02}.{level:02}.{depth:02}");
    // The short form stands for 4:2:0 with BT.709 in the narrow range.
    let usual = sampling == 1
        && colour.primaries == 1
        && colour.transfer == 1
        && colour.matrix == 1
        && !full_range;
    if !usual {
        text.push_str(&format!(
            ".{sampling:02}.{:02}.{:02}.{:02}.{:02}",
            colour.primaries,
            colour.transfer,
            colour.matrix,
            u8::from(full_range)
        ));
    }
    stream.codec_string = text;
    stream
}

fn header(data: &[u8]) -> Result<u8, Short> {
    let mut bits = Bits::new(data);
    if bits.bits(2)? != 2 {
        return Ok(DAMAGED);
    }
    let low = bits.bits(1)?;
    let high = bits.bits(1)?;
    let profile = high << 1 | low;
    if profile == 3 {
        bits.skip(1)?;
    }
    if bits.bit()? {
        // An earlier frame shown again.
        return Ok(0);
    }
    let inter = bits.bit()?;
    let shown = bits.bit()?;
    let resilient = bits.bit()?;
    if !inter {
        return Ok(SYNC);
    }
    let intra_only = !shown && bits.bit()?;
    if !resilient {
        bits.skip(2)?;
    }
    if !intra_only {
        let refreshed = bits.bits(8)?;
        return Ok(if shown && refreshed == 0 {
            DISPOSABLE
        } else {
            0
        });
    }
    Ok(OPEN)
}

/// The kind of the frame in a sample (of the first frame of a
/// superframe): `SYNC` for a key frame, `OPEN` for an intra-only frame,
/// `DISPOSABLE` for a shown frame that updates no reference, `DAMAGED`
/// when the header is not one.
pub fn classify(sample: &mut SampleBytes<'_>) -> Result<u8, MediaError> {
    let head = sample.at(0, 4)?;
    Ok(header(&head).unwrap_or(DAMAGED))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_told_apart() {
        assert_eq!(header(&[0b1000_0010, 0x49]), Ok(SYNC));
        // Inter, shown, refreshing one reference.
        assert_eq!(header(&[0b1000_0110, 0b0000_0000, 0x40]), Ok(0));
        // Inter, shown, refreshing none.
        assert_eq!(header(&[0b1000_0110, 0b0000_0000, 0x00]), Ok(DISPOSABLE));
        // Not shown, intra only.
        assert_eq!(header(&[0b1000_0100, 0b1000_0000]), Ok(OPEN));
        // An earlier frame shown again.
        assert_eq!(header(&[0b1000_1000]), Ok(0));
        assert_eq!(header(&[0b0100_0000]), Ok(DAMAGED));
        assert_eq!(header(&[]), Err(Short));
    }

    #[test]
    fn a_record_gives_the_string() {
        let stream = describe(&[0, 31, 0x82, 1, 1, 1, 0, 0]);
        assert_eq!(stream.codec_string, "vp09.00.31.08");
        let stream = describe(&[2, 40, 0xA2, 9, 16, 9, 0, 0]);
        assert_eq!(stream.codec_string, "vp09.02.40.10.01.09.16.09.00");
        assert_eq!(stream.bit_depth, 10);
        assert_eq!(describe(&[]).codec_string, "vp09.00.10.08");
    }
}
