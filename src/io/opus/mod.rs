//! Opus (RFC 6716, with the corrections of RFC 8251): a decoder from
//! packets to 48 kHz samples, for the streams of an Ogg Opus file (RFC
//! 7845) or of Matroska and WebM, whose CodecPrivate is the same
//! `OpusHead`. Knows nothing of containers: whoever holds the file
//! hands `Decoder` the header and then the audio packets.
//!
//! All three modes are here: SILK (speech, linear prediction at 8 to
//! 16 kHz), CELT (a lapped transform) and the two together (hybrid),
//! every frame size from 2.5 to 60 ms and packets of up to 120 ms,
//! mono and stereo, the redundant CELT frames that smooth a switch
//! between modes, and channel mapping families 0, 1, 2 and 255 (one or
//! more streams, each of one or two channels, mapped to the output
//! channels by the header's table). Left out is what a lost packet
//! needs: concealment, and the redundant (LBRR) copy of the frame
//! before that a packet may carry, which is read past. An empty frame
//! (the encoder's discontinuous transmission) and a switch between
//! modes made without a redundant frame, which the reference decoder
//! covers with concealed audio, are silence and a cold start here; the
//! decoder counts them (`concealed`).
//!
//! The decoder follows the reference decoder printed in RFC 6716
//! (BSD license; see NOTICE): SILK in its fixed point, to the sample;
//! CELT in floating point, as the reference's float build, so its
//! samples differ from the reference's by rounding only.

mod celt;
mod packet;
mod range;
mod silk;
mod stream;
mod tables;

use self::stream::Stream;
use crate::audio::AudioError;

/// The sample rate every Opus stream decodes to.
pub const SAMPLE_RATE: u32 = 48_000;

/// The most samples one packet holds: 120 ms.
const MAX_PACKET: usize = 5760;

/// What an `OpusHead` says (RFC 7845, section 5.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub channels: usize,
    /// Samples at 48 kHz to drop from the start of the stream.
    pub pre_skip: usize,
    /// The rate of the audio the encoder was given, for information.
    pub input_rate: u32,
    /// Gain to apply, in 1/256 dB.
    pub output_gain: i16,
    pub mapping_family: u8,
    pub streams: usize,
    /// Streams of two channels: the first ones.
    pub coupled: usize,
    /// For each output channel, the decoded channel it takes (streams'
    /// channels numbered in order, two for a coupled stream), or 255
    /// for silence.
    pub mapping: Vec<u8>,
}

fn not_opus(what: &str) -> AudioError {
    AudioError::malformed(format!("the Opus header is damaged: {what}"))
}

impl Head {
    pub fn read(bytes: &[u8]) -> Result<Head, AudioError> {
        let Some(body) = bytes.strip_prefix(b"OpusHead") else {
            return Err(not_opus("it does not start with OpusHead"));
        };
        if body.len() < 11 {
            return Err(not_opus("it is cut short"));
        }
        let version = body[0];
        if version >> 4 != 0 {
            return Err(AudioError::unsupported(format!(
                "the stream is Opus encapsulation version {version}; only major version 0 is decoded"
            )));
        }
        let channels = usize::from(body[1]);
        let pre_skip = usize::from(u16::from_le_bytes([body[2], body[3]]));
        let input_rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
        let output_gain = i16::from_le_bytes([body[8], body[9]]);
        let mapping_family = body[10];
        if channels == 0 {
            return Err(not_opus("it states no channels"));
        }
        let (streams, coupled, mapping) = if mapping_family == 0 {
            if channels > 2 {
                return Err(not_opus("mapping family 0 holds one or two channels"));
            }
            (1, channels - 1, (0..channels as u8).collect())
        } else {
            match mapping_family {
                1 if channels > 8 => {
                    return Err(not_opus("mapping family 1 holds one to eight channels"));
                }
                1 | 2 | 255 => {}
                other => {
                    return Err(AudioError::unsupported(format!(
                        "the stream uses Opus channel mapping family {other}; families 0, 1, 2 and 255 are decoded"
                    )));
                }
            }
            let table = body
                .get(11..13 + channels)
                .ok_or_else(|| not_opus("it is cut short"))?;
            let streams = usize::from(table[0]);
            let coupled = usize::from(table[1]);
            if streams == 0 || coupled > streams || streams + coupled > 255 {
                return Err(not_opus("its stream counts do not fit together"));
            }
            let mapping = table[2..].to_vec();
            let decoded = streams + coupled;
            if mapping
                .iter()
                .any(|index| *index != 255 && usize::from(*index) >= decoded)
            {
                return Err(not_opus("it maps a channel to a stream it does not have"));
            }
            (streams, coupled, mapping)
        };
        Ok(Head {
            channels,
            pre_skip,
            input_rate,
            output_gain,
            mapping_family,
            streams,
            coupled,
            mapping,
        })
    }
}

/// The frames at 48 kHz a packet decodes to, read from its first
/// bytes (the table of contents and the frame count) without decoding
/// it; `None` for an empty packet or one whose count is cut off. In a
/// packet of several streams, every stream lasts as long as the first.
pub fn packet_frames(packet: &[u8]) -> Option<usize> {
    let toc_byte = *packet.first()?;
    let toc = packet::Toc::read(toc_byte);
    let count = match toc_byte & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => usize::from(*packet.get(1)? & 0x3F),
    };
    Some(toc.frame_samples * count)
}

/// An Opus stream's decoder: built from its `OpusHead`, then given its
/// audio packets in order.
///
/// ```text
/// let mut decoder = Decoder::new(head)?;
/// let mut planes = Vec::new();
/// for packet in packets {
///     let frames = decoder.decode(packet, &mut planes)?;
///     // planes[channel][..frames], at 48 kHz
/// }
/// ```
///
/// The header's pre-skip is applied: the first frames of the stream are
/// dropped. What the last page's granule position says to drop from the
/// end is the caller's. The output gain is applied. The channels are in
/// the order of the header's mapping (for family 1, Vorbis's order).
pub struct Decoder {
    head: Head,
    streams: Vec<Stream>,
    /// The linear gain of the header's output gain.
    gain: f32,
    /// Frames still to drop from the start.
    skipping: usize,
    decoded: Vec<Vec<f32>>,
    interleaved: Vec<f32>,
}

impl Decoder {
    /// A decoder for the stream whose `OpusHead` this is.
    pub fn new(head: &[u8]) -> Result<Decoder, AudioError> {
        let head = Head::read(head)?;
        let streams = (0..head.streams)
            .map(|index| Stream::new(if index < head.coupled { 2 } else { 1 }))
            .collect();
        let gain = 10f32.powf(f32::from(head.output_gain) / (20.0 * 256.0));
        let decoded = vec![Vec::with_capacity(MAX_PACKET); head.streams + head.coupled];
        Ok(Decoder {
            skipping: head.pre_skip,
            head,
            streams,
            gain,
            decoded,
            interleaved: Vec::with_capacity(2 * MAX_PACKET),
        })
    }

    /// Always 48 kHz: Opus decodes to it whatever rate it was made from.
    pub fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    pub fn channels(&self) -> usize {
        self.head.channels
    }

    pub fn head(&self) -> &Head {
        &self.head
    }

    /// Frames of empty frames and of switches between modes, which the
    /// reference decoder conceals and this one does not (see the
    /// module's notes).
    pub fn concealed(&self) -> u64 {
        self.streams.iter().map(|stream| stream.concealed).sum()
    }

    /// The final range coder state of the last packet's streams, mixed:
    /// equal to what the encoder reports when the packet was decoded
    /// as it was coded.
    pub fn final_range(&self) -> u32 {
        self.streams
            .iter()
            .fold(0, |mixed, stream| mixed ^ stream.final_range())
    }

    /// As after `new`: no state from earlier packets, and the pre-skip
    /// to apply again.
    pub fn reset(&mut self) {
        for stream in &mut self.streams {
            stream.reset();
        }
        self.skipping = self.head.pre_skip;
    }

    /// Decodes one packet. `out` is made one vector a channel, each
    /// holding the packet's frames (at 48 kHz, full scale 1.0, not
    /// clipped) less any still owed to the pre-skip. The count of
    /// frames is returned. A packet whose framing is broken is an
    /// error; the decoder is left as it was.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<Vec<f32>>) -> Result<usize, AudioError> {
        let channels = self.head.channels;
        out.resize_with(channels, Vec::new);
        for plane in out.iter_mut() {
            plane.clear();
        }
        if packet.is_empty() {
            return Ok(0);
        }
        let count = self.streams.len();
        let mut at = 0usize;
        let mut frames = None;
        let mut decoded_channel = 0;
        for (index, stream) in self.streams.iter_mut().enumerate() {
            let last = index + 1 == count;
            let rest = packet.get(at..).unwrap_or(&[]);
            let (samples, taken) = stream
                .decode(rest, !last, &mut self.interleaved)
                .map_err(|_| AudioError::malformed("an Opus packet's framing is damaged"))?;
            if frames.is_some_and(|frames| frames != samples) {
                return Err(AudioError::malformed(
                    "the streams of an Opus packet differ in length",
                ));
            }
            frames = Some(samples);
            at += taken;
            let width = if index < self.head.coupled { 2 } else { 1 };
            if width == 2 {
                // A coupled stream's pair apart in one pass.
                let (left, right) = self.decoded.split_at_mut(decoded_channel + 1);
                let (left, right) = (&mut left[decoded_channel], &mut right[0]);
                left.clear();
                right.clear();
                for pair in self.interleaved.chunks_exact(2) {
                    left.push(pair[0]);
                    right.push(pair[1]);
                }
            } else {
                let plane = &mut self.decoded[decoded_channel];
                plane.clear();
                plane.extend_from_slice(&self.interleaved);
            }
            decoded_channel += width;
        }
        let frames = frames.unwrap_or(0);
        let skipped = self.skipping.min(frames);
        self.skipping -= skipped;
        for (plane, source) in out.iter_mut().zip(&self.head.mapping) {
            match self.decoded.get(usize::from(*source)) {
                // A gain of one changes no sample.
                Some(decoded) if *source != 255 && self.gain == 1.0 => {
                    plane.extend_from_slice(&decoded[skipped..frames]);
                }
                Some(decoded) if *source != 255 => {
                    plane.extend(
                        decoded[skipped..frames]
                            .iter()
                            .map(|sample| sample * self.gain),
                    );
                }
                _ => plane.resize(frames - skipped, 0.0),
            }
        }
        Ok(frames - skipped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(channels: u8, family: u8, table: &[u8]) -> Vec<u8> {
        let mut bytes = b"OpusHead".to_vec();
        bytes.extend_from_slice(&[1, channels, 0x38, 0x01, 0x80, 0xBB, 0, 0, 0, 0, family]);
        bytes.extend_from_slice(table);
        bytes
    }

    #[test]
    fn headers_are_read_and_checked() {
        let mono = Head::read(&head(1, 0, &[])).unwrap();
        assert_eq!((mono.streams, mono.coupled, mono.pre_skip), (1, 0, 312));
        assert_eq!(mono.mapping, [0]);
        let surround = Head::read(&head(6, 1, &[4, 2, 0, 4, 1, 2, 3, 5])).unwrap();
        assert_eq!((surround.streams, surround.coupled), (4, 2));
        assert!(Head::read(&head(3, 0, &[])).is_err());
        assert!(Head::read(&head(6, 1, &[4, 2, 0, 4, 1, 2, 3, 9])).is_err());
        assert!(Head::read(&head(2, 1, &[1, 2, 0, 1])).is_err());
        assert!(Head::read(&head(2, 3, &[1, 1, 0, 1])).is_err());
        assert!(Head::read(b"OpusHead").is_err());
        assert!(Head::read(b"OpusTags........").is_err());
    }

    #[test]
    fn the_pre_skip_is_dropped_once() {
        let mut decoder = Decoder::new(&head(1, 0, &[])).unwrap();
        let mut out = Vec::new();
        // A CELT 20 ms frame of silence: the TOC and one byte.
        let packet = [0xF8, 0xFF, 0xFE];
        assert_eq!(decoder.decode(&packet, &mut out).unwrap(), 960 - 312);
        assert_eq!(decoder.decode(&packet, &mut out).unwrap(), 960);
        decoder.reset();
        assert_eq!(decoder.decode(&packet, &mut out).unwrap(), 960 - 312);
        assert!(decoder.decode(&[0xFB, 0x41], &mut out).is_err());
    }
}
