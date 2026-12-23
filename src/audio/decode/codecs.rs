//! The packet decoders there are: each codec's own decoder
//! (`io::flac::decode`, `io::mp3::decode`, `audio::pcm`, `io::aac`,
//! `io::alac`, `io::wma`, `io::vorbis`, `io::opus`) behind
//! `PacketDecoder`. A new codec's lines go here and in
//! `super::decoder_for`.

use super::{Coding, DecodeError, PacketDecoder, PcmLayout, Planar, Setup, full_scale};
use crate::audio::AudioError;
use crate::audio::pcm::{self, Packing};
use crate::audio::{Layout, MAX_CHANNELS, SampleFormat};
use crate::io::aac::{self, AdtsHeader};
use crate::io::alac;
use crate::io::flac::decode::{Decoder as FlacFrames, FrameError, parse_header};
use crate::io::flac::meta::StreamInfo;
use crate::io::mp3::decode::Decoder as Mp3Frames;
use crate::io::mp3::header::Header as Mp3Header;
use crate::io::opus;
use crate::io::vorbis::wav_order;
use crate::io::wma;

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
            let coded = header.channels();
            let wanted = usize::from(self.channels);
            if coded == wanted && out.channels.len() == coded {
                // Straight into the planes, then to full scale at 1.0.
                let start = out.frames();
                self.frames.decode_planar(&header, frame, &mut out.channels);
                for channel in &mut out.channels {
                    for sample in channel.iter_mut().skip(start) {
                        *sample *= MP3_SCALE;
                    }
                }
                continue;
            }
            self.samples.clear();
            self.frames.decode(&header, frame, &mut self.samples);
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

/// The frames before a seek point an AAC decoder is run through: one
/// for the transform's overlap and the window shape, one more to spare.
const AAC_WARMUP: u32 = 2;

/// With band replication: its filterbanks, envelopes, chirp factors
/// and parametric stereo's delays and smoothing settle over a few
/// frames more.
const HE_AAC_WARMUP: u32 = 6;

/// AAC-LC and HE-AAC (band replication and parametric stereo, at twice
/// the core's rate), the setup settled by the stream's first packet
/// where it leaves that to the stream (`aac_settled`, which the packet
/// sources run). A packet that cannot be decoded is silence of its
/// length, as the conversion makes it.
pub struct AacDecoder {
    decoder: aac::Decoder,
    adts: bool,
    planes: Vec<Vec<f32>>,
    damaged: u64,
}

impl PacketDecoder for AacDecoder {
    fn new(setup: &Setup<'_>) -> Result<AacDecoder, DecodeError> {
        let Coding::Aac { adts } = setup.coding else {
            return Err(DecodeError::damaged("the stream is not AAC"));
        };
        let decoder =
            aac::Decoder::new(setup.private).map_err(|error| codec_error("aac", error))?;
        let planes = vec![Vec::new(); usize::from(decoder.channels())];
        Ok(AacDecoder {
            decoder,
            adts: *adts,
            planes,
            damaged: 0,
        })
    }

    fn sample_rate(&self) -> u32 {
        self.decoder.sample_rate()
    }

    fn channels(&self) -> u16 {
        self.decoder.channels()
    }

    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError> {
        let (payload, blocks) = if self.adts {
            let Some(header) = AdtsHeader::parse(packet) else {
                return Err(DecodeError::damaged("an ADTS frame's header is damaged"));
            };
            let end = header.frame_bytes.min(packet.len());
            let payload = packet.get(header.payload_start()..end).unwrap_or(&[]);
            (payload, header.blocks)
        } else {
            (packet, 1)
        };
        let frames = match self
            .decoder
            .decode_blocks(payload, blocks, &mut self.planes)
        {
            Ok(frames) => frames,
            Err(AudioError::Unsupported(message)) => {
                return Err(DecodeError::unsupported("aac", message));
            }
            Err(_) => {
                self.damaged += 1;
                let frames = self.decoder.max_frames() * blocks;
                for plane in &mut self.planes {
                    plane.clear();
                    plane.resize(frames, 0.0);
                }
                frames
            }
        };
        for (channel, plane) in out.channels.iter_mut().zip(&self.planes) {
            channel.extend_from_slice(&plane[..frames.min(plane.len())]);
        }
        Ok(packet.len())
    }

    fn frames_in(&self, packet: &[u8]) -> Option<u32> {
        let blocks = if self.adts {
            AdtsHeader::parse(packet)?.blocks
        } else {
            1
        };
        u32::try_from(self.decoder.max_frames() * blocks).ok()
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn warmup(&self) -> u32 {
        if self.decoder.config().replicated() {
            HE_AAC_WARMUP
        } else {
            AAC_WARMUP
        }
    }

    fn primes(&self) -> bool {
        self.decoder.config().replicated()
    }

    fn layout(&self) -> Layout {
        self.decoder.layout()
    }

    fn notes(&self) -> Vec<String> {
        let mut notes: Vec<String> = self
            .decoder
            .notes()
            .iter()
            .map(|note| (*note).to_string())
            .collect();
        if self.damaged > 0 {
            notes.push(format!("{} damaged AAC packets are silence", self.damaged));
        }
        notes
    }
}

/// Apple Lossless: packets stand alone, and decode bit for bit.
pub struct AlacDecoder {
    decoder: alac::Decoder,
    planes: Vec<Vec<f32>>,
}

impl PacketDecoder for AlacDecoder {
    fn new(setup: &Setup<'_>) -> Result<AlacDecoder, DecodeError> {
        let decoder =
            alac::Decoder::new(setup.private).map_err(|error| codec_error("alac", error))?;
        let planes = vec![Vec::new(); usize::from(decoder.channels())];
        Ok(AlacDecoder { decoder, planes })
    }

    fn sample_rate(&self) -> u32 {
        self.decoder.sample_rate()
    }

    fn channels(&self) -> u16 {
        self.decoder.channels()
    }

    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError> {
        let frames = self
            .decoder
            .decode(packet, &mut self.planes)
            .map_err(|error| codec_error("alac", error))?;
        for (channel, plane) in out.channels.iter_mut().zip(&self.planes) {
            channel.extend_from_slice(&plane[..frames.min(plane.len())]);
        }
        Ok(packet.len())
    }

    fn frames_in(&self, _packet: &[u8]) -> Option<u32> {
        // Every packet but the last holds the stream's frame length,
        // and a seek never passes over the last.
        Some(self.decoder.cookie().frame_length)
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn layout(&self) -> Layout {
        self.decoder.layout()
    }
}

/// An error of a codec's own decoder as the reading names it.
fn codec_error(codec: &str, error: AudioError) -> DecodeError {
    match error {
        AudioError::Unsupported(message) => DecodeError::unsupported(codec, message),
        other => DecodeError::from(other),
    }
}

/// Planes in the stream's channel order into `out` in WAV's, as the
/// conversion writes Vorbis and Opus: output channel `n` takes decoded
/// channel `order[n]`.
fn reordered(planes: &[Vec<f32>], frames: usize, order: &[usize], out: &mut Planar) {
    for (channel, source) in out.channels.iter_mut().zip(order) {
        if let Some(plane) = planes.get(*source) {
            channel.extend_from_slice(&plane[..frames.min(plane.len())]);
        }
    }
}

/// The channel order of a Vorbis or Opus stream (Opus of mapping
/// family 0 or 1) in WAV's: the identity for one and two channels, and
/// for an order the stream defines itself.
fn xiph_order(channels: usize, family_ordered: bool) -> Vec<usize> {
    match wav_order(channels) {
        Some(order) if family_ordered => order[..channels].to_vec(),
        _ => (0..channels).collect(),
    }
}

fn dropped_note(dropped: u64) -> Vec<String> {
    if dropped == 0 {
        return Vec::new();
    }
    vec![format!(
        "{dropped} packets whose framing is damaged are dropped"
    )]
}

/// The Vorbis decoder, in a build with the containers that carry it.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub fn vorbis(setup: &Setup<'_>) -> Result<Box<dyn PacketDecoder>, DecodeError> {
    Ok(Box::new(VorbisDecoder::new(setup)?))
}

/// Vorbis is carried only by the containers, which this build has not.
#[cfg(not(any(feature = "media", not(feature = "trimmed"))))]
pub fn vorbis(_setup: &Setup<'_>) -> Result<Box<dyn PacketDecoder>, DecodeError> {
    Err(DecodeError::unsupported(
        "vorbis",
        "vorbis audio is not decoded in this build: its containers come with the media family",
    ))
}

/// Vorbis: the first packet after the start or a seek decodes to
/// nothing, each after to a quarter of its block and of the one before.
/// How long a packet is depends on the one before, so a seek does not
/// count packets: the reading decodes from the start, or from where an
/// Ogg file's pages say a packet lies, and cuts.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub struct VorbisDecoder {
    decoder: crate::io::vorbis::Decoder,
    order: Vec<usize>,
    planes: Vec<Vec<f32>>,
    dropped: u64,
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
impl PacketDecoder for VorbisDecoder {
    fn new(setup: &Setup<'_>) -> Result<VorbisDecoder, DecodeError> {
        let headers = crate::media::stream::xiph::split_headers(setup.private)
            .filter(|headers| headers.len() == 3)
            .ok_or_else(|| {
                DecodeError::damaged("the Vorbis track's three header packets are damaged")
            })?;
        let decoder = crate::io::vorbis::Decoder::new(headers[0], headers[1], headers[2])
            .map_err(|error| codec_error("vorbis", error))?;
        let channels = decoder.channels();
        if channels > 8 {
            return Err(DecodeError::unsupported(
                "vorbis",
                format!("a Vorbis stream of {channels} channels is not decoded: one to eight are"),
            ));
        }
        Ok(VorbisDecoder {
            order: xiph_order(channels, true),
            decoder,
            planes: Vec::new(),
            dropped: 0,
        })
    }

    fn sample_rate(&self) -> u32 {
        self.decoder.sample_rate()
    }

    fn channels(&self) -> u16 {
        self.decoder.channels() as u16
    }

    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError> {
        match self.decoder.decode(packet, &mut self.planes) {
            Ok(frames) => reordered(&self.planes, frames, &self.order, out),
            // A damaged packet is passed over, as the conversion does.
            Err(_) => self.dropped += 1,
        }
        Ok(packet.len())
    }

    fn frames_in(&self, _packet: &[u8]) -> Option<u32> {
        None
    }

    fn frames_after(&self, before: &[u8], packet: &[u8]) -> Option<u32> {
        let before = self.decoder.block_size(before)?;
        let size = self.decoder.block_size(packet)?;
        u32::try_from(before / 4 + size / 4).ok()
    }

    fn starts_empty(&self) -> bool {
        true
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn notes(&self) -> Vec<String> {
        dropped_note(self.dropped)
    }
}

/// The packets before a seek point an Opus decoder is run through: past
/// the 80 ms its states need to settle (RFC 7845, 4.6) at the usual
/// 20 ms a packet.
const OPUS_WARMUP: u32 = 64;

/// Where the pre-skip lies in an `OpusHead`.
const PRE_SKIP_AT: usize = 10;

/// The frames at 48 kHz an `OpusHead` says to drop from the start.
pub fn opus_pre_skip(head: &[u8]) -> Option<u64> {
    if !head.starts_with(b"OpusHead") {
        return None;
    }
    let field = head.get(PRE_SKIP_AT..PRE_SKIP_AT + 2)?;
    Some(u64::from(u16::from_le_bytes([field[0], field[1]])))
}

/// Opus, at 48 kHz whatever rate it was made from. The pre-skip is not
/// the decoder's to drop: the packet source counts it in its lead, so
/// that a seek lands on the frame asked for.
pub struct OpusDecoder {
    decoder: opus::Decoder,
    order: Vec<usize>,
    planes: Vec<Vec<f32>>,
    dropped: u64,
}

impl PacketDecoder for OpusDecoder {
    fn new(setup: &Setup<'_>) -> Result<OpusDecoder, DecodeError> {
        let mut head = setup.private.to_vec();
        if let Some(field) = head.get_mut(PRE_SKIP_AT..PRE_SKIP_AT + 2) {
            field.fill(0);
        }
        let decoder = opus::Decoder::new(&head).map_err(|error| codec_error("opus", error))?;
        let channels = decoder.channels();
        if channels > 8 {
            return Err(DecodeError::unsupported(
                "opus",
                format!("an Opus stream of {channels} channels is not decoded: one to eight are"),
            ));
        }
        let family_ordered = decoder.head().mapping_family <= 1;
        Ok(OpusDecoder {
            order: xiph_order(channels, family_ordered),
            decoder,
            planes: Vec::new(),
            dropped: 0,
        })
    }

    fn sample_rate(&self) -> u32 {
        self.decoder.sample_rate()
    }

    fn channels(&self) -> u16 {
        self.decoder.channels() as u16
    }

    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError> {
        match self.decoder.decode(packet, &mut self.planes) {
            Ok(frames) => reordered(&self.planes, frames, &self.order, out),
            Err(_) => self.dropped += 1,
        }
        Ok(packet.len())
    }

    fn frames_in(&self, packet: &[u8]) -> Option<u32> {
        u32::try_from(opus::packet_frames(packet)?).ok()
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn warmup(&self) -> u32 {
        OPUS_WARMUP
    }

    /// Mapping families 0 and 1 are put in WAV's order; another family's
    /// channels mean what the stream says, which WAV cannot.
    fn layout(&self) -> Layout {
        if self.decoder.head().mapping_family <= 1 {
            Layout::implied(self.decoder.channels() as u16)
        } else {
            Layout::UNSPECIFIED
        }
    }

    fn notes(&self) -> Vec<String> {
        let mut notes = dropped_note(self.dropped);
        let concealed = self.decoder.concealed();
        if concealed > 0 {
            notes.push(format!(
                "{concealed} Opus frames were empty or switched modes without a redundant frame; libopus conceals them, here they are silence or start cold"
            ));
        }
        notes
    }
}

/// The packets before a seek point a WMA decoder is run through: past
/// the frame cut by the seek and the one its overlap starts from, and far
/// enough for a short block that goes by an earlier one's envelope to
/// have it.
const WMA_WARMUP: u32 = 4;

/// Windows Media Audio 1 and 2. A frame that cannot be decoded is silence
/// of its length.
pub struct WmaDecoder {
    decoder: wma::Decoder,
}

impl PacketDecoder for WmaDecoder {
    fn new(setup: &Setup<'_>) -> Result<WmaDecoder, DecodeError> {
        let decoder =
            wma::Decoder::new(setup.private).map_err(|error| codec_error("wma", error))?;
        Ok(WmaDecoder { decoder })
    }

    fn sample_rate(&self) -> u32 {
        self.decoder.setup().sample_rate
    }

    fn channels(&self) -> u16 {
        self.decoder.setup().channels as u16
    }

    fn decode(&mut self, packet: &[u8], out: &mut Planar) -> Result<usize, DecodeError> {
        self.decoder.decode(packet, &mut out.channels);
        Ok(packet.len())
    }

    fn frames_in(&self, packet: &[u8]) -> Option<u32> {
        u32::try_from(self.decoder.setup().samples_in(packet)).ok()
    }

    fn reset(&mut self) {
        self.decoder.reset(0);
    }

    fn reset_at(&mut self, frame: u64) {
        self.decoder.reset(frame);
    }

    fn warmup(&self) -> u32 {
        WMA_WARMUP
    }

    fn notes(&self) -> Vec<String> {
        match self.decoder.damaged() {
            0 => Vec::new(),
            damaged => vec![format!("{damaged} damaged WMA frames are silence")],
        }
    }
}

/// Whether an AAC setup leaves band replication or parametric stereo
/// to the stream's first packet (`aac_settled`): a packet source looks
/// at that packet before it describes the stream.
pub fn aac_unsettled(private: &[u8]) -> bool {
    aac::Config::parse(private).is_ok_and(|config| config.unsettled())
}

/// An AAC setup settled by the stream's first packet (an ADTS frame,
/// header and all, with `adts`), restated to say what the packet showed.
pub fn aac_settled(private: &[u8], packet: &[u8], adts: bool) -> Vec<u8> {
    let block = if adts {
        let payload = AdtsHeader::parse(packet).and_then(|header| {
            let end = header.frame_bytes.min(packet.len());
            packet.get(header.payload_start()..end)
        });
        payload.unwrap_or(&[])
    } else {
        packet
    };
    aac::Config::settled(private, block)
}

/// The frames an AAC raw data block decodes to: 1024, or 2048 with band
/// replication.
pub fn aac_block_frames(private: &[u8]) -> u64 {
    aac::Config::parse(private).map_or(aac::FRAME as u64, |config| config.frames_per_block() as u64)
}

/// The rate a stream of `coding` decodes at where a container may state
/// another: Opus's 48 kHz, an HE-AAC stream's output rate (twice its
/// core's), an ALAC cookie's. `None` to go by the container.
pub fn decoded_rate(coding: &Coding, private: &[u8]) -> Option<u32> {
    match coding {
        Coding::Opus => Some(opus::SAMPLE_RATE),
        Coding::Aac { .. } => aac::Config::parse(private)
            .ok()
            .map(|config| config.output_rate()),
        Coding::Alac => alac::Cookie::parse(private)
            .ok()
            .map(|cookie| cookie.sample_rate)
            .filter(|rate| *rate > 0),
        _ => None,
    }
}
