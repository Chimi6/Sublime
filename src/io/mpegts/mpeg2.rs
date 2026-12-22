//! MPEG-2 video (ISO/IEC 13818-2): a PES packet's payload is handed on
//! as it is. The sequence header gives the picture's size and is the
//! stream's configuration; the headers before a packet's first picture
//! say whether decoding can start there.

use super::bits::find_start_code;
use super::{Config, Frame, Output};
use crate::media::stream::{Codec, Notes, Video};

const CODE_PICTURE: u8 = 0x00;
const CODE_SEQUENCE: u8 = 0xB3;
const CODE_EXTENSION: u8 = 0xB5;
/// The start codes of a picture's slices.
const CODE_SLICES: std::ops::RangeInclusive<u8> = 0x01..=0xAF;

/// A picture coded without reference to another.
const PICTURE_INTRA: u8 = 1;

/// The most bytes a sequence header and its extensions take as a
/// configuration: two quantiser matrices and a few extensions come to a
/// few hundred.
const MOST_HEADER_BYTES: usize = 4096;

/// What the headers at the start of a payload say.
#[derive(Debug, Default, PartialEq, Eq)]
struct Headers {
    /// The sequence header and the extensions straight after it.
    sequence: Option<(usize, usize)>,
    keyframe: bool,
}

/// Reads the start codes up to the first picture's slices.
fn scan(payload: &[u8]) -> Headers {
    let mut headers = Headers::default();
    let mut sequence_start = None;
    let mut position = 0;
    while let Some(at) = find_start_code(payload, position) {
        let Some(&code) = payload.get(at + 3) else {
            break;
        };
        if code != CODE_EXTENSION {
            if let Some(start) = sequence_start.take() {
                headers.sequence = Some((start, at));
            }
        }
        match code {
            CODE_SEQUENCE => {
                headers.keyframe = true;
                if headers.sequence.is_none() {
                    sequence_start = Some(at);
                }
            }
            CODE_PICTURE => {
                // Ten bits of temporal reference, then the coding type.
                let kind = payload.get(at + 5).map(|byte| (byte >> 3) & 7);
                headers.keyframe |= kind == Some(PICTURE_INTRA);
                break;
            }
            code if CODE_SLICES.contains(&code) => break,
            _ => {}
        }
        position = at + 4;
    }
    if let Some(start) = sequence_start {
        headers.sequence = Some((start, payload.len()));
    }
    headers
}

/// The widths to heights a sequence header's aspect ratio code names,
/// for the picture as shown.
fn display_aspect(code: u8) -> Option<(u64, u64)> {
    match code {
        2 => Some((4, 3)),
        3 => Some((16, 9)),
        4 => Some((221, 100)),
        _ => None,
    }
}

/// The configuration a sequence header (with its extensions) gives.
fn configuration(header: &[u8]) -> Result<Config, String> {
    let fixed = header
        .get(4..8)
        .ok_or("the MPEG-2 video stream has a sequence header that is cut short")?;
    let mut width = (u32::from(fixed[0]) << 4) | u32::from(fixed[1] >> 4);
    let mut height = (u32::from(fixed[1] & 0x0F) << 8) | u32::from(fixed[2]);
    let aspect = fixed[3] >> 4;
    // A sequence extension holds two more bits of each size.
    let mut position = 4;
    while let Some(at) = find_start_code(header, position) {
        let extension = header.get(at + 4..at + 7).unwrap_or(&[]);
        if header.get(at + 3) == Some(&CODE_EXTENSION)
            && extension.len() == 3
            && extension[0] >> 4 == 1
        {
            width |= ((u32::from(extension[1]) & 1) << 13) | (u32::from(extension[2] >> 7) << 12);
            height |= u32::from((extension[2] >> 5) & 3) << 12;
            break;
        }
        position = at + 4;
    }
    if width == 0 || height == 0 || header.len() > MOST_HEADER_BYTES {
        return Err("the MPEG-2 video stream has a sequence header that states no picture".into());
    }
    let mut video = Video {
        width,
        height,
        ..Video::default()
    };
    if let Some((across, down)) = display_aspect(aspect) {
        let shown = (u64::from(height) * across + down / 2) / down;
        if shown != u64::from(width) && shown <= 65_535 {
            video.display_width = shown as u32;
            video.display_height = height;
        }
    }
    Ok(Config {
        codec: Codec::Mpeg2Video,
        private: header.to_vec(),
        video: Some(video),
        audio: None,
    })
}

/// Turns one stream's PES payloads into packets.
#[derive(Default)]
pub(super) struct Parser {
    configured: bool,
    /// The payloads dropped before the first sequence header.
    skipped: u64,
}

impl Parser {
    pub(super) fn unit(
        &mut self,
        payload: &[u8],
        pts: i64,
        dts: Option<i64>,
        output: &mut Output,
        notes: &mut Notes,
    ) {
        if payload.is_empty() {
            return;
        }
        let headers = scan(payload);
        if !self.configured {
            let header = headers
                .sequence
                .and_then(|(start, end)| payload.get(start..end));
            let Some(header) = header else {
                self.skipped += 1;
                return;
            };
            match configuration(header) {
                Ok(config) => output.config = Some(config),
                Err(reason) => {
                    output.failed = Some(reason);
                    return;
                }
            }
            self.configured = true;
            if self.skipped > 0 {
                notes.warn(format!(
                    "{} MPEG-2 video frames before the stream's first sequence header are dropped (nothing can decode them)",
                    self.skipped
                ));
            }
        }
        let start = output.data.len();
        output.data.extend_from_slice(payload);
        output.frames.push(Frame {
            start,
            end: output.data.len(),
            pts,
            dts,
            duration: None,
            keyframe: headers.keyframe,
            carried: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sequence header for 720x576 at 4:3, its sequence extension,
    /// a group header and an intra picture's header.
    const KEY_PICTURE: [u8; 38] = [
        0, 0, 1, 0xB3, 0x2D, 0x02, 0x40, 0x23, 0xFF, 0xFF, 0xE0, 0x18, // sequence
        0, 0, 1, 0xB5, 0x14, 0x8A, 0x00, 0x01, 0x00, 0x00, // extension
        0, 0, 1, 0xB8, 0x00, 0x08, 0x00, 0x40, // group
        0, 0, 1, 0x00, 0x00, 0x0F, 0xFF, 0xF8, // picture, type 1
    ];

    #[test]
    fn the_headers_before_a_picture_are_read() {
        let headers = scan(&KEY_PICTURE);
        assert_eq!(headers.sequence, Some((0, 22)));
        assert!(headers.keyframe);
        // A predicted picture (type 2) alone.
        let predicted = [0, 0, 1, 0x00, 0x00, 0x57, 0xFF, 0xF8, 0, 0, 1, 0x01, 0x12];
        assert_eq!(scan(&predicted), Headers::default());
        // A sequence header after the first slice is not looked for.
        let mut late = predicted.to_vec();
        late.extend_from_slice(&KEY_PICTURE);
        assert_eq!(scan(&late), Headers::default());
        assert_eq!(scan(&[0, 0, 1]), Headers::default());
    }

    #[test]
    fn the_sequence_header_is_the_configuration() {
        let mut parser = Parser::default();
        let mut output = Output::default();
        let mut notes = Notes::default();
        parser.unit(
            &[0, 0, 1, 0x00, 0x00, 0x57],
            0,
            None,
            &mut output,
            &mut notes,
        );
        assert!(output.frames.is_empty());
        parser.unit(&KEY_PICTURE, 3600, Some(0), &mut output, &mut notes);
        let config = output.config.take().unwrap();
        assert_eq!(config.private, KEY_PICTURE[..22]);
        let video = config.video.unwrap();
        assert_eq!((video.width, video.height), (720, 576));
        assert_eq!((video.display_width, video.display_height), (768, 576));
        assert!(output.frames[0].keyframe);
        assert_eq!(output.data, KEY_PICTURE);
        assert_eq!(notes.warnings.len(), 1);
    }

    #[test]
    fn a_sequence_header_without_a_picture_fails() {
        let mut parser = Parser::default();
        let mut output = Output::default();
        let mut notes = Notes::default();
        parser.unit(
            &[0, 0, 1, 0xB3, 0, 0, 0, 0x10, 0, 0, 1, 0xB8],
            0,
            None,
            &mut output,
            &mut notes,
        );
        assert!(output.failed.is_some());
        output.clear();
        parser.unit(&[0, 0, 1, 0xB3, 0x2D], 0, None, &mut output, &mut notes);
        assert!(output.failed.is_some());
    }
}
