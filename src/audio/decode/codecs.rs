//! The packet decoders there are: each codec's own decoder
//! (`io::flac::decode`, `io::mp3::decode`, `audio::pcm`) behind
//! `PacketDecoder`. A new codec's lines go here and in
//! `super::decoder_for`.

use super::{Coding, DecodeError, PacketDecoder, PcmLayout, Planar, Setup, full_scale};
use crate::audio::pcm::{self, Packing};
use crate::audio::{MAX_CHANNELS, SampleFormat};
use crate::io::flac::decode::{Decoder as FlacFrames, FrameError, parse_header};
use crate::io::flac::meta::StreamInfo;
use crate::io::mp3::decode::Decoder as Mp3Frames;
use crate::io::mp3::header::Header as Mp3Header;

/// Uncompressed samples: a packet is whole frames.
pub struct PcmDecoder {
    layout: PcmLayout,
    sample_rate: u32,
    channels: u16,
    ints: Vec<i32>,
    floats: Vec<f32>,
    doubles: Vec<f64>,
}

impl PcmDecoder {
    fn frame_bytes(&self) -> usize {
        self.layout.bytes * usize::from(self.channels)
    }
}

impl PacketDecoder for PcmDecoder {
    fn new(setup: &Setup<'_>) -> Result<PcmDecoder, DecodeError> {
        let Coding::Pcm(layout) = setup.coding else {
            return Err(DecodeError::damaged("the stream is not uncompressed audio"));
        };
        let sound = match layout.format {
            SampleFormat::Int(bits) => {
                (1..=4).contains(&layout.bytes)
                    && bits >= 1
                    && usize::from(bits) <= layout.bytes * 8
            }
            SampleFormat::Float32 => layout.bytes == 4,
            SampleFormat::Float64 => layout.bytes == 8,
        };
        if !sound {
            return Err(DecodeError::unsupported(
                "pcm",
                format!(
                    "uncompressed samples of {} in {} bytes are not decoded",
                    layout.format, layout.bytes
                ),
            ));
        }
        if setup.channels == 0 || setup.channels > MAX_CHANNELS || setup.sample_rate == 0 {
            return Err(DecodeError::damaged(
                "the audio declares no channels, more than 255, or no sample rate",
            ));
        }
        Ok(PcmDecoder {
            layout: *layout,
            sample_rate: setup.sample_rate,
            channels: setup.channels,
            ints: Vec::new(),
            floats: Vec::new(),
            doubles: Vec::new(),
        })
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError> {
        let frame_bytes = self.frame_bytes();
        let whole = packet.len() - packet.len() % frame_bytes;
        let bytes = &packet[..whole];
        match self.layout.format {
            SampleFormat::Int(bits) => {
                let packing = Packing {
                    bytes: self.layout.bytes,
                    endian: self.layout.endian,
                    offset_binary: self.layout.offset_binary && self.layout.bytes == 1,
                    padding: (self.layout.bytes as u32 * 8).saturating_sub(u32::from(bits)),
                };
                self.ints.clear();
                pcm::unpack(bytes, packing, &mut self.ints);
                let scale = full_scale(u32::from(bits));
                out.spread(&self.ints, |sample| sample as f32 * scale);
            }
            SampleFormat::Float32 => {
                self.floats.clear();
                pcm::unpack_f32(bytes, self.layout.endian, &mut self.floats);
                out.spread(&self.floats, |sample| sample);
            }
            SampleFormat::Float64 => {
                self.doubles.clear();
                pcm::unpack_f64(bytes, self.layout.endian, &mut self.doubles);
                out.spread(&self.doubles, |sample| sample as f32);
            }
        }
        Ok(packet.len())
    }

    fn frames_in(&self, packet: &[u8]) -> Option<u32> {
        u32::try_from(packet.len() / self.frame_bytes()).ok()
    }

    fn reset(&mut self) {}
}

/// FLAC: a packet is a frame. The setup is STREAMINFO's 34 bytes, bare
/// or after `fLaC` and its block header.
pub struct FlacDecoder {
    info: StreamInfo,
    frames: FlacFrames,
    samples: Vec<i32>,
    scale: f32,
}

impl PacketDecoder for FlacDecoder {
    fn new(setup: &Setup<'_>) -> Result<FlacDecoder, DecodeError> {
        let body = match setup.private.strip_prefix(b"fLaC") {
            Some(blocks) => blocks.get(4..).unwrap_or(&[]),
            None => setup.private,
        };
        let info = StreamInfo::parse(body)?;
        if info.sample_rate == 0 || info.channels == 0 || !(4..=32).contains(&info.bits) {
            return Err(DecodeError::damaged(
                "the FLAC stream description declares no sample rate, no channels or no bits",
            ));
        }
        Ok(FlacDecoder {
            info,
            frames: FlacFrames::new(&info),
            samples: Vec::new(),
            scale: full_scale(u32::from(info.bits)),
        })
    }

    fn sample_rate(&self) -> u32 {
        self.info.sample_rate
    }

    fn channels(&self) -> u16 {
        u16::from(self.info.channels)
    }

    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError> {
        self.samples.clear();
        let frame = match self.frames.decode(packet, &mut self.samples) {
            Ok(frame) => frame,
            Err(FrameError::Incomplete) => return Err(DecodeError::Incomplete),
            Err(FrameError::Malformed(message)) => return Err(DecodeError::damaged(message)),
        };
        let scale = self.scale;
        out.spread(&self.samples, |sample| sample as f32 * scale);
        Ok(frame.bytes)
    }

    fn frames_in(&self, packet: &[u8]) -> Option<u32> {
        let header = parse_header(packet).ok()?;
        u32::try_from(header.block_size).ok()
    }

    fn reset(&mut self) {}
}

/// The frames before a seek point an MP3 decoder is run through: a
/// frame's data may start 511 bytes back (255 in MPEG-2), eleven of the
/// smallest frames, and the filters carry a frame more.
const MP3_WARMUP: u32 = 16;

/// MP3: a packet is a frame, header included. The channels are the
/// stream's first frame's; a frame of the other count is mixed to them,
/// as `read_mp3` does.
pub struct Mp3Decoder {
    frames: Mp3Frames,
    sample_rate: u32,
    channels: u16,
    samples: Vec<f32>,
}

/// The Layer III frame header at `at` in `packet`, when one is there.
fn frame_header(packet: &[u8], at: usize) -> Option<Mp3Header> {
    let field = packet.get(at..at.checked_add(4)?)?;
    let header = Mp3Header::parse([field[0], field[1], field[2], field[3]])?;
    (header.layer == 3).then_some(header)
}

/// What takes the decoder's 16-bit units to full scale at 1.0.
const MP3_SCALE: f32 = 1.0 / 32768.0;

impl PacketDecoder for Mp3Decoder {
    fn new(setup: &Setup<'_>) -> Result<Mp3Decoder, DecodeError> {
        if !(1..=2).contains(&setup.channels) || setup.sample_rate == 0 {
            return Err(DecodeError::damaged(
                "the MP3 stream declares no sample rate, or channels other than one or two",
            ));
        }
        Ok(Mp3Decoder {
            frames: Mp3Frames::new(),
            sample_rate: setup.sample_rate,
            channels: setup.channels,
            samples: Vec::new(),
        })
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError> {
        // A container's packet is a frame, or (MPEG-TS, a muxer that
        // packs them) several end to end: each is decoded.
        let mut at = 0;
        while let Some(header) = frame_header(packet, at) {
            let left = packet.len() - at;
            let length = header.frame_bytes().unwrap_or(left).min(left);
            let frame = &packet[at..at + length];
            at += length.max(1);
            self.samples.clear();
            self.frames.decode(&header, frame, &mut self.samples);
            let coded = header.channels();
            let wanted = usize::from(self.channels);
            if coded == wanted {
                out.spread(&self.samples, |sample| sample * MP3_SCALE);
            } else if coded == 1 {
                for channel in &mut out.channels {
                    channel.extend(self.samples.iter().map(|sample| sample * MP3_SCALE));
                }
            } else if let Some(channel) = out.channels.first_mut() {
                let pairs = self.samples.chunks_exact(2);
                channel.extend(pairs.map(|pair| (pair[0] + pair[1]) * 0.5 * MP3_SCALE));
            }
        }
        // What is no Layer III frame is stepped over: a container may
        // carry a stray packet, or bytes after the last frame.
        Ok(packet.len())
    }

    fn frames_in(&self, packet: &[u8]) -> Option<u32> {
        let mut at = 0;
        let mut frames = 0u32;
        while let Some(header) = frame_header(packet, at) {
            frames = frames.saturating_add(u32::try_from(header.samples()).ok()?);
            let Some(length) = header.frame_bytes() else {
                break;
            };
            at += length.max(1);
        }
        Some(frames)
    }

    fn reset(&mut self) {
        self.frames = Mp3Frames::new();
    }

    fn warmup(&self) -> u32 {
        MP3_WARMUP
    }
}
