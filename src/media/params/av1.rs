//! AV1: the `av1C` record and its sequence header, and the kind of a
//! frame from its header (AV1 bitstream specification, 5.5 and 5.9).

use crate::media::MediaError;
use crate::media::index::{DAMAGED, OPEN, SYNC};

use super::bits::{Bits, Short};
use super::{Chroma, Colour, Light, Mastering, SampleBytes, Stream};

/// One OBU at the start of `data`: its type, its payload, and the bytes
/// it takes in all. `None` when it is cut short or has no size.
pub fn unit(data: &[u8]) -> Option<(u8, &[u8], usize)> {
    let header = *data.first()?;
    let kind = (header >> 3) & 15;
    let extended = header & 4 != 0;
    if header & 2 == 0 {
        return None;
    }
    let mut at = 1 + usize::from(extended);
    let mut size = 0u64;
    for shift in 0..8 {
        let byte = *data.get(at)?;
        at += 1;
        size |= u64::from(byte & 0x7F) << (7 * shift);
        if byte & 0x80 == 0 {
            break;
        }
    }
    let size = usize::try_from(size).ok()?;
    let end = at.checked_add(size)?;
    Some((kind, data.get(at..end)?, end))
}

fn profile_name(profile: u8) -> String {
    match profile {
        0 => "Main".to_string(),
        1 => "High".to_string(),
        2 => "Professional".to_string(),
        other => format!("profile {other}"),
    }
}

/// What an `av1C` record says, with the sequence header and metadata
/// among its OBUs read.
pub fn describe(config: &[u8]) -> Stream {
    let mut stream = Stream {
        codec_string: "av01".to_string(),
        bit_depth: 8,
        ..Stream::default()
    };
    let Some(header) = config.get(..4) else {
        return stream;
    };
    let profile = header[1] >> 5;
    let level = header[1] & 31;
    let tier = if header[2] & 0x80 != 0 { 'H' } else { 'M' };
    let high = header[2] & 0x40 != 0;
    let twelve = header[2] & 0x20 != 0;
    let mono = header[2] & 0x10 != 0;
    let sub_x = header[2] & 0x08 != 0;
    let sub_y = header[2] & 0x04 != 0;
    let position = header[2] & 3;
    stream.bit_depth = match (high, twelve) {
        (true, true) => 12,
        (true, false) => 10,
        _ => 8,
    };
    stream.chroma = match (mono, sub_x, sub_y) {
        (true, _, _) => Chroma::Mono,
        (_, true, true) => Chroma::C420,
        (_, true, false) => Chroma::C422,
        _ => Chroma::C444,
    };
    stream.profile = profile_name(profile);
    stream.level_tenths = u16::from(2 + (level >> 2)) * 10 + u16::from(level & 3);
    let mut rest = &config[4..];
    while let Some((kind, payload, taken)) = unit(rest) {
        match kind {
            1 => {
                let _ = read_sequence(payload, &mut stream);
            }
            5 => read_metadata(payload, &mut stream),
            _ => {}
        }
        rest = &rest[taken..];
    }
    let mut text = format!("av01.{profile}.{level:02}{tier}.{:02}", stream.bit_depth);
    if let Some(colour) = stream.colour {
        text.push_str(&format!(
            ".{}.{}{}{}.{:02}.{:02}.{:02}.{}",
            u8::from(mono),
            u8::from(sub_x),
            u8::from(sub_y),
            position,
            colour.primaries,
            colour.transfer,
            colour.matrix,
            u8::from(colour.full_range)
        ));
    }
    stream.codec_string = text;
    stream
}

/// A metadata OBU's payload: the high dynamic range kinds are kept.
pub fn read_metadata(payload: &[u8], stream: &mut Stream) {
    match payload.split_first() {
        Some((1, rest)) if stream.light.is_none() => stream.light = Light::from_bytes(rest),
        Some((2, rest)) if stream.mastering.is_none() => {
            stream.mastering = Mastering::from_fixed(rest);
        }
        _ => {}
    }
}

/// Reads a sequence header OBU's payload into `stream`: the picture's
/// largest size, the colour, and whether frame headers are reduced.
pub fn read_sequence(payload: &[u8], stream: &mut Stream) -> Result<(), Short> {
    let mut bits = Bits::new(payload);
    let profile = bits.bits(3)?;
    bits.skip(1)?;
    let reduced = bits.bit()?;
    stream.reduced_header = reduced;
    let mut decoder_model = false;
    let mut delay_bits = 0;
    if reduced {
        bits.skip(5)?;
    } else {
        if bits.bit()? {
            bits.skip(64)?;
            if bits.bit()? {
                // A count of ticks, coded by its length.
                let mut zeros = 0;
                while !bits.bit()? {
                    zeros += 1;
                    if zeros >= 32 {
                        return Err(Short);
                    }
                }
                bits.skip(zeros)?;
            }
            decoder_model = bits.bit()?;
            if decoder_model {
                delay_bits = bits.bits(5)? as usize + 1;
                bits.skip(42)?;
            }
        }
        let display_delay = bits.bit()?;
        let points = bits.bits(5)? + 1;
        for _ in 0..points {
            bits.skip(12)?;
            let level = bits.bits(5)?;
            if level > 7 {
                bits.skip(1)?;
            }
            if decoder_model && bits.bit()? {
                bits.skip(2 * delay_bits + 1)?;
            }
            if display_delay && bits.bit()? {
                bits.skip(4)?;
            }
        }
    }
    let width_bits = bits.bits(4)? + 1;
    let height_bits = bits.bits(4)? + 1;
    stream.width = bits.bits(width_bits)? + 1;
    stream.height = bits.bits(height_bits)? + 1;
    if !reduced && bits.bit()? {
        bits.skip(7)?;
    }
    bits.skip(3)?;
    if !reduced {
        bits.skip(4)?;
        let order_hint = bits.bit()?;
        if order_hint {
            bits.skip(2)?;
        }
        let screen_tools = if bits.bit()? { 2 } else { bits.bits(1)? };
        if screen_tools > 0 && !bits.bit()? {
            bits.skip(1)?;
        }
        if order_hint {
            bits.skip(3)?;
        }
    }
    bits.skip(3)?;
    // The colour configuration.
    let high = bits.bit()?;
    if profile == 2 && high {
        bits.skip(1)?;
    }
    let mono = profile != 1 && bits.bit()?;
    let mut colour = Colour {
        primaries: 2,
        transfer: 2,
        matrix: 2,
        full_range: false,
    };
    let described = bits.bit()?;
    if described {
        colour.primaries = bits.bits(8)? as u8;
        colour.transfer = bits.bits(8)? as u8;
        colour.matrix = bits.bits(8)? as u8;
    }
    let srgb = colour.primaries == 1 && colour.transfer == 13 && colour.matrix == 0;
    colour.full_range = if !mono && srgb { true } else { bits.bit()? };
    if described {
        stream.colour = Some(colour);
    }
    Ok(())
}

/// The most OBUs of a sample looked at before its first frame.
const MOST_UNITS: usize = 16;

/// The bytes of a sample read for its first frame header: a temporal
/// delimiter, a sequence header and metadata fit many times over.
const HEAD: usize = 512;

/// The kind of the frame in a sample: `SYNC` for a key frame that is
/// shown, `OPEN` for an intra-only frame or a key frame not shown yet
/// (decoding may start there, but frames that follow may refer to ones
/// before it), `DAMAGED` when the OBUs do not add up.
pub fn classify(stream: &Stream, sample: &mut SampleBytes<'_>) -> Result<u8, MediaError> {
    let head = sample.at(0, HEAD)?;
    let mut rest = &head[..];
    let mut reduced = stream.reduced_header;
    for _ in 0..MOST_UNITS {
        let Some(&header) = rest.first() else {
            break;
        };
        let kind = (header >> 3) & 15;
        if matches!(kind, 3 | 6) {
            // The frame's header follows the OBU's: one or two bytes
            // and its size.
            let extended = usize::from(header & 4 != 0);
            let sized = header & 2 != 0;
            let mut at = 1 + extended;
            while sized && rest.get(at).is_some_and(|byte| byte & 0x80 != 0) {
                at += 1;
            }
            at += usize::from(sized);
            let Some(&first) = rest.get(at) else {
                return Ok(DAMAGED);
            };
            if reduced {
                return Ok(SYNC);
            }
            let existing = first & 0x80 != 0;
            let frame = (first >> 5) & 3;
            let shown = first & 0x10 != 0;
            return Ok(match (existing, frame, shown) {
                (true, _, _) => 0,
                (_, 0, true) => SYNC,
                (_, 0, false) | (_, 2, _) => OPEN,
                _ => 0,
            });
        }
        let Some((kind, payload, taken)) = unit(rest) else {
            return Ok(DAMAGED);
        };
        if kind == 1 {
            let mut inband = Stream::default();
            if read_sequence(payload, &mut inband).is_ok() {
                reduced = inband.reduced_header;
            }
        }
        rest = &rest[taken..];
    }
    Ok(DAMAGED)
}

/// The high dynamic range metadata among the OBUs at the start of a
/// sample (`head`), put into `stream`.
pub fn read_sample_light(head: &[u8], stream: &mut Stream) {
    let mut rest = head;
    while let Some((kind, payload, taken)) = unit(rest) {
        if kind == 5 {
            read_metadata(payload, stream);
        }
        if matches!(kind, 3 | 6) {
            break;
        }
        rest = &rest[taken..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(bytes: &[u8]) -> u8 {
        let mut read = |at: u64, buffer: &mut [u8]| {
            let at = at as usize;
            buffer.copy_from_slice(&bytes[at..at + buffer.len()]);
            Ok(())
        };
        let mut sample = SampleBytes {
            size: bytes.len() as u64,
            read: &mut read,
        };
        classify(&Stream::default(), &mut sample).unwrap()
    }

    #[test]
    fn frames_are_told_apart() {
        // A temporal delimiter (type 2, sized, empty), then a frame OBU
        // (type 6) whose header starts with the bits given.
        let frame = |bits: u8| vec![0x12, 0x00, 0x32, 0x02, bits, 0x00];
        assert_eq!(kind(&frame(0b0001_0000)), SYNC);
        assert_eq!(kind(&frame(0b0000_0000)), OPEN);
        assert_eq!(kind(&frame(0b0101_0000)), OPEN);
        assert_eq!(kind(&frame(0b0011_0000)), 0);
        assert_eq!(kind(&frame(0b1000_0000)), 0);
        assert_eq!(kind(&[0x12, 0x00]), DAMAGED);
        assert_eq!(kind(&[0x12, 0x09, 0x00]), DAMAGED);
    }

    #[test]
    fn a_record_without_a_header_gives_the_short_string() {
        let stream = describe(&[0x81, 0x08, 0x0C, 0x00]);
        assert_eq!(stream.codec_string, "av01.0.08M.08");
        assert_eq!(stream.level_tenths, 40);
        assert_eq!(stream.chroma, Chroma::C420);
        let stream = describe(&[0x81, 0x2D, 0x4C, 0x00]);
        assert_eq!(stream.codec_string, "av01.1.13M.10");
    }
}
