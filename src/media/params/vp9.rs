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

/// The least level whose largest picture holds `pixels`, times ten.
fn level_for(pixels: u64) -> u8 {
    const SIZES: [(u8, u64); 9] = [
        (10, 36_864),
        (11, 73_728),
        (20, 122_880),
        (21, 245_760),
        (30, 552_960),
        (31, 983_040),
        (40, 2_228_224),
        (50, 8_912_896),
        (60, 35_651_584),
    ];
    SIZES
        .iter()
        .find(|(_, most)| pixels <= *most)
        .map_or(62, |(level, _)| *level)
}

fn key_record(data: &[u8]) -> Result<Option<([u8; 8], u32, u32)>, Short> {
    let mut bits = Bits::new(data);
    if bits.bits(2)? != 2 {
        return Ok(None);
    }
    let low = bits.bits(1)?;
    let high = bits.bits(1)?;
    let profile = high << 1 | low;
    if profile == 3 {
        bits.skip(1)?;
    }
    let existing = bits.bit()?;
    let inter = bits.bit()?;
    bits.skip(2)?;
    if existing || inter || bits.bits(24)? != 0x49_83_42 {
        return Ok(None);
    }
    let depth = match (profile >= 2, profile >= 2 && bits.bit()?) {
        (false, _) => 8,
        (true, false) => 10,
        (true, true) => 12,
    };
    let space = bits.bits(3)?;
    let odd = profile == 1 || profile == 3;
    // The record's sampling: 1 for 4:2:0, 2 for 4:2:2, 3 for 4:4:4.
    let (sampling, full_range) = if space == 7 {
        if odd {
            bits.skip(1)?;
        }
        (3, true)
    } else {
        let full_range = bits.bit()?;
        let sampling = if odd {
            let across = bits.bit()?;
            let down = bits.bit()?;
            bits.skip(1)?;
            match (across, down) {
                (true, true) => 1,
                (true, false) => 2,
                _ => 3,
            }
        } else {
            1
        };
        (sampling, full_range)
    };
    let width = bits.bits(16)? + 1;
    let height = bits.bits(16)? + 1;
    // The colour space the frame names, as H.273's matrix; BT.709
    // stands for its primaries and transfer too, and nothing else is
    // said of those.
    let matrix = match space {
        1 | 3 => 6,
        2 => 1,
        4 => 7,
        5 => 9,
        7 => 0,
        _ => 2,
    };
    let (primaries, transfer) = if matrix == 1 { (1, 1) } else { (2, 2) };
    let level = level_for(u64::from(width) * u64::from(height));
    let packed = depth << 4 | sampling << 1 | u8::from(full_range);
    let record = [
        profile as u8,
        level,
        packed,
        primaries,
        transfer,
        matrix,
        0,
        0,
    ];
    Ok(Some((record, width, height)))
}

/// What a key frame's own header says of a stream that comes without a
/// configuration record (WebM stores none): profile, bit depth, chroma
/// sampling, the colour space and the picture's size. The level is
/// nowhere in a VP9 stream: the least one whose largest picture holds
/// this one is given. `None` for what is not a key frame.
pub fn describe_key(frame: &[u8]) -> Option<Stream> {
    let (record, width, height) = key_record(frame).ok()??;
    let mut stream = describe(&record);
    let usual = record[2] & 0x0F == 2 && record[3..6] == [2, 2, 2];
    if usual {
        // 4:2:0 in the narrow range and a colour space not named: the
        // short string says as much.
        stream.codec_string = format!(
            "vp09.{:02}.{:02}.{:02}",
            record[0],
            record[1],
            record[2] >> 4
        );
    }
    stream.width = width;
    stream.height = height;
    Some(stream)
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
    fn a_key_frame_gives_what_a_record_would() {
        // Profile 0, a key frame, colour space unknown, 64 by 64.
        let frame = [0x82, 0x49, 0x83, 0x42, 0x00, 0x03, 0xF0, 0x03, 0xF0, 0x00];
        let stream = describe_key(&frame).unwrap();
        assert_eq!(stream.codec_string, "vp09.00.10.08");
        assert_eq!((stream.width, stream.height, stream.bit_depth), (64, 64, 8));
        assert_eq!(stream.colour, None);
        // BT.709, 1920 by 1080: level 4.
        let frame = [0x82, 0x49, 0x83, 0x42, 0x40, 0x77, 0xF0, 0x43, 0x70, 0x00];
        let stream = describe_key(&frame).unwrap();
        assert_eq!(stream.codec_string, "vp09.00.40.08");
        assert_eq!((stream.width, stream.height), (1920, 1080));
        // Profile 2, ten bits, BT.2020.
        let frame = [0x92, 0x49, 0x83, 0x42, 0x50, 0x01, 0xF8, 0x01, 0xF8, 0x00];
        let stream = describe_key(&frame).unwrap();
        assert_eq!(stream.codec_string, "vp09.02.10.10.01.02.02.09.00");
        // An inter frame, and a frame cut short.
        assert_eq!(describe_key(&[0x86, 0x00, 0x40]), None);
        assert_eq!(describe_key(&frame[..5]), None);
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
