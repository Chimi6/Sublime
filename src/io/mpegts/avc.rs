//! H.264 (ITU-T H.264, ISO/IEC 14496-10): what the sequence parameter
//! set says of the picture, the `avcC` record MP4 and Matroska keep the
//! parameter sets in, and the SEI message that marks a point decoding
//! can start from in a stream without IDR pictures.

use super::Config;
use super::bits::{self, BitReader, Usability};
use super::video::Sets;
use crate::media::stream::{Codec, Video};

pub(super) const NAL_SLICE_IDR: u8 = 5;
pub(super) const NAL_SEI: u8 = 6;
pub(super) const NAL_SEQUENCE_SET: u8 = 7;
pub(super) const NAL_PICTURE_SET: u8 = 8;
pub(super) const NAL_DELIMITER: u8 = 9;

/// The most bytes of a parameter set or SEI message looked into.
const MOST_HEADER_BYTES: usize = 8192;

/// The most macroblocks a picture may be across or down: 65 536 samples,
/// past every level's limit.
const MOST_MACROBLOCKS: u64 = 4096;

/// The profiles whose sequence parameter set states a chroma format and
/// bit depths (7.3.2.1.1).
const HIGH_PROFILES: [u8; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// What a sequence parameter set says that a container wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SequenceSet {
    pub(super) profile: u8,
    pub(super) compatibility: u8,
    pub(super) level: u8,
    pub(super) chroma_format: u32,
    pub(super) bit_depth_luma: u32,
    pub(super) bit_depth_chroma: u32,
    /// The picture's size with the cropping taken off.
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) usability: Usability,
}

/// Passes over one scaling list of `size` entries (7.3.2.1.1.1).
fn skip_scaling_list(reader: &mut BitReader<'_>, size: usize) -> Option<()> {
    let mut last = 8i64;
    let mut next = 8i64;
    for _ in 0..size {
        if next != 0 {
            let delta = i64::from(reader.se()?);
            next = (last + delta).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// Reads a sequence parameter set NAL unit, header byte included.
pub(super) fn parse_sequence_set(nal: &[u8]) -> Result<SequenceSet, &'static str> {
    const CUT_SHORT: &str = "a sequence parameter set that is cut short";
    let fixed = nal.get(1..4).ok_or(CUT_SHORT)?;
    let (profile, compatibility, level) = (fixed[0], fixed[1], fixed[2]);
    let rbsp = bits::unescape(nal.get(4..).unwrap_or(&[]), MOST_HEADER_BYTES);
    let mut reader = BitReader::new(&rbsp);
    let mut read = || -> Option<(SequenceSet, bool)> {
        let _identifier = reader.ue()?;
        let mut chroma_format = 1;
        let mut separate_planes = false;
        let mut bit_depth_luma = 8;
        let mut bit_depth_chroma = 8;
        if HIGH_PROFILES.contains(&profile) {
            chroma_format = reader.ue()?;
            if chroma_format > 3 {
                return None;
            }
            if chroma_format == 3 {
                separate_planes = reader.flag()?;
            }
            bit_depth_luma = reader.ue()?.checked_add(8).filter(|depth| *depth <= 14)?;
            bit_depth_chroma = reader.ue()?.checked_add(8).filter(|depth| *depth <= 14)?;
            reader.skip(1)?;
            if reader.flag()? {
                let lists = if chroma_format == 3 { 12 } else { 8 };
                for list in 0..lists {
                    if reader.flag()? {
                        skip_scaling_list(&mut reader, if list < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        let _log2_max_frame_number = reader.ue()?;
        match reader.ue()? {
            0 => {
                reader.ue()?;
            }
            1 => {
                reader.skip(1)?;
                reader.se()?;
                reader.se()?;
                let cycle = reader.ue()?;
                if cycle > 255 {
                    return None;
                }
                for _ in 0..cycle {
                    reader.se()?;
                }
            }
            _ => {}
        }
        let _reference_frames = reader.ue()?;
        reader.skip(1)?;
        let across = u64::from(reader.ue()?) + 1;
        let down = u64::from(reader.ue()?) + 1;
        let frames_only = reader.flag()?;
        if !frames_only {
            reader.skip(1)?;
        }
        reader.skip(1)?;
        // A field-coded stream counts its height in field map units.
        let field_factor: u64 = if frames_only { 1 } else { 2 };
        let down = down * field_factor;
        if across > MOST_MACROBLOCKS || down > MOST_MACROBLOCKS {
            return None;
        }
        let mut width = across * 16;
        let mut height = down * 16;
        if reader.flag()? {
            let (unit_across, unit_down) = match (chroma_format, separate_planes) {
                (1, _) => (2, 2 * field_factor),
                (2, _) => (2, field_factor),
                _ => (1, field_factor),
            };
            let left = u64::from(reader.ue()?);
            let right = u64::from(reader.ue()?);
            let top = u64::from(reader.ue()?);
            let bottom = u64::from(reader.ue()?);
            width = width.checked_sub((left + right) * unit_across)?;
            height = height.checked_sub((top + bottom) * unit_down)?;
        }
        let set = SequenceSet {
            profile,
            compatibility,
            level,
            chroma_format,
            bit_depth_luma,
            bit_depth_chroma,
            width: u32::try_from(width)
                .ok()
                .filter(|width| (1..=65_535).contains(width))?,
            height: u32::try_from(height)
                .ok()
                .filter(|height| (1..=65_535).contains(height))?,
            usability: Usability::default(),
        };
        Some((set, reader.flag()?))
    };
    let (mut set, has_usability) =
        read().ok_or("a sequence parameter set that is damaged or states a size no picture has")?;
    if has_usability {
        // What is past the size is a help, not a need: a VUI cut short
        // leaves the picture without its colour.
        set.usability = bits::read_usability(&mut reader).unwrap_or_default();
    }
    Ok(set)
}

/// Whether an SEI NAL unit holds a recovery point message that says
/// decoding from here is right at once (D.2.8): how a stream of open
/// groups of pictures, with no IDR pictures, marks where to start.
pub(super) fn has_recovery_point(nal: &[u8]) -> bool {
    const PAYLOAD_RECOVERY_POINT: u32 = 6;
    let rbsp = bits::unescape(nal.get(1..).unwrap_or(&[]), MOST_HEADER_BYTES);
    let mut rest = rbsp.as_slice();
    // Each message: a type and a size, each a run of 255s and a last
    // byte, then the payload. The trailing bits end the unit.
    while rest.len() > 2 {
        let mut fields = [0u32; 2];
        for field in &mut fields {
            loop {
                let Some((&byte, after)) = rest.split_first() else {
                    return false;
                };
                rest = after;
                *field = field.saturating_add(u32::from(byte));
                if byte != 0xFF {
                    break;
                }
            }
        }
        let [kind, size] = fields;
        let Some(payload) = rest.get(..size as usize) else {
            return false;
        };
        if kind == PAYLOAD_RECOVERY_POINT {
            return BitReader::new(payload).ue() == Some(0);
        }
        rest = rest.get(size as usize..).unwrap_or(&[]);
    }
    false
}

/// The AVCDecoderConfigurationRecord (ISO/IEC 14496-15, 5.3.3.1) of the
/// parameter sets, with four-byte NAL unit lengths, and the picture the
/// first sequence parameter set describes.
pub(super) fn configuration(sets: &Sets) -> Result<Config, String> {
    let first = sets
        .sequence
        .first()
        .ok_or("the H.264 stream has no sequence parameter set")?;
    let set =
        parse_sequence_set(first).map_err(|reason| format!("the H.264 stream has {reason}"))?;
    let mut record = vec![1, set.profile, set.compatibility, set.level, 0xFF];
    record.push(0xE0 | sets.sequence.len().min(31) as u8);
    for unit in sets.sequence.iter().take(31) {
        record.extend_from_slice(&(unit.len() as u16).to_be_bytes());
        record.extend_from_slice(unit);
    }
    record.push(sets.picture.len().min(255) as u8);
    for unit in sets.picture.iter().take(255) {
        record.extend_from_slice(&(unit.len() as u16).to_be_bytes());
        record.extend_from_slice(unit);
    }
    // Every profile but Baseline, Main and Extended states its chroma
    // format and bit depths after the parameter sets.
    if !matches!(set.profile, 66 | 77 | 88) {
        record.push(0xFC | set.chroma_format as u8);
        record.push(0xF8 | (set.bit_depth_luma - 8) as u8);
        record.push(0xF8 | (set.bit_depth_chroma - 8) as u8);
        record.push(0);
    }
    Ok(Config {
        codec: Codec::H264,
        private: record,
        video: Some(Video {
            width: set.width,
            height: set.height,
            display_width: bits::display_width(set.width, set.usability.sample_aspect),
            display_height: match bits::display_width(set.width, set.usability.sample_aspect) {
                0 => 0,
                _ => set.height,
            },
            colour: set.usability.colour,
            ..Video::default()
        }),
        audio: None,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::bits::tests::BitWriter;
    use super::*;
    use crate::media::stream::Colour;

    /// x264's sequence parameter set for 320x240, High profile, level
    /// 1.3 (`tests/fixtures/ts/h264-aac.ts`).
    pub(in crate::io::mpegts) const SPS_320X240: [u8; 23] = [
        0x67, 0x64, 0x00, 0x0D, 0xAC, 0xB4, 0x0A, 0x0F, 0xD8, 0x08, 0x80, 0x00, 0x00, 0x03, 0x00,
        0x80, 0x00, 0x00, 0x19, 0x07, 0x8A, 0x15, 0x50,
    ];

    /// The same picture with BT.709 colour stated in the VUI
    /// (`tests/fixtures/ts/h264-bframes-mp3.ts`).
    const SPS_BT709: [u8; 27] = [
        0x67, 0x64, 0x00, 0x0D, 0xAC, 0xD9, 0x41, 0x41, 0xFB, 0x01, 0x6A, 0x02, 0x02, 0x02, 0x80,
        0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x19, 0x07, 0x8A, 0x14, 0xCB,
    ];

    /// x264's set for 1920x1080, Constrained Baseline, level 4: 1088
    /// coded rows, eight cropped off the bottom.
    pub(in crate::io::mpegts) const SPS_1920X1080: [u8; 25] = [
        0x67, 0x42, 0xC0, 0x28, 0xDA, 0x01, 0xE0, 0x08, 0x9F, 0x97, 0x01, 0x10, 0x00, 0x00, 0x03,
        0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xF1, 0x83, 0x2A,
    ];

    /// x264's set for 720x576 with samples 16:11 (anamorphic PAL).
    const SPS_ANAMORPHIC: [u8; 24] = [
        0x67, 0x42, 0xC0, 0x1E, 0xDA, 0x02, 0xD0, 0x49, 0xB0, 0x41, 0x00, 0x00, 0x03, 0x00, 0x01,
        0x00, 0x00, 0x03, 0x00, 0x32, 0x0F, 0x16, 0x2E, 0xA0,
    ];

    pub(in crate::io::mpegts) const PPS: [u8; 4] = [0x68, 0xCE, 0x0F, 0xC8];

    /// A Baseline sequence parameter set for a picture of the given
    /// macroblocks, less one each way.
    pub(in crate::io::mpegts) fn baseline(across: u32, down: u32) -> Vec<u8> {
        // Set 0, frame numbers of 4 bits, picture order type 2, no
        // reference frames or gaps; frames only, no cropping, no VUI.
        let writer = BitWriter::default().ue(0).ue(0).ue(2).ue(0).bits(0, 1);
        let writer = writer.ue(across).ue(down).bits(0b1100, 4);
        [vec![0x67, 66, 0, 30], writer.finish()].concat()
    }

    #[test]
    fn a_sequence_set_gives_the_cropped_size() {
        let small = parse_sequence_set(&SPS_320X240).unwrap();
        assert_eq!((small.width, small.height), (320, 240));
        assert_eq!((small.profile, small.level), (100, 13));
        assert_eq!((small.chroma_format, small.bit_depth_luma), (1, 8));
        let full = parse_sequence_set(&SPS_1920X1080).unwrap();
        assert_eq!((full.width, full.height), (1920, 1080));
        assert_eq!((full.profile, full.level), (66, 40));
        let made = parse_sequence_set(&baseline(19, 14)).unwrap();
        assert_eq!((made.width, made.height), (320, 240));
    }

    #[test]
    fn the_usability_information_gives_colour_and_sample_shape() {
        let stated = parse_sequence_set(&SPS_BT709).unwrap();
        let colour = Colour {
            matrix: 1,
            transfer: 1,
            primaries: 1,
            range: 1,
        };
        assert_eq!(stated.usability.colour, Some(colour));
        assert_eq!(stated.usability.sample_aspect, None);
        let plain = parse_sequence_set(&SPS_320X240).unwrap();
        assert_eq!(plain.usability.colour, None);
        let wide = parse_sequence_set(&SPS_ANAMORPHIC).unwrap();
        assert_eq!((wide.width, wide.height), (720, 576));
        assert_eq!(wide.usability.sample_aspect, Some((16, 11)));
        // Aspect 1:1, no overscan, a video signal type: format 5,
        // limited range, primaries 9, transfer 16, matrix 9.
        let bits = [0x80, 0xB5, 9, 16, 9];
        let usability = bits::read_usability(&mut BitReader::new(&bits)).unwrap();
        let wide_gamut = Colour {
            matrix: 9,
            transfer: 16,
            primaries: 9,
            range: 1,
        };
        assert_eq!(usability.colour, Some(wide_gamut));
        assert_eq!(usability.sample_aspect, None);
    }

    #[test]
    fn a_sequence_set_cut_short_or_absurd_is_refused() {
        for length in 0..8 {
            assert!(parse_sequence_set(&SPS_1920X1080[..length]).is_err());
        }
        // Every other cut either reads or is refused: none panics.
        for length in 8..SPS_BT709.len() {
            let _ = parse_sequence_set(&SPS_BT709[..length]);
        }
        // 65 536 samples across, and Exp-Golomb codes with no end.
        assert!(parse_sequence_set(&baseline(4094, 14)).is_ok());
        assert!(parse_sequence_set(&baseline(4095, 14)).is_err());
        assert!(parse_sequence_set(&baseline(19, 70_000)).is_err());
        assert!(parse_sequence_set(&baseline(u32::MAX - 1, u32::MAX - 1)).is_err());
        let endless = [0x67, 66, 0, 30, 0xF4, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(parse_sequence_set(&endless).is_err());
        // Cropping that takes more than the picture.
        let writer = BitWriter::default().ue(0).ue(0).ue(2).ue(0).bits(0, 1);
        let writer = writer.ue(1).ue(1).bits(0b111, 3);
        let writer = writer.ue(40).ue(0).ue(0).ue(0).bits(0, 1);
        let cropped = [vec![0x67, 66, 0, 30], writer.finish()].concat();
        assert!(parse_sequence_set(&cropped).is_err());
    }

    #[test]
    fn the_record_holds_the_sets_and_the_picture() {
        let sets = Sets {
            video: Vec::new(),
            sequence: vec![SPS_1920X1080.to_vec()],
            picture: vec![PPS.to_vec()],
        };
        let config = configuration(&sets).unwrap();
        let record = &config.private;
        assert_eq!(record[..6], [1, 0x42, 0xC0, 0x28, 0xFF, 0xE1]);
        assert_eq!(record[6..8], [0, 25]);
        assert_eq!(record[8..33], SPS_1920X1080);
        assert_eq!(record[33..36], [1, 0, 4]);
        assert_eq!(record[36..], PPS);
        let video = config.video.unwrap();
        assert_eq!((video.width, video.height), (1920, 1080));
        assert_eq!((video.display_width, video.display_height), (0, 0));
        // A High profile record ends with the chroma format and depths.
        let high = Sets {
            video: Vec::new(),
            sequence: vec![SPS_320X240.to_vec()],
            picture: vec![PPS.to_vec()],
        };
        let record = configuration(&high).unwrap().private;
        assert_eq!(record[record.len() - 4..], [0xFD, 0xF8, 0xF8, 0]);
        let wide = Sets {
            video: Vec::new(),
            sequence: vec![SPS_ANAMORPHIC.to_vec()],
            picture: vec![PPS.to_vec()],
        };
        let video = configuration(&wide).unwrap().video.unwrap();
        assert_eq!((video.display_width, video.display_height), (1047, 576));
    }

    #[test]
    fn a_recovery_point_of_zero_frames_is_found() {
        // A user data message of two bytes, then a recovery point whose
        // recovery_frame_cnt is 0, then the trailing bits.
        let both = [0x06, 5, 2, 0xAA, 0xBB, 6, 1, 0xC0, 0x80];
        assert!(has_recovery_point(&both));
        // recovery_frame_cnt 1.
        assert!(!has_recovery_point(&[0x06, 6, 1, 0x40, 0x80]));
        // A size that passes the unit.
        assert!(!has_recovery_point(&[0x06, 6, 200, 0xC0, 0x80]));
        assert!(!has_recovery_point(&[0x06, 0xFF, 0xFF, 0xFF]));
        assert!(!has_recovery_point(&[0x06]));
    }
}
