//! Where an AIFF or AIFF-C file's samples lie, found a chunk at a time
//! for the streaming decoder (`audio::decode::pcm`): the common chunk
//! and the sound chunk, in whichever order the file has them. Nothing
//! else is read.

use super::reader::{Shape, read_shape};
use crate::audio::decode::pcm::{Locate, Located};
use crate::audio::decode::{Bytes, DecodeError, PcmLayout};
use crate::audio::{AudioError, Notes};

/// The most bytes of a common chunk.
const MAX_COMMON_BYTES: u64 = 1 << 16;

/// The walk through an AIFF file's chunks.
#[derive(Default)]
pub struct AiffLocate {
    /// The next chunk's offset; zero before the file's header is read.
    at: u64,
    compressed: bool,
    shape: Option<Shape>,
    /// Where the samples start and the bytes the sound chunk has from
    /// there.
    data: Option<(u64, u64)>,
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl AiffLocate {
    pub fn new() -> AiffLocate {
        AiffLocate::default()
    }

    fn located(&self, length: u64) -> Option<Located> {
        let (Some(shape), Some((offset, declared))) = (self.shape, self.data) else {
            return None;
        };
        let frame_bytes = (shape.format.bytes() * usize::from(shape.channels)) as u64;
        let there = length.saturating_sub(offset);
        let wanted = shape.frames.saturating_mul(frame_bytes);
        Some(Located {
            container: "aiff",
            layout: PcmLayout {
                format: shape.format,
                bytes: shape.format.bytes(),
                endian: shape.endian,
                offset_binary: shape.offset_binary,
            },
            channels: shape.channels,
            sample_rate: shape.sample_rate,
            bits: shape.format.bits() as u16,
            offset,
            bytes: wanted.min(declared).min(there),
        })
    }
}

impl Locate for AiffLocate {
    fn step(&mut self, bytes: &mut Bytes) -> Result<Option<Located>, DecodeError> {
        let length = bytes.length();
        if self.at == 0 {
            let mut header = [0u8; 12];
            let got = bytes.read_at(0, &mut header)?;
            let compressed = &header[8..12] == b"AIFC";
            let form = &header[..4] == b"FORM" && (compressed || &header[8..12] == b"AIFF");
            if got < 12 || !form {
                return Err(DecodeError::NotAudio("not an AIFF file".to_string()));
            }
            self.compressed = compressed;
            self.at = 12;
            return Ok(None);
        }
        let mut chunk = [0u8; 8];
        let got = bytes.read_at(self.at, &mut chunk)?;
        if got < 8 {
            return Err(DecodeError::damaged(match self.shape {
                Some(_) => "the AIFF holds no samples",
                None => "the AIFF does not say what its samples are",
            }));
        }
        let identifier = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let size = u64::from(be32(&chunk, 4));
        let body_at = self.at + 8;
        match &identifier {
            b"SSND" if self.data.is_none() => {
                let mut offsets = [0u8; 8];
                bytes.exact_at(body_at, &mut offsets)?;
                let offset = u64::from(be32(&offsets, 0));
                let declared = size.saturating_sub(8 + offset);
                self.data = Some((body_at + 8 + offset, declared));
            }
            b"COMM" => {
                if self.shape.is_some() {
                    return Err(DecodeError::damaged("the AIFF has two common chunks"));
                }
                if size > MAX_COMMON_BYTES {
                    return Err(DecodeError::damaged(
                        "a chunk declares a size too large to hold",
                    ));
                }
                let mut body = vec![0u8; size as usize];
                bytes.exact_at(body_at, &mut body)?;
                let mut notes = Notes::default();
                let compressed = self.compressed;
                let shape = read_shape(&body, compressed, &mut notes).map_err(|error| {
                    let coding = body.get(18..22).filter(|_| compressed);
                    match (error, coding) {
                        (AudioError::Unsupported(message), Some(coding)) => {
                            let name = String::from_utf8_lossy(coding).trim().to_string();
                            DecodeError::unsupported(name, message)
                        }
                        (AudioError::Unsupported(message), None) => {
                            DecodeError::unsupported("pcm", message)
                        }
                        (other, _) => DecodeError::from(other),
                    }
                })?;
                self.shape = Some(shape);
            }
            _ => {}
        }
        self.at = body_at.saturating_add(size + (size & 1));
        Ok(self.located(length))
    }
}
