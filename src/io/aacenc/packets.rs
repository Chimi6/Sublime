//! The encoder as a stream of packets: planar samples in, a piece at a
//! time, raw access units out as soon as each can be coded, with no
//! container around them (what a WebCodecs `AudioEncoder` hands out, and
//! a muxer takes). The packets are the ADTS stream's (`AdtsWriter`) for
//! the same samples, without their headers, however the samples are cut.
//!
//! The stream starts with `PRIMING` samples of the encoder's own (1024,
//! a frame of silence) and ends with silence to a whole frame (the
//! padding): a container states both (an MP4 edit list) so that what plays
//! is the samples given, from the first.

use super::encoder::{Encoder, FRAME, Options, PRIMING};

/// Samples of a channel pushed into the encoder at once: what it holds
/// is never much more, however long the piece the caller gives.
const STEP: usize = 4 * FRAME;

pub struct PacketEncoder {
    encoder: Encoder,
    /// Samples (of one channel) taken so far.
    samples: u64,
}

impl PacketEncoder {
    /// An encoder of `channels` at `sample_rate`; an error names what it
    /// cannot code.
    pub fn new(sample_rate: u32, channels: usize, options: &Options) -> Result<Self, String> {
        Ok(PacketEncoder {
            encoder: Encoder::new(sample_rate, channels, options)?,
            samples: 0,
        })
    }

    /// The AudioSpecificConfig: a decoder's `description`.
    pub fn config(&self) -> [u8; 2] {
        self.encoder.config()
    }

    /// Samples of a channel before the first given: the priming.
    pub fn delay(&self) -> u64 {
        PRIMING
    }

    /// Samples of a channel in a packet.
    pub fn frame(&self) -> usize {
        FRAME
    }

    pub fn channels(&self) -> usize {
        self.encoder.channels()
    }

    /// Takes `frames` samples of every channel, a channel after another
    /// in `planes` (full scale at one; what is not a number is
    /// silence), and hands each packet they complete to `emit`.
    pub fn encode(
        &mut self,
        planes: &[f32],
        frames: usize,
        emit: &mut dyn FnMut(&[u8]),
    ) -> Result<(), String> {
        let channels = self.encoder.channels();
        if frames.checked_mul(channels) != Some(planes.len()) {
            return Err(format!(
                "{} samples are not {frames} of each of {channels} channels",
                planes.len()
            ));
        }
        let sound = |sample: &f32| if sample.is_finite() { *sample } else { 0.0 };
        let mut start = 0;
        while start < frames {
            let end = (start + STEP).min(frames);
            for channel in 0..channels {
                let plane = &planes[channel * frames..(channel + 1) * frames];
                self.encoder
                    .push(channel, plane[start..end].iter().map(sound));
            }
            self.encoder.blocks_ready(emit);
            start = end;
        }
        self.samples += frames as u64;
        Ok(())
    }

    /// Codes what is left, handing each packet to `emit`; the padding:
    /// samples of a channel at the end that are not the caller's.
    pub fn finish(&mut self, emit: &mut dyn FnMut(&[u8])) -> u64 {
        self.encoder.finish(self.samples, emit);
        let coded = self.encoder.blocks() * FRAME as u64;
        coded.saturating_sub(self.samples + PRIMING)
    }
}

// Held to the ADTS writer, which comes with the audio family.
#[cfg(all(test, any(feature = "audio", not(feature = "trimmed"))))]
mod tests {
    use super::*;
    use crate::audio::{AudioSink, Block, Metadata, SampleFormat, Spec};
    use crate::format::Effort;
    use crate::io::aacenc::{AdtsWriter, Rate};

    #[test]
    fn packets_are_the_adts_streams_however_the_samples_are_cut() {
        let rate = 48_000;
        let frames = 10_000;
        let options = Options {
            rate: Rate::Variable(80),
            effort: Effort::default(),
        };
        let mut planes = vec![0.0f32; 2 * frames];
        for index in 0..frames {
            let time = index as f32 / rate as f32;
            planes[index] = (time * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            planes[frames + index] = (time * 660.0 * std::f32::consts::TAU).sin() * 0.3;
        }
        let mut interleaved = Vec::with_capacity(2 * frames);
        for index in 0..frames {
            interleaved.push(planes[index]);
            interleaved.push(planes[frames + index]);
        }
        let mut adts = Vec::new();
        {
            let mut writer = AdtsWriter::new(&mut adts, options);
            let spec = Spec {
                channels: 2,
                sample_rate: rate,
                format: SampleFormat::Float32,
                frames: Some(frames as u64),
                layout: crate::audio::Layout::UNSPECIFIED,
            };
            writer.start(&spec, &Metadata::default()).unwrap();
            writer.block(Block::Float32(&interleaved)).unwrap();
            writer.finish().unwrap();
        }
        let mut expected = Vec::new();
        let mut at = 0;
        while at + 7 <= adts.len() {
            let length = (usize::from(adts[at + 3] & 3) << 11)
                | (usize::from(adts[at + 4]) << 3)
                | usize::from(adts[at + 5] >> 5);
            expected.push(adts[at + 7..at + length].to_vec());
            at += length;
        }
        for piece in [1, 333, 1024, 5000, frames] {
            let mut encoder = PacketEncoder::new(rate, 2, &options).unwrap();
            let mut packets = Vec::new();
            let mut start = 0;
            while start < frames {
                let end = (start + piece).min(frames);
                let mut part = planes[start..end].to_vec();
                part.extend_from_slice(&planes[frames + start..frames + end]);
                encoder
                    .encode(&part, end - start, &mut |packet| {
                        packets.push(packet.to_vec())
                    })
                    .unwrap();
                start = end;
            }
            let padding = encoder.finish(&mut |packet| packets.push(packet.to_vec()));
            assert_eq!(packets, expected, "pieces of {piece}");
            assert_eq!(
                packets.len() as u64 * 1024,
                frames as u64 + 1024 + padding,
                "pieces of {piece}"
            );
        }
        let mut encoder = PacketEncoder::new(rate, 2, &options).unwrap();
        assert!(encoder.encode(&[0.0; 3], 2, &mut |_| {}).is_err());
        assert_eq!(encoder.config(), [0x11, 0x90]);
        assert!(PacketEncoder::new(47_000, 2, &options).is_err());
    }
}
