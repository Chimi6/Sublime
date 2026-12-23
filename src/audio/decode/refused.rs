//! Audio refused by name. MPEG audio files of Layer I or II (`.mp2`,
//! `.mp1`) are told apart only for that: there is no decoder here for
//! them, but each is audio, and a host is owed the codec's name
//! (`codec-unsupported`) rather than "not audio". Each is described from
//! its first bytes (the rate and channels its header states, and a
//! length) so that a probe says what it is; decoding it fails on the
//! codec, as for AC-3 in Matroska. And the words for the codecs an ASF
//! file (`io::asf`) may hold that are not decoded.

use super::{Coding, DecodeError, Described, Packet, PacketDecoder, Packets};
use crate::io::mp3::header::{Header, Version};
use crate::io::wma::{WaveFormat, codec_name};

/// Bits a second of a Layer I frame, by bitrate index: MPEG-1, then
/// MPEG-2 and 2.5 (ISO/IEC 11172-3, 2.4.2.3; 13818-3, 2.4.2.3).
const LAYER1_KBPS: [[u32; 15]; 2] = [
    [
        0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
    ],
    [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
    ],
];

/// The same for Layer II.
const LAYER2_KBPS: [[u32; 15]; 2] = [
    [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
    ],
    [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
];

/// Frames a channel in a Layer I frame, and in a Layer II one.
const LAYER1_FRAMES: u32 = 384;
const LAYER2_FRAMES: u32 = 1152;

/// Consecutive frames a Layer I or II stream must show to be taken for
/// one: random bytes pass one header check often enough.
const FRAMES_TO_SNIFF: usize = 3;

/// A frame of MPEG audio Layer I or II: what its header says.
#[derive(Debug, Clone, Copy)]
struct Frame {
    header: Header,
    /// The whole frame's bytes (free format is not taken).
    length: usize,
}

fn frame_at(head: &[u8], at: usize) -> Option<Frame> {
    let bytes: [u8; 4] = head.get(at..at + 4)?.try_into().ok()?;
    let header = Header::parse(bytes)?;
    let table = match header.layer {
        1 => &LAYER1_KBPS,
        2 => &LAYER2_KBPS,
        _ => return None,
    };
    let row = usize::from(header.version != Version::Mpeg1);
    let bitrate = table[row][usize::from(header.bitrate_index)] * 1000;
    if bitrate == 0 {
        return None;
    }
    let rate = header.sample_rate();
    let padding = usize::from(header.padding);
    let length = if header.layer == 1 {
        (12 * bitrate / rate) as usize * 4 + padding * 4
    } else {
        (144 * bitrate / rate) as usize + padding
    };
    Some(Frame { header, length })
}

/// The first of `FRAMES_TO_SNIFF` Layer I or II frames that follow one
/// another in `head`, and where it starts; frames past `head`'s end are
/// taken on trust once one whole frame is seen.
fn layer12(head: &[u8]) -> Option<(usize, Frame)> {
    let mut at = 0;
    while at + 4 <= head.len() {
        let step = head[at..].iter().position(|byte| *byte == 0xFF)?;
        at += step;
        if let Some(first) = frame_at(head, at) {
            let mut next = at + first.length;
            let mut seen = 1;
            while seen < FRAMES_TO_SNIFF {
                if next + 4 > head.len() {
                    break;
                }
                let Some(frame) = frame_at(head, next) else {
                    break;
                };
                if !first.header.same_stream(&frame.header) {
                    break;
                }
                next += frame.length;
                seen += 1;
            }
            let ran_out = next + 4 > head.len() && seen >= 2;
            if seen >= FRAMES_TO_SNIFF || ran_out {
                return Some((at, first));
            }
        }
        at += 1;
    }
    None
}

/// Whether `head` (a file's start, past any ID3 tag) is MPEG audio of
/// Layer I or II.
pub fn sniff_mpeg(head: &[u8]) -> bool {
    layer12(head).is_some()
}

/// A file described from its head and never decoded.
pub struct Refused {
    described: Described,
}

impl Refused {
    /// The description of `head`, the start of a file of `length` bytes
    /// whose audio starts at `start` (past an ID3 tag): MPEG audio of
    /// Layer I or II. `None` when it is not.
    pub fn sniff(head: &[u8], start: usize, length: u64) -> Option<Refused> {
        let rest = head.get(start..)?;
        let (at, frame) = layer12(rest)?;
        let header = frame.header;
        let (codec, frames_each) = if header.layer == 1 {
            ("mp1", LAYER1_FRAMES)
        } else {
            ("mp2", LAYER2_FRAMES)
        };
        let audio_bytes = length.saturating_sub((start + at) as u64);
        let sample_rate = header.sample_rate();
        // The first frame's length taken for every frame: an estimate.
        let frames = audio_bytes / frame.length.max(1) as u64 * u64::from(frames_each);
        Some(Refused {
            described: Described {
                container: codec,
                coding: Coding::Other(codec.to_string()),
                private: Vec::new(),
                sample_rate,
                channels: u16::try_from(header.channels()).unwrap_or(2),
                bits: None,
                lead: 0,
                frames: None,
                duration: Some(frames as f64 / f64::from(sample_rate.max(1))),
                estimated: true,
                start_us: None,
            },
        })
    }

    fn refusal(&self) -> DecodeError {
        let coding = &self.described.coding;
        let message = words(coding.name(), &self.described.private)
            .unwrap_or_else(|| format!("{} audio is not decoded here", coding.name()));
        DecodeError::unsupported(coding.name(), message)
    }
}

/// Why a codec this module names is not decoded, in words: for
/// `decoder_for`, which refuses it. `private` is what the description
/// carries (an ASF stream's WAVEFORMATEX). `None` for another codec.
pub fn words(codec: &str, private: &[u8]) -> Option<String> {
    let what = match codec {
        "mp1" => "MPEG audio Layer I".to_string(),
        "mp2" => "MPEG audio Layer II".to_string(),
        "wma" => {
            let named = WaveFormat::parse(private).and_then(|format| codec_name(format.tag));
            format!("{} (WMA)", named.unwrap_or("Windows Media Audio"))
        }
        "wma-drm" => {
            return Some(
                "the file is protected: its sound is encrypted (Windows Media DRM), and only the player that holds its licence can decode it"
                    .to_string(),
            );
        }
        "asf" => "Audio in an ASF file of a codec other than WMA".to_string(),
        _ => return None,
    };
    Some(format!("{what} is not decoded here"))
}

impl Packets for Refused {
    fn open(&mut self) -> Result<Described, DecodeError> {
        Ok(self.described.clone())
    }

    fn seek(&mut self, _frame: u64, _decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        Err(self.refusal())
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        Err(self.refusal())
    }

    fn advance(&mut self, _taken: usize) -> Result<(), DecodeError> {
        Err(self.refusal())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_two_stream_is_told_apart_and_a_layer_three_one_is_not() {
        // MPEG-1 Layer II, 128 kb/s, 48 kHz, stereo: 384-byte frames.
        let mut stream = Vec::new();
        for _ in 0..4 {
            let mut frame = vec![0u8; 384];
            frame[..4].copy_from_slice(&[0xFF, 0xFD, 0x84, 0x04]);
            stream.extend(frame);
        }
        let refused =
            Refused::sniff(&stream, 0, stream.len() as u64).map(|refused| refused.described);
        let described = refused.as_ref().map(|described| {
            (
                described.coding.name().to_string(),
                described.sample_rate,
                described.channels,
            )
        });
        assert_eq!(described, Some(("mp2".to_string(), 48000, 2)));
        // The same frames as Layer III are not this module's.
        for frame in stream.chunks_mut(384) {
            frame[1] = 0xFB;
        }
        assert!(!sniff_mpeg(&stream));
        assert!(Refused::sniff(&[0u8; 64], 0, 64).is_none());
    }
}
