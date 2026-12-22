//! H.264: the sequence parameter set of an `avcC` record, and the kind
//! of a picture from its first NAL units (H.264 7.3, Annex E).

use crate::media::MediaError;
use crate::media::index::{DAMAGED, DISPOSABLE, OPEN, SYNC};

use super::bits::{Bits, Short, rbsp};
use super::{Chroma, Colour, Light, Mastering, SampleBytes, Stream};

/// The pixel shapes `aspect_ratio_idc` names (Table E-1), from 1.
const SHAPES: [(u32, u32); 16] = [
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

/// The pixel shape an `aspect_ratio_idc` names; `None` for unspecified.
pub fn shape(idc: u32, bits: &mut Bits<'_>) -> Result<Option<(u32, u32)>, Short> {
    if idc == 255 {
        let width = bits.bits(16)?;
        let height = bits.bits(16)?;
        return Ok((width > 0 && height > 0).then_some((width, height)));
    }
    let named = idc.checked_sub(1).and_then(|at| SHAPES.get(at as usize));
    Ok(named.copied())
}

/// The messages of a supplemental enhancement information RBSP: each
/// one's type and payload.
pub fn sei_messages(rbsp: &[u8]) -> Vec<(u32, &[u8])> {
    let mut found = Vec::new();
    let mut at = 0usize;
    // The last byte is the trailing bits.
    while at + 2 < rbsp.len() && found.len() < 64 {
        let mut kind = 0u32;
        while rbsp.get(at) == Some(&0xFF) {
            kind += 255;
            at += 1;
        }
        let Some(&last) = rbsp.get(at) else { break };
        kind += u32::from(last);
        at += 1;
        let mut size = 0usize;
        while rbsp.get(at) == Some(&0xFF) {
            size += 255;
            at += 1;
        }
        let Some(&last) = rbsp.get(at) else { break };
        size += usize::from(last);
        at += 1;
        let Some(payload) = rbsp.get(at..at + size) else {
            break;
        };
        found.push((kind, payload));
        at += size;
    }
    found
}

/// The high dynamic range messages among those of an SEI RBSP, put
/// into `stream`.
pub fn read_light(rbsp: &[u8], stream: &mut Stream) {
    for (kind, payload) in sei_messages(rbsp) {
        match kind {
            137 if stream.mastering.is_none() => stream.mastering = Mastering::from_sei(payload),
            144 if stream.light.is_none() => stream.light = Light::from_bytes(payload),
            _ => {}
        }
    }
}

fn profile_name(profile: u8, constraints: u8) -> String {
    match profile {
        66 if constraints & 0x40 != 0 => "Constrained Baseline".to_string(),
        66 => "Baseline".to_string(),
        77 => "Main".to_string(),
        88 => "Extended".to_string(),
        100 => "High".to_string(),
        110 => "High 10".to_string(),
        122 => "High 4:2:2".to_string(),
        244 => "High 4:4:4 Predictive".to_string(),
        other => format!("profile {other}"),
    }
}

/// What an `avcC` record says, with its first sequence parameter set
/// read; the codec string is `entry` (`avc1` or `avc3`) and the record's
/// profile, constraint and level bytes.
pub fn describe(config: &[u8], entry: &[u8; 4]) -> Stream {
    let prefix = if entry == b"avc3" { "avc3" } else { "avc1" };
    let mut stream = Stream {
        codec_string: prefix.to_string(),
        bit_depth: 8,
        length_size: 4,
        ..Stream::default()
    };
    let Some(header) = config.get(..6) else {
        return stream;
    };
    stream.codec_string = format!(
        "{prefix}.{:02x}{:02x}{:02x}",
        header[1], header[2], header[3]
    );
    stream.profile = profile_name(header[1], header[2]);
    stream.level_tenths = u16::from(header[3]);
    stream.length_size = (header[4] & 3) + 1;
    // The sequence parameter sets, then the picture parameter sets: the
    // first of each is read.
    let mut at = 6usize;
    let mut unit = |config: &[u8]| -> Option<std::ops::Range<usize>> {
        let length = config.get(at..at + 2)?;
        let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
        let start = at + 2;
        at = start + length;
        (at <= config.len()).then_some(start..at)
    };
    let mut first = None;
    for index in 0..header[5] & 31 {
        let Some(range) = unit(config) else {
            break;
        };
        if index == 0 {
            // A set cut short keeps what the record's own bytes said.
            let _ = read_sps(&config[range.clone()], &mut stream);
        }
        first = Some(range.end);
    }
    let pictures = first.and_then(|end| config.get(end)).copied().unwrap_or(0);
    if pictures > 0
        && let Some(end) = first
        && let Some(length) = config.get(end + 1..end + 3)
        && let length = usize::from(u16::from_be_bytes([length[0], length[1]]))
        && let Some(set) = config.get(end + 3..end + 3 + length)
    {
        let _ = read_pps(set, &mut stream);
    }
    stream
}

/// Reads the first fields of a picture parameter set NAL unit into
/// `stream`: its number and which entropy coder slices use.
pub fn read_pps(unit: &[u8], stream: &mut Stream) -> Result<(), Short> {
    let start = unit.get(1..unit.len().min(24)).ok_or(Short)?;
    let data = rbsp(start);
    let mut bits = Bits::new(&data);
    let number = bits.ue_within(255)?;
    bits.ue_within(31)?;
    stream.cabac = Some(bits.bit()?);
    stream.pps_id = Some(number);
    Ok(())
}

fn skip_scaling_list(bits: &mut Bits<'_>, size: usize) -> Result<(), Short> {
    let mut last = 8i32;
    let mut next = 8i32;
    for _ in 0..size {
        if next != 0 {
            let delta = bits.se()?;
            next = (last + delta + 256) % 256;
        }
        if next != 0 {
            last = next;
        }
    }
    Ok(())
}

fn skip_hrd(bits: &mut Bits<'_>) -> Result<(), Short> {
    let count = bits.ue_within(31)? + 1;
    bits.skip(8)?;
    for _ in 0..count {
        bits.ue()?;
        bits.ue()?;
        bits.skip(1)?;
    }
    bits.skip(20)
}

/// Reads a sequence parameter set NAL unit (its header byte included)
/// into `stream`.
pub fn read_sps(unit: &[u8], stream: &mut Stream) -> Result<(), Short> {
    let payload = unit.get(1..).ok_or(Short)?;
    let data = rbsp(payload);
    let mut bits = Bits::new(&data);
    let profile = bits.bits(8)?;
    bits.skip(8)?;
    let level = bits.bits(8)?;
    stream.level_tenths = level as u16;
    stream.sps_id = Some(bits.ue_within(31)?);
    let mut chroma = 1;
    let mut separate = false;
    let high = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];
    if high.contains(&profile) {
        chroma = bits.ue_within(3)?;
        if chroma == 3 {
            separate = bits.bit()?;
        }
        stream.bit_depth = 8 + bits.ue_within(6)? as u8;
        stream.chroma_depth = 8 + bits.ue_within(6)? as u8;
        bits.skip(1)?;
        if bits.bit()? {
            let lists = if chroma == 3 { 12 } else { 8 };
            for list in 0..lists {
                if bits.bit()? {
                    skip_scaling_list(&mut bits, if list < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    stream.chroma = Chroma::from_idc(chroma);
    bits.ue_within(12)?;
    let order_type = bits.ue_within(2)?;
    stream.order_type = Some(order_type as u8);
    if order_type == 0 {
        bits.ue_within(12)?;
    } else if order_type == 1 {
        bits.skip(1)?;
        bits.se()?;
        bits.se()?;
        let cycle = bits.ue_within(255)?;
        for _ in 0..cycle {
            bits.se()?;
        }
    }
    stream.reference_frames = Some(bits.ue()?);
    bits.skip(1)?;
    let width_blocks = bits.ue_within(1 << 16)? + 1;
    let height_units = bits.ue_within(1 << 16)? + 1;
    let frames_only = bits.bit()?;
    if !frames_only {
        bits.skip(1)?;
    }
    stream.interlaced = !frames_only;
    bits.skip(1)?;
    let mut crop = [0u32; 4];
    if bits.bit()? {
        for side in &mut crop {
            *side = bits.ue_within(1 << 16)?;
        }
    }
    let rows = if frames_only { 1 } else { 2 };
    let (unit_x, unit_y) = match (chroma, separate) {
        (1, _) => (2, 2 * rows),
        (2, _) => (2, rows),
        _ => (1, rows),
    };
    let width = width_blocks * 16;
    let height = height_units * 16 * rows;
    stream.width = width.saturating_sub(unit_x * (crop[0] + crop[1]));
    stream.height = height.saturating_sub(unit_y * (crop[2] + crop[3]));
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
    if bits.bit()? {
        bits.skip(65)?;
    }
    let nal_hrd = bits.bit()?;
    if nal_hrd {
        skip_hrd(&mut bits)?;
    }
    let vcl_hrd = bits.bit()?;
    if vcl_hrd {
        skip_hrd(&mut bits)?;
    }
    if nal_hrd || vcl_hrd {
        bits.skip(1)?;
    }
    bits.skip(1)?;
    if bits.bit()? {
        bits.skip(1)?;
        bits.ue()?;
        bits.ue()?;
        bits.ue()?;
        bits.ue()?;
        stream.reorder = Some(bits.ue_within(16)?);
        bits.ue()?;
    }
    Ok(())
}

/// The most NAL units of a sample looked at before its first slice.
const MOST_UNITS: usize = 64;

/// The largest SEI NAL unit read for a recovery point.
const MOST_SEI: usize = 4096;

/// The kind of the picture in a sample: `SYNC` for an IDR picture,
/// `OPEN` for an intra picture with a recovery point of zero frames
/// (decoding may start there; pictures shown before it may not decode),
/// `DISPOSABLE` when no other picture refers to it (`nal_ref_idc` 0),
/// `DAMAGED` when its NAL units do not add up or it holds no slice.
pub fn classify(stream: &Stream, sample: &mut SampleBytes<'_>) -> Result<u8, MediaError> {
    let prefix = u64::from(stream.length_size.clamp(1, 4));
    let mut at = 0u64;
    let mut recovery = false;
    for _ in 0..MOST_UNITS {
        if at + prefix >= sample.size {
            break;
        }
        let head = sample.at(at, prefix as usize + 1)?;
        let Some((&header, length)) = head.split_last() else {
            break;
        };
        let length = length
            .iter()
            .fold(0u64, |sum, byte| sum << 8 | u64::from(*byte));
        let body = at + prefix;
        if length == 0 || body + length > sample.size {
            return Ok(DAMAGED);
        }
        let kind = header & 31;
        let referred = header & 0x60 != 0;
        match kind {
            6 if length as usize <= MOST_SEI => {
                let unit = sample.at(body + 1, length as usize - 1)?;
                let data = rbsp(&unit);
                for (message, payload) in sei_messages(&data) {
                    if message == 6 {
                        let frames = Bits::new(payload).ue();
                        recovery = recovery || frames == Ok(0);
                    }
                }
            }
            5 => return Ok(SYNC),
            1..=4 => {
                let mut flags = if referred { 0 } else { DISPOSABLE };
                if kind == 1 && recovery {
                    let start = sample.at(body + 1, 12)?;
                    let data = rbsp(&start);
                    let mut bits = Bits::new(&data);
                    let intra = bits
                        .ue()
                        .and_then(|_| bits.ue())
                        .is_ok_and(|slice| matches!(slice % 5, 2 | 4));
                    if intra {
                        flags |= OPEN;
                    }
                }
                return Ok(flags);
            }
            _ => {}
        }
        at = body + length;
    }
    Ok(DAMAGED)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// x264's parameter sets for 64 by 64, High, level 1.0.
    const AVCC: [u8; 44] = [
        0x01, 0x64, 0x00, 0x0A, 0xFF, 0xE1, 0x00, 0x18, 0x67, 0x64, 0x00, 0x0A, 0xAC, 0xD9, 0x44,
        0x26, 0xC0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0x60, 0x3C, 0x48,
        0x96, 0x58, 0x01, 0x00, 0x05, 0x68, 0xEF, 0x83, 0x1C, 0xB0, 0xFD, 0xF8, 0xF8, 0x00,
    ];

    #[test]
    fn a_high_profile_set_is_read() {
        let stream = describe(&AVCC, b"avc1");
        assert_eq!(stream.codec_string, "avc1.64000a");
        assert_eq!(stream.profile, "High");
        assert_eq!(stream.level_tenths, 10);
        assert_eq!((stream.width, stream.height), (64, 64));
        assert_eq!(stream.bit_depth, 8);
        assert_eq!(stream.chroma, Chroma::C420);
        assert!(!stream.interlaced);
        assert_eq!(stream.pixel_aspect, Some((1, 1)));
        assert_eq!(stream.reorder, Some(2));
        assert_eq!(stream.length_size, 4);
        assert_eq!((stream.sps_id, stream.pps_id), (Some(0), Some(0)));
        assert_eq!(stream.cabac, Some(true));
        assert_eq!(stream.order_type, Some(0));
        assert_eq!(stream.reference_frames, Some(4));
        assert_eq!(describe(&AVCC, b"avc3").codec_string, "avc3.64000a");
        assert_eq!(describe(&AVCC[..5], b"avc1").codec_string, "avc1");
    }

    fn sample(units: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for unit in units {
            bytes.extend_from_slice(&(unit.len() as u32).to_be_bytes());
            bytes.extend_from_slice(unit);
        }
        bytes
    }

    fn kind(bytes: &[u8]) -> u8 {
        let stream = describe(&AVCC, b"avc1");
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

    #[test]
    fn pictures_are_told_apart() {
        // An access unit delimiter, then an IDR slice.
        assert_eq!(kind(&sample(&[&[0x09, 0xF0], &[0x65, 0x88, 0x84]])), SYNC);
        // A recovery point of zero frames before an I slice (first_mb 0,
        // slice_type 7).
        let recovery = [0x06, 0x06, 0x01, 0x84, 0x80];
        let intra = [0x41, 0x88, 0x80, 0x00];
        assert_eq!(kind(&sample(&[&recovery, &intra])), OPEN);
        // The same slice without the message is only a picture.
        assert_eq!(kind(&sample(&[&intra])), 0);
        // A P slice no picture refers to.
        assert_eq!(kind(&sample(&[&[0x01, 0x9A, 0x00, 0x00]])), DISPOSABLE);
        // A length past the sample's end.
        assert_eq!(kind(&[0, 0, 1, 0, 0x65, 0x88]), DAMAGED);
        assert_eq!(kind(&[]), DAMAGED);
    }
}
