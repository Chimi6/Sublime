//! HEVC (ITU-T H.265, ISO/IEC 23008-2): what the sequence parameter set
//! says of the picture, and the `hvcC` record MP4 and Matroska keep the
//! parameter sets in.

use super::Config;
use super::bits::{self, BitReader, Usability};
use super::video::Sets;
use crate::media::stream::{Codec, Video};

pub(super) const NAL_VIDEO_SET: u8 = 32;
pub(super) const NAL_SEQUENCE_SET: u8 = 33;
pub(super) const NAL_PICTURE_SET: u8 = 34;
pub(super) const NAL_DELIMITER: u8 = 35;

/// The NAL unit types of the pictures decoding can start at (IRAP: BLA,
/// IDR, CRA and the reserved types between).
pub(super) const NAL_RANDOM_ACCESS: std::ops::RangeInclusive<u8> = 16..=23;

/// The most bytes of a parameter set looked into.
const MOST_HEADER_BYTES: usize = 8192;

/// The bytes of `general_profile_tier_level` a record repeats: profile
/// space, tier and profile; compatibility flags; constraint flags; level.
const PROFILE_BYTES: usize = 12;

/// What a sequence parameter set says that a container wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SequenceSet {
    pub(super) profile: [u8; PROFILE_BYTES],
    pub(super) sub_layers: u8,
    pub(super) temporal_nesting: bool,
    pub(super) chroma_format: u32,
    pub(super) bit_depth_luma: u32,
    pub(super) bit_depth_chroma: u32,
    /// The picture's size with the conformance window applied.
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) usability: Usability,
}

/// What the fields before the usability information leave to know.
struct Size {
    chroma_format: u32,
    bit_depth_luma: u32,
    bit_depth_chroma: u32,
    width: u32,
    height: u32,
}

/// `profile_tier_level()` after its general part (7.3.3): the flags and
/// fields of the sub-layers.
fn skip_sub_layers(reader: &mut BitReader<'_>, sub_layers_minus1: u32) -> Option<()> {
    let mut present = Vec::new();
    for _ in 0..sub_layers_minus1 {
        present.push((reader.flag()?, reader.flag()?));
    }
    if sub_layers_minus1 > 0 {
        reader.skip(2 * (8 - sub_layers_minus1 as usize))?;
    }
    for (profile, level) in present {
        if profile {
            reader.skip(88)?;
        }
        if level {
            reader.skip(8)?;
        }
    }
    Some(())
}

/// The fields from the set's identifier to the bit depths (7.3.2.2.1).
fn read_size(reader: &mut BitReader<'_>) -> Option<Size> {
    let _identifier = reader.ue()?;
    let chroma_format = reader.ue()?;
    if chroma_format > 3 {
        return None;
    }
    let separate_planes = chroma_format == 3 && reader.flag()?;
    let mut width = u64::from(reader.ue()?);
    let mut height = u64::from(reader.ue()?);
    if reader.flag()? {
        let (unit_across, unit_down) = match (chroma_format, separate_planes) {
            (1, _) => (2, 2),
            (2, _) => (2, 1),
            _ => (1, 1),
        };
        let left = u64::from(reader.ue()?);
        let right = u64::from(reader.ue()?);
        let top = u64::from(reader.ue()?);
        let bottom = u64::from(reader.ue()?);
        width = width.checked_sub((left + right) * unit_across)?;
        height = height.checked_sub((top + bottom) * unit_down)?;
    }
    let in_range = |size: u64| {
        u32::try_from(size)
            .ok()
            .filter(|size| (1..=65_535).contains(size))
    };
    Some(Size {
        chroma_format,
        bit_depth_luma: reader.ue()?.checked_add(8).filter(|depth| *depth <= 16)?,
        bit_depth_chroma: reader.ue()?.checked_add(8).filter(|depth| *depth <= 16)?,
        width: in_range(width)?,
        height: in_range(height)?,
    })
}

/// Passes over `scaling_list_data()` (7.3.4).
fn skip_scaling_lists(reader: &mut BitReader<'_>) -> Option<()> {
    for size in 0..4u32 {
        let step = if size == 3 { 3 } else { 1 };
        for _ in (0..6).step_by(step) {
            if !reader.flag()? {
                reader.ue()?;
                continue;
            }
            let coefficients = 64.min(1u32 << (4 + (size << 1)));
            if size > 1 {
                reader.se()?;
            }
            for _ in 0..coefficients {
                reader.se()?;
            }
        }
    }
    Some(())
}

/// The pictures a short-term reference picture set names, as distances
/// in picture order: all that is kept, since a later set may be coded as
/// changes to an earlier one.
#[derive(Default)]
struct PictureSet {
    before: Vec<i32>,
    after: Vec<i32>,
}

/// The most pictures one set may name: the decoded picture buffer holds
/// sixteen.
const MOST_PICTURES: usize = 16;

/// `st_ref_pic_set()` as a sequence parameter set holds it (7.3.7, with
/// the derivation of 7.4.8).
fn read_picture_set(reader: &mut BitReader<'_>, sets: &[PictureSet]) -> Option<PictureSet> {
    let predicted = !sets.is_empty() && reader.flag()?;
    let mut set = PictureSet::default();
    if !predicted {
        let before = reader.ue()? as usize;
        let after = reader.ue()? as usize;
        if before > MOST_PICTURES || after > MOST_PICTURES {
            return None;
        }
        let mut distance = 0i32;
        for _ in 0..before {
            distance -= i32::try_from(reader.ue()?)
                .ok()
                .filter(|step| *step < 1 << 15)?
                + 1;
            reader.skip(1)?;
            set.before.push(distance);
        }
        distance = 0;
        for _ in 0..after {
            distance += i32::try_from(reader.ue()?)
                .ok()
                .filter(|step| *step < 1 << 15)?
                + 1;
            reader.skip(1)?;
            set.after.push(distance);
        }
        return Some(set);
    }
    let reference = sets.last()?;
    let negative = reader.flag()?;
    let magnitude = i32::try_from(reader.ue()?)
        .ok()
        .filter(|step| *step < 1 << 15)?
        + 1;
    let shift = if negative { -magnitude } else { magnitude };
    // One flag pair for each picture of the reference set, and one for
    // the reference picture itself.
    let count = reference.before.len() + reference.after.len();
    let mut kept = Vec::with_capacity(count + 1);
    for _ in 0..=count {
        let used = reader.flag()?;
        kept.push(used || reader.flag()?);
    }
    let kept_before = |index: usize| kept.get(index).copied().unwrap_or(false);
    let kept_after = |index: usize| kept_before(reference.before.len() + index);
    for (index, distance) in reference.after.iter().enumerate().rev() {
        if distance + shift < 0 && kept_after(index) {
            set.before.push(distance + shift);
        }
    }
    if shift < 0 && kept_before(count) {
        set.before.push(shift);
    }
    for (index, distance) in reference.before.iter().enumerate() {
        if distance + shift < 0 && kept_before(index) {
            set.before.push(distance + shift);
        }
    }
    for (index, distance) in reference.before.iter().enumerate().rev() {
        if distance + shift > 0 && kept_before(index) {
            set.after.push(distance + shift);
        }
    }
    if shift > 0 && kept_before(count) {
        set.after.push(shift);
    }
    for (index, distance) in reference.after.iter().enumerate() {
        if distance + shift > 0 && kept_after(index) {
            set.after.push(distance + shift);
        }
    }
    if set.before.len() > MOST_PICTURES || set.after.len() > MOST_PICTURES {
        return None;
    }
    Some(set)
}

/// The fields between the bit depths and the usability information,
/// then the start of that when the set has one.
fn read_usability(reader: &mut BitReader<'_>, sub_layers_minus1: u32) -> Option<Usability> {
    let log2_order_count = reader.ue()?.checked_add(4).filter(|bits| *bits <= 16)?;
    let every_layer = reader.flag()?;
    let layers = if every_layer {
        sub_layers_minus1 + 1
    } else {
        1
    };
    for _ in 0..layers {
        reader.ue()?;
        reader.ue()?;
        reader.ue()?;
    }
    // Block sizes and transform depths.
    for _ in 0..6 {
        reader.ue()?;
    }
    if reader.flag()? && reader.flag()? {
        skip_scaling_lists(reader)?;
    }
    reader.skip(2)?;
    if reader.flag()? {
        reader.skip(8)?;
        reader.ue()?;
        reader.ue()?;
        reader.skip(1)?;
    }
    let short_term_sets = reader.ue()?;
    if short_term_sets > 64 {
        return None;
    }
    let mut sets: Vec<PictureSet> = Vec::new();
    for _ in 0..short_term_sets {
        let set = read_picture_set(reader, &sets)?;
        sets.push(set);
    }
    if reader.flag()? {
        let long_term = reader.ue()?;
        if long_term > 32 {
            return None;
        }
        for _ in 0..long_term {
            reader.skip(log2_order_count as usize + 1)?;
        }
    }
    reader.skip(2)?;
    if !reader.flag()? {
        return Some(Usability::default());
    }
    bits::read_usability(reader)
}

/// Reads a sequence parameter set NAL unit, its two header bytes
/// included.
pub(super) fn parse_sequence_set(nal: &[u8]) -> Result<SequenceSet, &'static str> {
    let rbsp = bits::unescape(nal.get(2..).unwrap_or(&[]), MOST_HEADER_BYTES);
    let mut reader = BitReader::new(&rbsp);
    let mut read_start = || -> Option<(u32, bool, [u8; PROFILE_BYTES])> {
        reader.skip(4)?;
        let sub_layers_minus1 = reader.bits(3)?;
        let temporal_nesting = reader.flag()?;
        let profile: [u8; PROFILE_BYTES] = rbsp.get(1..1 + PROFILE_BYTES)?.try_into().ok()?;
        reader.skip(8 * PROFILE_BYTES)?;
        skip_sub_layers(&mut reader, sub_layers_minus1)?;
        Some((sub_layers_minus1, temporal_nesting, profile))
    };
    let (sub_layers_minus1, temporal_nesting, profile) =
        read_start().ok_or("a sequence parameter set that is cut short")?;
    let size = read_size(&mut reader)
        .ok_or("a sequence parameter set that is damaged or states a size no picture has")?;
    // What is past the size is a help, not a need: a set this reader
    // cannot follow to its end leaves the picture without its colour.
    let usability = read_usability(&mut reader, sub_layers_minus1).unwrap_or_default();
    Ok(SequenceSet {
        profile,
        sub_layers: sub_layers_minus1 as u8 + 1,
        temporal_nesting,
        chroma_format: size.chroma_format,
        bit_depth_luma: size.bit_depth_luma,
        bit_depth_chroma: size.bit_depth_chroma,
        width: size.width,
        height: size.height,
        usability,
    })
}

/// The HEVCDecoderConfigurationRecord (ISO/IEC 14496-15, 8.3.3.1) of the
/// parameter sets, with four-byte NAL unit lengths, and the picture the
/// first sequence parameter set describes.
pub(super) fn configuration(sets: &Sets) -> Result<Config, String> {
    let first = sets
        .sequence
        .first()
        .ok_or("the HEVC stream has no sequence parameter set")?;
    let set =
        parse_sequence_set(first).map_err(|reason| format!("the HEVC stream has {reason}"))?;
    let mut record = vec![1];
    record.extend_from_slice(&set.profile);
    // No minimum spatial segmentation and no parallelism are claimed.
    record.extend_from_slice(&[0xF0, 0x00, 0xFC]);
    record.push(0xFC | set.chroma_format as u8);
    record.push(0xF8 | (set.bit_depth_luma - 8) as u8);
    record.push(0xF8 | (set.bit_depth_chroma - 8) as u8);
    // No average frame rate; the frame rate is not said to be constant.
    record.extend_from_slice(&[0, 0]);
    let nesting = u8::from(set.temporal_nesting);
    record.push((set.sub_layers.min(7) << 3) | (nesting << 2) | 3);
    let arrays = [
        (NAL_VIDEO_SET, &sets.video),
        (NAL_SEQUENCE_SET, &sets.sequence),
        (NAL_PICTURE_SET, &sets.picture),
    ];
    record.push(arrays.len() as u8);
    for (kind, units) in arrays {
        // The sets are also in the stream, and a later one may differ:
        // the arrays are not said to be complete.
        record.push(kind);
        record.extend_from_slice(&(units.len() as u16).to_be_bytes());
        for unit in units {
            record.extend_from_slice(&(unit.len() as u16).to_be_bytes());
            record.extend_from_slice(unit);
        }
    }
    let display_width = bits::display_width(set.width, set.usability.sample_aspect);
    Ok(Config {
        codec: Codec::Hevc,
        private: record,
        video: Some(Video {
            width: set.width,
            height: set.height,
            display_width,
            display_height: if display_width == 0 { 0 } else { set.height },
            colour: set.usability.colour,
            ..Video::default()
        }),
        audio: None,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::media::stream::Colour;

    /// x265's parameter sets for 320x240, Main profile, level 2
    /// (`tests/fixtures/ts/hevc-ac3.ts`).
    const VPS: [u8; 24] = [
        0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00,
        0x03, 0x00, 0x00, 0x03, 0x00, 0x3C, 0x95, 0x98, 0x09,
    ];
    pub(in crate::io::mpegts) const SPS_320X240: [u8; 42] = [
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x3C, 0xA0, 0x0A, 0x08, 0x0F, 0x16, 0x59, 0x59, 0xA4, 0x93, 0x2B, 0xC0, 0x5A,
        0x02, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x32, 0x10,
    ];
    const PPS: [u8; 7] = [0x44, 0x01, 0xC1, 0x72, 0xB4, 0x62, 0x40];

    /// x265's set for 720x576, Main 10, samples 16:11, with the BT.2020
    /// matrix and limited range stated, primaries and transfer left
    /// unspecified.
    const SPS_HDR: [u8; 45] = [
        0x42, 0x01, 0x01, 0x02, 0x20, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x5A, 0xA0, 0x05, 0xA2, 0x00, 0x90, 0x4D, 0x96, 0x56, 0x54, 0xA4, 0xC2, 0xF0,
        0x46, 0xA0, 0x40, 0x41, 0x20, 0x80, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0C, 0x84,
    ];

    #[test]
    fn a_sequence_set_gives_size_depth_and_profile() {
        let small = parse_sequence_set(&SPS_320X240).unwrap();
        assert_eq!((small.width, small.height), (320, 240));
        assert_eq!((small.chroma_format, small.bit_depth_luma), (1, 8));
        assert_eq!(small.profile, [1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 60]);
        assert_eq!((small.sub_layers, small.temporal_nesting), (1, true));
        let deep = parse_sequence_set(&SPS_HDR).unwrap();
        assert_eq!((deep.width, deep.height), (720, 576));
        assert_eq!((deep.bit_depth_luma, deep.bit_depth_chroma), (10, 10));
        assert_eq!(deep.profile[0], 2);
    }

    #[test]
    fn the_usability_information_is_reached_past_the_picture_sets() {
        let deep = parse_sequence_set(&SPS_HDR).unwrap();
        let colour = Colour {
            matrix: 9,
            transfer: 2,
            primaries: 2,
            range: 1,
        };
        assert_eq!(deep.usability.colour, Some(colour));
        assert_eq!(deep.usability.sample_aspect, Some((16, 11)));
    }

    #[test]
    fn a_sequence_set_cut_short_is_refused_or_loses_its_colour() {
        for length in 0..SPS_HDR.len() {
            match parse_sequence_set(&SPS_HDR[..length]) {
                Ok(set) => assert_eq!((set.width, set.height), (720, 576)),
                Err(_) => assert!(length < 30),
            }
        }
        // All ones: every Exp-Golomb code is zero, so no picture.
        assert!(parse_sequence_set(&[0xFF; 40]).is_err());
        assert!(parse_sequence_set(&[0x42, 0x01, 0x01]).is_err());
    }

    #[test]
    fn picture_sets_coded_as_changes_are_followed() {
        // Set 0: one picture before (distance 1), one after (distance
        // 1). Set 1: predicted from it, shifted by -1, keeping all
        // three candidates: -2 from the before, -1 from the shift; the
        // after lands on zero and is gone.
        let bits = [0b0100_1011, 0b1111_1111];
        let mut reader = BitReader::new(&bits);
        let first = read_picture_set(&mut reader, &[]).unwrap();
        assert_eq!(first.before, [-1]);
        assert_eq!(first.after, [1]);
        let sets = [first];
        let second = read_picture_set(&mut reader, &sets).unwrap();
        assert_eq!(second.before, [-1, -2]);
        assert!(second.after.is_empty());
        // Seventeen pictures before are more than a set holds.
        let many = [0b0000_1001, 0b0100_0000];
        assert!(read_picture_set(&mut BitReader::new(&many), &[]).is_none());
    }

    #[test]
    fn the_record_holds_the_three_sets() {
        let sets = Sets {
            video: vec![VPS.to_vec()],
            sequence: vec![SPS_320X240.to_vec()],
            picture: vec![PPS.to_vec()],
        };
        let config = configuration(&sets).unwrap();
        let record = &config.private;
        assert_eq!(record[..13], [1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 60]);
        assert_eq!(
            record[13..23],
            [0xF0, 0, 0xFC, 0xFD, 0xF8, 0xF8, 0, 0, 0x0F, 3]
        );
        assert_eq!(record[23..28], [32, 0, 1, 0, 24]);
        assert_eq!(record[28..52], VPS);
        assert_eq!(record[52..57], [33, 0, 1, 0, 42]);
        assert_eq!(record[57..99], SPS_320X240);
        assert_eq!(record[99..104], [34, 0, 1, 0, 7]);
        assert_eq!(record[104..], PPS);
        let video = config.video.unwrap();
        assert_eq!((video.width, video.height), (320, 240));
    }
}
