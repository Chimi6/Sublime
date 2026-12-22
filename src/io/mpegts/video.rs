//! H.264 and HEVC access units: a PES packet's byte stream (NAL units
//! behind start codes) becomes one packet of NAL units behind four-byte
//! lengths, as MP4 and Matroska store them. The first parameter sets are
//! gathered into the stream's configuration.

use super::bits::AnnexB;
use super::{Frame, Output, avc, hevc};
use crate::media::stream::Notes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Standard {
    Avc,
    Hevc,
}

impl Standard {
    fn name(self) -> &'static str {
        match self {
            Standard::Avc => "H.264",
            Standard::Hevc => "HEVC",
        }
    }
}

/// The parameter sets a configuration is made from, each a whole NAL
/// unit.
#[derive(Debug, Default)]
pub(super) struct Sets {
    /// Video parameter sets: HEVC only.
    pub(super) video: Vec<Vec<u8>>,
    pub(super) sequence: Vec<Vec<u8>>,
    pub(super) picture: Vec<Vec<u8>>,
}

/// The most parameter sets of one kind a configuration holds, and the
/// most bytes of one: a record counts each length in sixteen bits.
const MOST_SETS: usize = 16;
const MOST_SET_BYTES: usize = 65_535;

fn keep(sets: &mut Vec<Vec<u8>>, unit: &[u8]) {
    let known = sets.iter().any(|set| set == unit);
    if !known && sets.len() < MOST_SETS && unit.len() <= MOST_SET_BYTES {
        sets.push(unit.to_vec());
    }
}

/// What a NAL unit is to this reader.
enum Unit {
    /// An access unit delimiter: dropped, since the packet is the unit.
    Delimiter,
    VideoSet,
    SequenceSet,
    PictureSet,
    /// A slice of a picture decoding can start at.
    Key,
    /// An H.264 SEI unit, which may mark a recovery point.
    Information,
    Other,
    /// Too short for its header.
    Stray,
}

/// The configuration record (`avcC`, or `hvcC` when `hevc`) of the stream
/// whose key frame `frame` is, in the byte stream form (NAL units behind
/// start codes) with its parameter sets in it, as an encoder hands one
/// out that was not asked for a record.
pub fn record_of(hevc: bool, frame: &[u8]) -> Result<Vec<u8>, String> {
    let standard = if hevc { Standard::Hevc } else { Standard::Avc };
    let mut parser = Parser::new(standard);
    for unit in AnnexB::new(frame) {
        match parser.classify(unit) {
            Unit::VideoSet => keep(&mut parser.sets.video, unit),
            Unit::SequenceSet => keep(&mut parser.sets.sequence, unit),
            Unit::PictureSet => keep(&mut parser.sets.picture, unit),
            _ => {}
        }
    }
    if !parser.has_sets() {
        return Err(format!(
            "the {} frame does not hold its parameter sets behind start codes (Annex B): give the stream's first key frame",
            standard.name()
        ));
    }
    let config = match standard {
        Standard::Avc => avc::configuration(&parser.sets),
        Standard::Hevc => hevc::configuration(&parser.sets),
    }?;
    Ok(config.private)
}

/// Turns one stream's access units into packets.
pub(super) struct Parser {
    standard: Standard,
    sets: Sets,
    configured: bool,
    /// The access units dropped before the configuration was known.
    skipped: u64,
}

impl Parser {
    pub(super) fn new(standard: Standard) -> Parser {
        Parser {
            standard,
            sets: Sets::default(),
            configured: false,
            skipped: 0,
        }
    }

    fn classify(&self, unit: &[u8]) -> Unit {
        match (self.standard, unit) {
            (Standard::Avc, [header, ..]) => match header & 0x1F {
                avc::NAL_DELIMITER => Unit::Delimiter,
                avc::NAL_SEQUENCE_SET => Unit::SequenceSet,
                avc::NAL_PICTURE_SET => Unit::PictureSet,
                avc::NAL_SLICE_IDR => Unit::Key,
                avc::NAL_SEI => Unit::Information,
                _ => Unit::Other,
            },
            (Standard::Hevc, [header, _, ..]) => match (header >> 1) & 0x3F {
                hevc::NAL_DELIMITER => Unit::Delimiter,
                hevc::NAL_VIDEO_SET => Unit::VideoSet,
                hevc::NAL_SEQUENCE_SET => Unit::SequenceSet,
                hevc::NAL_PICTURE_SET => Unit::PictureSet,
                kind if hevc::NAL_RANDOM_ACCESS.contains(&kind) => Unit::Key,
                _ => Unit::Other,
            },
            _ => Unit::Stray,
        }
    }

    /// Whether every kind of parameter set a configuration needs has
    /// been seen.
    fn has_sets(&self) -> bool {
        let needs_video_set = self.standard == Standard::Hevc;
        !self.sets.sequence.is_empty()
            && !self.sets.picture.is_empty()
            && !(needs_video_set && self.sets.video.is_empty())
    }

    /// One PES packet's payload, taken as one access unit shown at
    /// `pts`.
    pub(super) fn unit(
        &mut self,
        payload: &[u8],
        pts: i64,
        dts: Option<i64>,
        output: &mut Output,
        notes: &mut Notes,
    ) {
        let start = output.data.len();
        let mut keyframe = false;
        for unit in AnnexB::new(payload) {
            match self.classify(unit) {
                Unit::Delimiter | Unit::Stray => continue,
                Unit::VideoSet if !self.configured => keep(&mut self.sets.video, unit),
                Unit::SequenceSet if !self.configured => keep(&mut self.sets.sequence, unit),
                Unit::PictureSet if !self.configured => keep(&mut self.sets.picture, unit),
                Unit::Key => keyframe = true,
                Unit::Information if !keyframe => keyframe = avc::has_recovery_point(unit),
                _ => {}
            }
            // A PES packet is capped far below what four bytes count.
            let Ok(length) = u32::try_from(unit.len()) else {
                continue;
            };
            output.data.extend_from_slice(&length.to_be_bytes());
            output.data.extend_from_slice(unit);
        }
        if !self.configured && self.has_sets() {
            let built = match self.standard {
                Standard::Avc => avc::configuration(&self.sets),
                Standard::Hevc => hevc::configuration(&self.sets),
            };
            match built {
                Ok(config) => output.config = Some(config),
                Err(reason) => {
                    output.failed = Some(reason);
                    output.data.truncate(start);
                    return;
                }
            }
            self.configured = true;
            self.sets = Sets::default();
            if self.skipped > 0 {
                notes.warn(format!(
                    "{} {} frames before the stream's first parameter sets are dropped (nothing can decode them)",
                    self.skipped,
                    self.standard.name()
                ));
            }
        }
        if !self.configured {
            self.skipped += 1;
            output.data.truncate(start);
            return;
        }
        if output.data.len() == start {
            return;
        }
        output.frames.push(Frame {
            start,
            end: output.data.len(),
            pts,
            dts,
            duration: None,
            keyframe,
            carried: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::avc::tests::{PPS, SPS_1920X1080};
    use super::*;
    use crate::media::stream::Codec;

    fn annex_b(units: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for unit in units {
            bytes.extend_from_slice(&[0, 0, 0, 1]);
            bytes.extend_from_slice(unit);
        }
        bytes
    }

    fn prefixed(units: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for unit in units {
            bytes.extend_from_slice(&(unit.len() as u32).to_be_bytes());
            bytes.extend_from_slice(unit);
        }
        bytes
    }

    #[test]
    fn an_access_unit_becomes_length_prefixed_and_loses_its_delimiter() {
        let mut parser = Parser::new(Standard::Avc);
        let mut output = Output::default();
        let mut notes = Notes::default();
        let delimiter = [0x09, 0xF0];
        let slice = [0x41, 0x9A, 0x00, 0x00, 0x03, 0x00, 0x01];
        // A frame before any parameter set cannot be decoded.
        parser.unit(
            &annex_b(&[&delimiter, &slice]),
            10,
            None,
            &mut output,
            &mut notes,
        );
        assert!(output.frames.is_empty() && output.data.is_empty());
        let key = [0x65, 0x88, 0x80];
        let first = annex_b(&[&delimiter, &SPS_1920X1080, &PPS, &key]);
        parser.unit(&first, 20, Some(15), &mut output, &mut notes);
        let config = output.config.take().unwrap();
        assert_eq!(config.codec, Codec::H264);
        assert_eq!(config.video.unwrap().width, 1920);
        assert_eq!(output.frames.len(), 1);
        let frame = output.frames[0];
        assert!(frame.keyframe);
        assert_eq!((frame.pts, frame.dts), (20, Some(15)));
        assert_eq!(
            output.bytes(&frame),
            prefixed(&[&SPS_1920X1080, &PPS, &key])
        );
        assert_eq!(notes.warnings.len(), 1);
        output.clear();
        parser.unit(
            &annex_b(&[&delimiter, &slice]),
            30,
            None,
            &mut output,
            &mut notes,
        );
        assert!(!output.frames[0].keyframe);
        assert_eq!(output.data, prefixed(&[&slice]));
        // A recovery point of zero frames marks a key frame without IDR.
        output.clear();
        let recovery = [0x06, 6, 1, 0xC0, 0x80];
        parser.unit(
            &annex_b(&[&recovery, &slice]),
            40,
            None,
            &mut output,
            &mut notes,
        );
        assert!(output.frames[0].keyframe);
        // A payload of delimiters alone is no packet.
        output.clear();
        parser.unit(&annex_b(&[&delimiter]), 50, None, &mut output, &mut notes);
        assert!(output.frames.is_empty());
    }

    #[test]
    fn hevc_needs_all_three_sets_and_marks_random_access_pictures() {
        let mut parser = Parser::new(Standard::Hevc);
        let mut output = Output::default();
        let mut notes = Notes::default();
        let sequence = super::super::hevc::tests::SPS_320X240;
        let video_set = [0x40, 0x01, 0x0C];
        let picture_set = [0x44, 0x01, 0xC1];
        let key = [0x26, 0x01, 0xAF];
        let trailing = [0x02, 0x01, 0xD0];
        let delimiter = [0x46, 0x01, 0x50];
        let partial = annex_b(&[&sequence, &picture_set, &key]);
        parser.unit(&partial, 0, None, &mut output, &mut notes);
        assert!(output.frames.is_empty() && output.config.is_none());
        let whole = annex_b(&[&delimiter, &video_set, &key, &[0x02]]);
        parser.unit(&whole, 1, None, &mut output, &mut notes);
        let config = output.config.take().unwrap();
        assert_eq!(config.codec, Codec::Hevc);
        assert_eq!(config.video.unwrap().height, 240);
        assert!(output.frames[0].keyframe);
        assert_eq!(output.data, prefixed(&[&video_set, &key]));
        output.clear();
        parser.unit(&annex_b(&[&trailing]), 2, None, &mut output, &mut notes);
        assert!(!output.frames[0].keyframe);
    }

    #[test]
    fn a_record_comes_from_a_key_frame_or_not_at_all() {
        let mp4 = include_bytes!("../../../tests/fixtures/mp4/h264-aac.mp4");
        let at = mp4.windows(4).position(|kind| kind == b"avcC").unwrap();
        let size = u32::from_be_bytes(mp4[at - 4..at].try_into().unwrap()) as usize;
        let expected = &mp4[at + 4..at - 4 + size];
        let sequence_length = usize::from(expected[7]);
        let sequence = &expected[8..8 + sequence_length];
        let picture_length = usize::from(expected[10 + sequence_length]);
        let picture = &expected[11 + sequence_length..11 + sequence_length + picture_length];
        let frame = annex_b(&[&[9, 0xF0], sequence, picture, &[0x65, 0x88, 0x80]]);
        assert_eq!(record_of(false, &frame).unwrap(), expected);
        assert!(record_of(false, &annex_b(&[&[0x65, 0x88]])).is_err());
        assert!(record_of(true, &frame).is_err());
        for end in 0..frame.len() {
            let _ = record_of(false, &frame[..end]);
            let _ = record_of(true, &frame[..end]);
        }
    }

    #[test]
    fn a_stream_whose_picture_is_absurd_fails() {
        let mut parser = Parser::new(Standard::Avc);
        let mut output = Output::default();
        let mut notes = Notes::default();
        let absurd = super::super::avc::tests::baseline(70_000, 14);
        let unit = annex_b(&[&absurd, &PPS, &[0x65, 1]]);
        parser.unit(&unit, 0, None, &mut output, &mut notes);
        assert!(output.failed.is_some());
        assert!(output.frames.is_empty() && output.data.is_empty());
    }
}
