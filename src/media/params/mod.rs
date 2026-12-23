//! What a coded stream says of itself: the parameter sets of H.264 and
//! HEVC, the sequence header of AV1, the frame header and configuration
//! record of VP9, and AAC's setup, read as far as a player's questions
//! go (profile, level, bit depth, chroma, colour, picture size, how far
//! pictures are reordered), and the first bytes of a coded picture read
//! for what kind of picture it is. Nothing here decodes a picture.
//!
//! The codec strings are RFC 6381's, in the forms WebCodecs takes.

pub mod aac;
pub mod av1;
pub mod bits;
pub mod h264;
pub mod hevc;
pub mod vp9;

use super::{Codec, MediaError};

/// How a picture's chroma is sampled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Chroma {
    /// No chroma at all.
    Mono,
    #[default]
    C420,
    C422,
    C444,
}

impl Chroma {
    pub fn name(self) -> &'static str {
        match self {
            Chroma::Mono => "400",
            Chroma::C420 => "420",
            Chroma::C422 => "422",
            Chroma::C444 => "444",
        }
    }

    /// From the `chroma_format_idc` of H.264 and HEVC.
    pub fn from_idc(idc: u32) -> Chroma {
        match idc {
            0 => Chroma::Mono,
            2 => Chroma::C422,
            3 => Chroma::C444,
            _ => Chroma::C420,
        }
    }
}

/// A stream's colour, as H.273 code points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
    pub full_range: bool,
}

impl Colour {
    /// A track's colour from its container's word (`stated`) and its
    /// stream's (`own`). The container's wins, field by field, whatever
    /// the container: it is what players take first, and what a file
    /// is corrected with when its stream is wrong. The stream's stands
    /// for each field the container leaves out.
    pub fn settle(stated: Option<super::stream::Colour>, own: Option<Colour>) -> Option<Colour> {
        let Some(stated) = stated.filter(|stated| stated.states()) else {
            return own;
        };
        let [matrix, transfer, primaries] = stated.codes();
        Some(Colour {
            primaries: primaries.or(own.map(|own| own.primaries)).unwrap_or(2),
            transfer: transfer.or(own.map(|own| own.transfer)).unwrap_or(2),
            matrix: matrix.or(own.map(|own| own.matrix)).unwrap_or(2),
            full_range: stated
                .full_range()
                .or(own.map(|own| own.full_range))
                .unwrap_or(false),
        })
    }
}

/// The display a picture was graded on (SMPTE ST 2086): the chromaticity
/// of its red, green and blue primaries and of its white point, and its
/// brightest and darkest light in candelas a square metre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mastering {
    pub red: [f64; 2],
    pub green: [f64; 2],
    pub blue: [f64; 2],
    pub white: [f64; 2],
    pub brightest: f64,
    pub darkest: f64,
}

impl Mastering {
    /// From the mastering display colour volume message of H.264 and
    /// HEVC and the `mdcv` box: green, blue, red, then white, in units
    /// of 0.00002, and the two luminances in units of 0.0001.
    pub fn from_sei(payload: &[u8]) -> Option<Mastering> {
        let field = |at: usize| -> Option<f64> {
            let bytes = payload.get(at..at + 2)?;
            Some(f64::from(u16::from_be_bytes([bytes[0], bytes[1]])) / 50000.0)
        };
        let light = |at: usize| -> Option<f64> {
            let bytes = payload.get(at..at + 4)?;
            let value = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Some(f64::from(value) / 10000.0)
        };
        Some(Mastering {
            green: [field(0)?, field(2)?],
            blue: [field(4)?, field(6)?],
            red: [field(8)?, field(10)?],
            white: [field(12)?, field(14)?],
            brightest: light(16)?,
            darkest: light(20)?,
        })
    }

    /// From AV1's metadata and the `SmDm` box: red, green, blue, then
    /// white, as 0.16 fixed point, the brightest light as 24.8 and the
    /// darkest as 18.14.
    pub fn from_fixed(payload: &[u8]) -> Option<Mastering> {
        let field = |at: usize| -> Option<f64> {
            let bytes = payload.get(at..at + 2)?;
            Some(f64::from(u16::from_be_bytes([bytes[0], bytes[1]])) / 65536.0)
        };
        let light = |at: usize, scale: f64| -> Option<f64> {
            let bytes = payload.get(at..at + 4)?;
            let value = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            Some(f64::from(value) / scale)
        };
        Some(Mastering {
            red: [field(0)?, field(2)?],
            green: [field(4)?, field(6)?],
            blue: [field(8)?, field(10)?],
            white: [field(12)?, field(14)?],
            brightest: light(16, 256.0)?,
            darkest: light(20, 16384.0)?,
        })
    }

    /// The ten numbers in the order a page and Matroska have them: red,
    /// green, blue and white (x, then y), the brightest and the darkest
    /// light. `None` where one is not a number, or a chromaticity or a
    /// light is outside what the boxes hold.
    pub fn from_values(values: [f64; 10]) -> Option<Mastering> {
        let [
            red_x,
            red_y,
            green_x,
            green_y,
            blue_x,
            blue_y,
            white_x,
            white_y,
            brightest,
            darkest,
        ] = values;
        let chromaticities = values
            .iter()
            .take(8)
            .all(|value| (0.0..=1.0).contains(value));
        let lights = [brightest, darkest]
            .iter()
            .all(|value| (0.0..=100_000.0).contains(value));
        (chromaticities && lights).then_some(Mastering {
            red: [red_x, red_y],
            green: [green_x, green_y],
            blue: [blue_x, blue_y],
            white: [white_x, white_y],
            brightest,
            darkest,
        })
    }

    /// `from_values`' ten numbers.
    pub fn values(&self) -> [f64; 10] {
        [
            self.red[0],
            self.red[1],
            self.green[0],
            self.green[1],
            self.blue[0],
            self.blue[1],
            self.white[0],
            self.white[1],
            self.brightest,
            self.darkest,
        ]
    }

    /// The payload `from_sei` reads (`mdcv`).
    pub fn to_sei(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        for point in [self.green, self.blue, self.red, self.white] {
            for value in point {
                out.extend_from_slice(&((value * 50000.0).round() as u16).to_be_bytes());
            }
        }
        for light in [self.brightest, self.darkest] {
            out.extend_from_slice(&((light * 10000.0).round() as u32).to_be_bytes());
        }
        out
    }

    /// The payload `from_fixed` reads (`SmDm`, after its version and
    /// flags).
    pub fn to_fixed(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        for point in [self.red, self.green, self.blue, self.white] {
            for value in point {
                out.extend_from_slice(&((value * 65536.0).round() as u16).to_be_bytes());
            }
        }
        out.extend_from_slice(&((self.brightest * 256.0).round() as u32).to_be_bytes());
        out.extend_from_slice(&((self.darkest * 16384.0).round() as u32).to_be_bytes());
        out
    }
}

/// The brightest pixel and the brightest frame average of a stream, in
/// candelas a square metre (CTA-861.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Light {
    pub max_cll: u16,
    pub max_fall: u16,
}

impl Light {
    pub fn from_bytes(payload: &[u8]) -> Option<Light> {
        let bytes = payload.get(..4)?;
        Some(Light {
            max_cll: u16::from_be_bytes([bytes[0], bytes[1]]),
            max_fall: u16::from_be_bytes([bytes[2], bytes[3]]),
        })
    }

    /// The four bytes `from_bytes` reads.
    pub fn to_bytes(&self) -> [u8; 4] {
        let [cll_high, cll_low] = self.max_cll.to_be_bytes();
        let [fall_high, fall_low] = self.max_fall.to_be_bytes();
        [cll_high, cll_low, fall_high, fall_low]
    }
}

/// What a stream's own headers say of it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stream {
    /// The RFC 6381 codec string (`avc1.640028`).
    pub codec_string: String,
    pub profile: String,
    /// The level times ten: 41 is level 4.1.
    pub level_tenths: u16,
    pub bit_depth: u8,
    pub chroma: Chroma,
    pub interlaced: bool,
    /// The picture's size after cropping; zero when the headers at hand
    /// do not say.
    pub width: u32,
    pub height: u32,
    /// The shape of a pixel, width to height, when the stream states it.
    pub pixel_aspect: Option<(u32, u32)>,
    pub colour: Option<Colour>,
    /// The most pictures that may come before a picture in decoding
    /// order and after it in output order, when the stream states it.
    pub reorder: Option<u32>,
    pub mastering: Option<Mastering>,
    pub light: Option<Light>,
    /// The bits of a chroma sample (H.264, HEVC), when read.
    pub chroma_depth: u8,
    /// The most reference pictures held (H.264's `max_num_ref_frames`,
    /// HEVC's picture buffer).
    pub reference_frames: Option<u32>,
    /// H.264's `pic_order_cnt_type`.
    pub order_type: Option<u8>,
    /// The numbers of the first sequence and picture parameter sets.
    pub sps_id: Option<u32>,
    pub pps_id: Option<u32>,
    /// H.264: whether slices are coded with CABAC (else CAVLC).
    pub cabac: Option<bool>,
    /// The bytes of a NAL unit's length in a sample (H.264, HEVC).
    pub length_size: u8,
    /// The highest temporal sub-layer (HEVC).
    pub top_layer: u8,
    /// AV1: every frame is a still picture with a reduced header.
    pub reduced_header: bool,
}

/// What `config` (in the form `media::Codec` gives for the codec) says
/// of a stream stored under the sample entry type `entry` (`avc1`,
/// `hev1`); a description with only the codec string where the
/// configuration is missing or cut short.
pub fn describe(codec: &Codec, config: &[u8], entry: &[u8; 4]) -> Stream {
    match codec {
        Codec::H264 => h264::describe(config, entry),
        Codec::Hevc => hevc::describe(config, entry),
        Codec::Av1 => av1::describe(config),
        Codec::Vp9 => vp9::describe(config),
        Codec::Vp8 => Stream {
            codec_string: "vp8".to_string(),
            bit_depth: 8,
            ..Stream::default()
        },
        _ => Stream::default(),
    }
}

/// The RFC 6381 string of an audio or text codec; empty for one that
/// has none.
pub fn audio_string(codec: &Codec, config: &[u8]) -> String {
    match codec {
        Codec::Aac => format!(
            "mp4a.40.{}",
            aac::setup(config).map_or(2, |setup| setup.object)
        ),
        Codec::Mp3 => "mp3".to_string(),
        Codec::Opus => "opus".to_string(),
        Codec::Flac => "flac".to_string(),
        Codec::Alac => "alac".to_string(),
        Codec::Vorbis => "vorbis".to_string(),
        Codec::Ac3 => "ac-3".to_string(),
        Codec::Eac3 => "ec-3".to_string(),
        Codec::Pcm {
            bits,
            float,
            big_endian,
        } => match (float, bits, big_endian) {
            (true, 32, false) => "pcm-f32".to_string(),
            (false, 8, _) => "pcm-u8".to_string(),
            (false, 16, false) => "pcm-s16".to_string(),
            (false, 24, false) => "pcm-s24".to_string(),
            (false, 32, false) => "pcm-s32".to_string(),
            _ => String::new(),
        },
        Codec::WebVtt => "wvtt".to_string(),
        Codec::Text => "tx3g".to_string(),
        _ => String::new(),
    }
}

/// Reads of one sample's bytes, by position in the sample: what a
/// picture's kind is read through, a few bytes at a time, so that a
/// sample of megabytes costs its first hundreds of bytes.
pub struct SampleBytes<'a> {
    pub size: u64,
    pub read: &'a mut ReadAt<'a>,
}

/// A read of a sample's bytes at a position in it, into a buffer.
pub type ReadAt<'a> = dyn FnMut(u64, &mut [u8]) -> Result<(), MediaError> + 'a;

impl SampleBytes<'_> {
    /// The `count` bytes at `at`, or as many as the sample has there.
    pub fn at(&mut self, at: u64, count: usize) -> Result<Vec<u8>, MediaError> {
        let left = self.size.saturating_sub(at);
        let count = usize::try_from(left).map_or(count, |left| left.min(count));
        let mut bytes = vec![0u8; count];
        if count > 0 {
            (self.read)(at, &mut bytes)?;
        }
        Ok(bytes)
    }
}

/// The kind of the picture in a sample of `codec`, as index flags
/// (`media::index`: `SYNC`, `OPEN`, `LEADING`, `DISPOSABLE`, `DAMAGED`),
/// read from the sample's first bytes; `None` for a codec whose samples
/// say nothing the container does not.
pub fn classify(
    codec: &Codec,
    stream: &Stream,
    sample: &mut SampleBytes<'_>,
) -> Result<Option<u8>, MediaError> {
    Ok(match codec {
        Codec::H264 => Some(h264::classify(stream, sample)?),
        Codec::Hevc => Some(hevc::classify(stream, sample)?),
        Codec::Av1 => Some(av1::classify(stream, sample)?),
        Codec::Vp9 => Some(vp9::classify(sample)?),
        _ => None,
    })
}

/// Whether `classify` reads the samples of `codec`.
pub fn classifies(codec: &Codec) -> bool {
    matches!(codec, Codec::H264 | Codec::Hevc | Codec::Av1 | Codec::Vp9)
}

/// The high dynamic range messages before the first slice of a sample
/// of length-prefixed NAL units (`head`: its first bytes).
pub fn read_unit_light(head: &[u8], hevc: bool, stream: &mut Stream) {
    let prefix = usize::from(stream.length_size.clamp(1, 4));
    let mut at = 0usize;
    while let Some(length) = head.get(at..at + prefix) {
        let length = length
            .iter()
            .fold(0usize, |sum, byte| sum << 8 | usize::from(*byte));
        let body = at + prefix;
        let Some(unit) = head.get(body..body.saturating_add(length)) else {
            break;
        };
        let Some(&first) = unit.first() else {
            break;
        };
        let (message, slice, header) = if hevc {
            let kind = (first >> 1) & 0x3F;
            (kind == 39, kind < 32, 2)
        } else {
            let kind = first & 31;
            (kind == 6, (1..=5).contains(&kind), 1)
        };
        if slice {
            break;
        }
        if message && let Some(payload) = unit.get(header..) {
            h264::read_light(&bits::rbsp(payload), stream);
        }
        at = body + length;
    }
}
