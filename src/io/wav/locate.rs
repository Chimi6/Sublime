//! Where a WAV file's samples lie, found a chunk at a time for the
//! streaming decoder (`audio::decode::pcm`): the format chunk and the
//! data chunk, and for RF64 the wide size. Nothing else is read: the
//! tags, which may lie after gigabytes of samples, are a conversion's.

use super::FORMAT_EXTENSIBLE;
use super::reader::{Shape, format_name, read_shape};
use crate::audio::decode::pcm::{Locate, Located};
use crate::audio::decode::{Bytes, DecodeError, PcmLayout};
use crate::audio::pcm::Endian;
use crate::audio::{AudioError, SampleFormat};

/// The most bytes of a format chunk and of an RF64 size chunk.
const MAX_FORMAT_BYTES: u64 = 1 << 16;

/// The walk through a WAV file's chunks.
#[derive(Default)]
pub struct WavLocate {
    /// The next chunk's offset; zero before the file's header is read.
    at: u64,
    wide: bool,
    riff_size: u32,
    wide_data_size: Option<u64>,
    shape: Option<Shape>,
    /// Where the samples start and the bytes of them the chunk
    /// declares, when it does.
    data: Option<(u64, Option<u64>)>,
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The name of the codec a format chunk the reader refuses declares.
fn codec_name(body: &[u8]) -> String {
    let mut tag = if body.len() >= 2 { le16(body, 0) } else { 0 };
    if tag == FORMAT_EXTENSIBLE && body.len() >= 26 {
        tag = le16(body, 24);
    }
    match format_name(tag) {
        "a compressed format" => format!("wav format {tag:#06x}"),
        name => name.to_string(),
    }
}

impl WavLocate {
    pub fn new() -> WavLocate {
        WavLocate::default()
    }

    fn located(&self, length: u64) -> Result<Option<Located>, DecodeError> {
        let (Some(shape), Some((offset, declared))) = (self.shape, self.data) else {
            return Ok(None);
        };
        let there = length.saturating_sub(offset);
        let bytes = declared.map_or(there, |declared| declared.min(there));
        let format = match (shape.float, shape.container) {
            (true, 4) => SampleFormat::Float32,
            (true, _) => SampleFormat::Float64,
            (false, _) => SampleFormat::Int(shape.bits),
        };
        Ok(Some(Located {
            container: "wav",
            layout: PcmLayout {
                format,
                bytes: shape.container,
                endian: Endian::Little,
                offset_binary: shape.container == 1,
            },
            channels: shape.channels,
            sample_rate: shape.sample_rate,
            bits: format.bits() as u16,
            offset,
            bytes,
        }))
    }
}

impl Locate for WavLocate {
    fn step(&mut self, bytes: &mut Bytes) -> Result<Option<Located>, DecodeError> {
        let length = bytes.length();
        if self.at == 0 {
            let mut header = [0u8; 12];
            let got = bytes.read_at(0, &mut header)?;
            let wide = &header[..4] == b"RF64" || &header[..4] == b"BW64";
            if got < 12 || !(wide || &header[..4] == b"RIFF") || &header[8..12] != b"WAVE" {
                return Err(DecodeError::NotAudio("not a WAV file".to_string()));
            }
            self.wide = wide;
            self.riff_size = le32(&header, 4);
            self.at = 12;
            return Ok(None);
        }
        let mut chunk = [0u8; 8];
        let got = bytes.read_at(self.at, &mut chunk)?;
        if got < 8 {
            // The chunks are over, and one of the two was not among
            // them.
            return Err(DecodeError::damaged(match self.shape {
                Some(_) => "the WAV holds no samples",
                None => "the WAV does not say what its samples are",
            }));
        }
        let identifier = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let size = u64::from(le32(&chunk, 4));
        let body_at = self.at + 8;
        let mut next = body_at.saturating_add(size + (size & 1));
        match &identifier {
            b"data" if self.data.is_none() => {
                let unknown = size == u64::from(u32::MAX)
                    || (size == 0 && (self.riff_size == 0 || self.riff_size == u32::MAX));
                let declared = match (unknown, self.wide_data_size) {
                    (true, Some(wide_size)) if self.wide => Some(wide_size),
                    (true, _) => None,
                    (false, _) => Some(size),
                };
                self.data = Some((body_at, declared));
                next = match declared {
                    Some(declared) => body_at.saturating_add(declared.saturating_add(declared & 1)),
                    None => length,
                };
            }
            b"ds64" if self.wide => {
                if !(24..=MAX_FORMAT_BYTES).contains(&size) {
                    return Err(DecodeError::damaged(
                        "the RF64 size chunk is too short, or too large to hold",
                    ));
                }
                let mut body = vec![0u8; size as usize];
                bytes.exact_at(body_at, &mut body)?;
                let mut wide_size = [0u8; 8];
                wide_size.copy_from_slice(&body[8..16]);
                self.wide_data_size = Some(u64::from_le_bytes(wide_size));
            }
            b"fmt " => {
                if self.shape.is_some() {
                    return Err(DecodeError::damaged("the WAV has two format chunks"));
                }
                if size > MAX_FORMAT_BYTES {
                    return Err(DecodeError::damaged(
                        "a chunk declares a size too large to hold",
                    ));
                }
                let mut body = vec![0u8; size as usize];
                bytes.exact_at(body_at, &mut body)?;
                let shape = read_shape(&body).map_err(|error| match error {
                    AudioError::Unsupported(message) => {
                        DecodeError::unsupported(codec_name(&body), message)
                    }
                    other => DecodeError::from(other),
                })?;
                self.shape = Some(shape);
            }
            _ => {}
        }
        self.at = next;
        self.located(length)
    }
}
