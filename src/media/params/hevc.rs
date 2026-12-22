//! HEVC: the `hvcC` record and its sequence parameter set, and the kind
//! of a picture from its first NAL units (H.265 7.3, Annex E).

use crate::media::MediaError;
use crate::media::index::{DAMAGED, DISPOSABLE, LEADING, OPEN, SYNC};

use super::bits::{Bits, Short, rbsp};
use super::h264::{read_light, shape};
use super::{Chroma, Colour, SampleBytes, Stream};

fn profile_name(profile: u8) -> String {
    match profile {
        1 => "Main".to_string(),
        2 => "Main 10".to_string(),
        3 => "Main Still Picture".to_string(),
        4 => "Range Extensions".to_string(),
        other => format!("profile {other}"),
    }
}

/// The NAL units of an `hvcC` record's arrays: each one's type and
/// bytes (its two header bytes included).
fn units(config: &[u8]) -> Vec<(u8, &[u8])> {
    let mut found = Vec::new();
    let arrays = config.get(22).copied().unwrap_or(0);
    let mut at = 23usize;
    for _ in 0..arrays {
        let Some(head) = config.get(at..at + 3) else {
            break;
        };
        let kind = head[0] & 0x3F;
        let count = u16::from_be_bytes([head[1], head[2]]);
        at += 3;
        for _ in 0..count {
            let Some(length) = config.get(at..at + 2) else {
                return found;
            };
            let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
            at += 2;
            let Some(unit) = config.get(at..at + length) else {
                return found;
            };
            at += length;
            if found.len() < 64 {
                found.push((kind, unit));
            }
        }
    }
    found
}

/// What an `hvcC` record says, with its sequence parameter set and any
/// high dynamic range messages read. The codec string is `entry`
/// (`hvc1` or `hev1`; Dolby Vision's `dvh1` and `dvhe` as those) and
/// the record's profile space, profile, compatibility flags, tier,
/// level and constraint bytes.
pub fn describe(config: &[u8], entry: &[u8; 4]) -> Stream {
    let prefix = if matches!(entry, b"hev1" | b"dvhe") {
        "hev1"
    } else {
        "hvc1"
    };
    let mut stream = Stream {
        codec_string: prefix.to_string(),
        bit_depth: 8,
        length_size: 4,
        ..Stream::default()
    };
    let Some(header) = config.get(..22) else {
        return stream;
    };
    let space = ["", "A", "B", "C"][usize::from(header[1] >> 6)];
    let tier = if header[1] & 0x20 != 0 { 'H' } else { 'L' };
    let profile = header[1] & 31;
    let compatibility = u32::from_be_bytes([header[2], header[3], header[4], header[5]]);
    let level = header[12];
    let mut text = format!(
        "{prefix}.{space}{profile}.{:X}.{tier}{level}",
        compatibility.reverse_bits()
    );
    let constraints = &header[6..12];
    let kept = constraints
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |last| last + 1);
    for byte in &constraints[..kept] {
        text.push_str(&format!(".{byte:X}"));
    }
    stream.codec_string = text;
    stream.profile = profile_name(profile);
    stream.level_tenths = u16::from(level) / 3;
    stream.chroma = Chroma::from_idc(u32::from(header[16] & 3));
    stream.bit_depth = 8 + (header[17] & 7);
    stream.top_layer = ((header[21] >> 3) & 7).saturating_sub(1);
    stream.length_size = (header[21] & 3) + 1;
    // Progressive and interlaced source flags: the first two of the
    // constraint bits.
    stream.interlaced = constraints[0] & 0xC0 == 0x40;
    for (kind, unit) in units(config) {
        match kind {
            33 if stream.width == 0 => {
                let _ = read_sps(unit, &mut stream);
            }
            34 if stream.pps_id.is_none() => {
                let start = unit.get(2..unit.len().min(24)).unwrap_or_default();
                stream.pps_id = Bits::new(&rbsp(start)).ue_within(63).ok();
            }
            39 => {
                if let Some(payload) = unit.get(2..) {
                    read_light(&rbsp(payload), &mut stream);
                }
            }
            _ => {}
        }
    }
    stream
}

fn skip_profile(bits: &mut Bits<'_>, sub_layers: u32) -> Result<(), Short> {
    bits.skip(96)?;
    let mut present = Vec::new();
    for _ in 0..sub_layers {
        present.push((bits.bit()?, bits.bit()?));
    }
    if sub_layers > 0 {
        bits.skip(2 * (8 - sub_layers as usize))?;
    }
    for (profile, level) in present {
        if profile {
            bits.skip(88)?;
        }
        if level {
            bits.skip(8)?;
        }
    }
    Ok(())
}

fn skip_scaling_lists(bits: &mut Bits<'_>) -> Result<(), Short> {
    for size in 0..4usize {
        let step = if size == 3 { 3 } else { 1 };
        for _ in (0..6).step_by(step) {
            if !bits.bit()? {
                bits.ue()?;
                continue;
            }
            let coefficients = 64.min(1usize << (4 + (size << 1)));
            if size > 1 {
                bits.se()?;
            }
            for _ in 0..coefficients {
                bits.se()?;
            }
        }
    }
    Ok(())
}

/// Reads one short-term reference picture set of a parameter set and
/// returns how many pictures it names, given the counts of the sets
/// before it.
fn reference_set(bits: &mut Bits<'_>, before: &[u32]) -> Result<u32, Short> {
    let predicted = !before.is_empty() && bits.bit()?;
    if predicted {
        bits.skip(1)?;
        bits.ue()?;
        let reference = before.last().copied().unwrap_or(0);
        let mut count = 0;
        for _ in 0..=reference {
            let used = bits.bit()?;
            let kept = used || bits.bit()?;
            count += u32::from(kept);
        }
        if count > 32 {
            return Err(Short);
        }
        return Ok(count);
    }
    let negative = bits.ue_within(16)?;
    let positive = bits.ue_within(16)?;
    for _ in 0..negative + positive {
        bits.ue()?;
        bits.skip(1)?;
    }
    Ok(negative + positive)
}

/// Reads a sequence parameter set NAL unit (its two header bytes
/// included) into `stream`.
pub fn read_sps(unit: &[u8], stream: &mut Stream) -> Result<(), Short> {
    let payload = unit.get(2..).ok_or(Short)?;
    let data = rbsp(payload);
    let mut bits = Bits::new(&data);
    bits.skip(4)?;
    let sub_layers = bits.bits(3)?;
    if sub_layers > 6 {
        return Err(Short);
    }
    bits.skip(1)?;
    skip_profile(&mut bits, sub_layers)?;
    stream.sps_id = Some(bits.ue_within(15)?);
    let chroma = bits.ue_within(3)?;
    if chroma == 3 {
        bits.skip(1)?;
    }
    stream.chroma = Chroma::from_idc(chroma);
    let width = bits.ue_within(1 << 20)?;
    let height = bits.ue_within(1 << 20)?;
    let mut crop = [0u32; 4];
    if bits.bit()? {
        for side in &mut crop {
            *side = bits.ue_within(1 << 20)?;
        }
    }
    let (unit_x, unit_y) = match chroma {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    stream.width = width.saturating_sub(unit_x * (crop[0] + crop[1]));
    stream.height = height.saturating_sub(unit_y * (crop[2] + crop[3]));
    stream.bit_depth = 8 + bits.ue_within(8)? as u8;
    stream.chroma_depth = 8 + bits.ue_within(8)? as u8;
    let order_bits = bits.ue_within(12)? + 4;
    let every = bits.bit()?;
    let first = if every { 0 } else { sub_layers };
    for _ in first..=sub_layers {
        stream.reference_frames = Some(bits.ue()?.saturating_add(1));
        stream.reorder = Some(bits.ue_within(16)?);
        bits.ue()?;
    }
    for _ in 0..6 {
        bits.ue()?;
    }
    if bits.bit()? && bits.bit()? {
        skip_scaling_lists(&mut bits)?;
    }
    bits.skip(2)?;
    if bits.bit()? {
        bits.skip(8)?;
        bits.ue()?;
        bits.ue()?;
        bits.skip(1)?;
    }
    let sets = bits.ue_within(64)?;
    let mut counts: Vec<u32> = Vec::new();
    for _ in 0..sets {
        let count = reference_set(&mut bits, &counts)?;
        counts.push(count);
    }
    if bits.bit()? {
        let long_term = bits.ue_within(32)?;
        for _ in 0..long_term {
            bits.skip(order_bits as usize + 1)?;
        }
    }
    bits.skip(2)?;
    if !bits.bit()? {
        return Ok(());
    }
    // Video usability information.
    if bits.bit()? {
        let idc = bits.bits(8)?;
        stream.pixel_aspect = shape(idc, &mut bits)?;
    }
    if bits.bit()? {
        bits.skip(1)?;
    }
    if bits.bit()? {
        bits.skip(3)?;
        let full_range = bits.bit()?;
        let mut colour = Colour {
            primaries: 2,
            transfer: 2,
            matrix: 2,
            full_range,
        };
        if bits.bit()? {
            colour.primaries = bits.bits(8)? as u8;
            colour.transfer = bits.bits(8)? as u8;
            colour.matrix = bits.bits(8)? as u8;
        }
        stream.colour = Some(colour);
    }
    if bits.bit()? {
        bits.ue()?;
        bits.ue()?;
    }
    bits.skip(1)?;
    if bits.bit()? {
        stream.interlaced = true;
    }
    Ok(())
}

/// The most NAL units of a sample looked at before its first slice.
const MOST_UNITS: usize = 64;

/// The kind of the picture in a sample, from the type of its first
/// slice NAL unit of the base layer: `SYNC` for an IDR or broken link
/// picture, `OPEN` for a clean random access picture (decoding may
/// start there; its skipped leading pictures do not decode), `LEADING`
/// for such a skipped leading picture (RASL), `DISPOSABLE` for a
/// sub-layer non-reference picture of the highest sub-layer, `DAMAGED`
/// when the NAL units do not add up or there is no slice.
pub fn classify(stream: &Stream, sample: &mut SampleBytes<'_>) -> Result<u8, MediaError> {
    let prefix = u64::from(stream.length_size.clamp(1, 4));
    let mut at = 0u64;
    for _ in 0..MOST_UNITS {
        if at + prefix + 1 >= sample.size {
            break;
        }
        let head = sample.at(at, prefix as usize + 2)?;
        let Some((length, header)) = head.split_at_checked(prefix as usize) else {
            break;
        };
        let length = length
            .iter()
            .fold(0u64, |sum, byte| sum << 8 | u64::from(*byte));
        let body = at + prefix;
        if length < 2 || body + length > sample.size || header.len() < 2 {
            return Ok(DAMAGED);
        }
        let kind = (header[0] >> 1) & 0x3F;
        let layer = (header[0] & 1) << 5 | header[1] >> 3;
        let temporal = (header[1] & 7).saturating_sub(1);
        if kind < 32 && layer == 0 {
            let top = temporal >= stream.top_layer;
            return Ok(match kind {
                16..=20 => SYNC,
                21 => OPEN,
                8 => LEADING | if top { DISPOSABLE } else { 0 },
                9 => LEADING,
                0 | 2 | 4 | 6 | 10 | 12 | 14 if top => DISPOSABLE,
                _ => 0,
            });
        }
        at = body + length;
    }
    Ok(DAMAGED)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(top_layer: u8, bytes: &[u8]) -> u8 {
        let stream = Stream {
            length_size: 4,
            top_layer,
            ..Stream::default()
        };
        let mut read = |at: u64, buffer: &mut [u8]| {
            let at = at as usize;
            buffer.copy_from_slice(&bytes[at..at + buffer.len()]);
            Ok(())
        };
        let mut sample = SampleBytes {
            size: bytes.len() as u64,
            read: &mut read,
        };
        classify(&stream, &mut sample).unwrap()
    }

    fn unit(kind: u8, temporal: u8) -> Vec<u8> {
        vec![0, 0, 0, 3, kind << 1, temporal + 1, 0x80]
    }

    #[test]
    fn pictures_are_told_apart() {
        // A delimiter (35), then the slice.
        let after_delimiter = |slice: Vec<u8>| [unit(35, 0), slice].concat();
        assert_eq!(kind(0, &after_delimiter(unit(19, 0))), SYNC);
        assert_eq!(kind(0, &after_delimiter(unit(20, 0))), SYNC);
        assert_eq!(kind(0, &unit(16, 0)), SYNC);
        assert_eq!(kind(0, &unit(21, 0)), OPEN);
        assert_eq!(kind(0, &unit(9, 0)), LEADING);
        assert_eq!(kind(0, &unit(8, 0)), LEADING | DISPOSABLE);
        assert_eq!(kind(0, &unit(7, 0)), 0);
        assert_eq!(kind(0, &unit(1, 0)), 0);
        assert_eq!(kind(0, &unit(0, 0)), DISPOSABLE);
        // A non-reference picture below the highest sub-layer may be
        // referred to from above.
        assert_eq!(kind(1, &unit(0, 0)), 0);
        assert_eq!(kind(1, &unit(0, 1)), DISPOSABLE);
        assert_eq!(kind(0, &unit(35, 0)), DAMAGED);
        assert_eq!(kind(0, &[0, 0, 0, 9, 2, 1]), DAMAGED);
    }

    #[test]
    fn a_codec_string_is_made_from_the_record() {
        let mut config = vec![0u8; 23];
        config[0] = 1;
        config[1] = 2;
        config[2..6].copy_from_slice(&0x2000_0000u32.to_be_bytes());
        config[6] = 0x90;
        config[12] = 120;
        config[16] = 0xFD;
        config[17] = 0xFA;
        config[21] = 0x0F;
        let stream = describe(&config, b"hvc1");
        assert_eq!(stream.codec_string, "hvc1.2.4.L120.90");
        assert_eq!(stream.profile, "Main 10");
        assert_eq!(stream.level_tenths, 40);
        assert_eq!(stream.bit_depth, 10);
        assert_eq!(stream.chroma, Chroma::C420);
        assert_eq!(stream.length_size, 4);
        assert_eq!(describe(&config, b"hev1").codec_string, "hev1.2.4.L120.90");
    }
}
