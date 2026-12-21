//! Writing an ADTS stream (`.aac`): each access unit behind a
//! seven-byte header that restates the setup (ISO/IEC 14496-3, 1.A.2),
//! and an ID3v2 tag ahead of them only when asked (`with_tags`): some
//! players (Firefox) refuse a stream that does not start with a frame,
//! so the tags are dropped, a loss, by default. The stream does not say
//! how long it is or that its first 1024 samples are the encoder's
//! priming: a decoder gives them, as it does any ADTS stream's.

use std::io::{self, Write};

use super::encoder::{Encoder, Options};
use crate::audio::{AudioSink, Block, Metadata, Notes, Spec, cannot_hold};
use crate::io::id3::{MAX_TAG_BYTES, write_id3};

/// The header of one ADTS frame of `length` bytes (the header's seven
/// included) of an AAC-LC stream.
pub fn adts_header(rate_index: usize, arrangement: u8, length: usize) -> [u8; 7] {
    crate::io::aac::adts::header(1, rate_index, arrangement, length)
}

/// What is said when tags are left out of an ADTS stream.
pub const TAGS_DROPPED: &str = "the tags and pictures are dropped: an ADTS stream has no place for them, and an ID3 tag ahead of its frames makes some players (Firefox) refuse it (adts-tags, --adts-tags, writes one)";

pub struct AdtsWriter<'a> {
    output: &'a mut dyn Write,
    options: Options,
    stream: Option<Stream>,
    notes: Notes,
    /// The tags go in an ID3 tag ahead of the frames.
    tags: bool,
}

pub(crate) struct Stream {
    pub encoder: Encoder,
    /// Samples (of one channel) taken so far.
    pub samples: u64,
    /// What a sample is multiplied by to make full scale one.
    pub scale: f32,
    pub bytes: Vec<u8>,
}

impl Stream {
    /// An encoder for `spec`'s samples.
    pub fn new(spec: &Spec, options: &Options) -> io::Result<Stream> {
        let channels = usize::from(spec.channels);
        let encoder = Encoder::new(spec.sample_rate, channels, options).map_err(cannot_hold)?;
        let scale = match spec.format {
            crate::audio::SampleFormat::Int(bits) => 1.0 / (1u64 << (bits.clamp(1, 32) - 1)) as f32,
            crate::audio::SampleFormat::Float32 | crate::audio::SampleFormat::Float64 => 1.0,
        };
        Ok(Stream {
            encoder,
            samples: 0,
            scale,
            bytes: Vec::new(),
        })
    }

    /// Takes a block of interleaved samples.
    pub fn take(&mut self, block: Block<'_>) {
        let channels = self.encoder.channels();
        let scale = self.scale;
        // What is not a number is silence.
        let sound = |sample: f32| if sample.is_finite() { sample } else { 0.0 };
        for channel in 0..channels {
            match block {
                Block::Int(samples) => {
                    let own = samples.iter().skip(channel).step_by(channels);
                    self.encoder
                        .push(channel, own.map(|sample| *sample as f32 * scale));
                }
                Block::Float32(samples) => {
                    let own = samples.iter().skip(channel).step_by(channels);
                    self.encoder.push(channel, own.map(|sample| sound(*sample)));
                }
                Block::Float64(samples) => {
                    let own = samples.iter().skip(channel).step_by(channels);
                    self.encoder
                        .push(channel, own.map(|sample| sound(*sample as f32)));
                }
            }
        }
        self.samples += (block.samples() / channels.max(1)) as u64;
    }
}

impl<'a> AdtsWriter<'a> {
    pub fn new(output: &'a mut dyn Write, options: Options) -> AdtsWriter<'a> {
        AdtsWriter {
            output,
            options,
            stream: None,
            notes: Notes::default(),
            tags: false,
        }
    }

    /// Writes the tags in an ID3 tag ahead of the frames, rather than
    /// dropping them.
    pub fn with_tags(mut self, tags: bool) -> AdtsWriter<'a> {
        self.tags = tags;
        self
    }

    fn write_ready(stream: &mut Stream, output: &mut dyn Write, last: bool) -> io::Result<()> {
        let rate_index = stream.encoder.rate_index();
        let arrangement = stream.encoder.arrangement();
        let mut bytes = std::mem::take(&mut stream.bytes);
        bytes.clear();
        let mut emit = |unit: &[u8]| {
            bytes.extend_from_slice(&adts_header(rate_index, arrangement, unit.len() + 7));
            bytes.extend_from_slice(unit);
        };
        if last {
            let samples = stream.samples;
            stream.encoder.finish(samples, &mut emit);
        } else {
            stream.encoder.blocks_ready(&mut emit);
        }
        let written = output.write_all(&bytes);
        stream.bytes = bytes;
        written
    }
}

impl AudioSink for AdtsWriter<'_> {
    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        let stream = Stream::new(spec, &self.options)?;
        if !metadata.is_empty() && !self.tags {
            self.notes.lose(TAGS_DROPPED);
        } else if !metadata.is_empty() {
            let tag = write_id3(metadata);
            if tag.len() > MAX_TAG_BYTES {
                self.notes
                    .lose("the tags and pictures are too large for an ID3 tag and are dropped");
            } else {
                self.output.write_all(&tag)?;
            }
        }
        self.stream = Some(stream);
        Ok(())
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            return Err(io::Error::other("audio samples before the audio's shape"));
        };
        stream.take(block);
        AdtsWriter::write_ready(stream, self.output, false)
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            return Err(io::Error::other("the audio ended before it started"));
        };
        AdtsWriter::write_ready(stream, self.output, true)
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::aac::AdtsHeader;

    #[test]
    fn a_header_reads_back() {
        let header = adts_header(4, 2, 300);
        let read = AdtsHeader::parse(&header).unwrap();
        assert_eq!(read.frame_bytes, 300);
        assert_eq!(read.channel_config, 2);
        assert_eq!(read.frequency_index, 4);
        assert_eq!(read.profile, 1);
    }

    fn written(tags: bool) -> (Vec<u8>, Notes) {
        let spec = Spec {
            channels: 1,
            sample_rate: 44_100,
            format: crate::audio::SampleFormat::Int(16),
            layout: crate::audio::Layout::UNSPECIFIED,
            frames: Some(4096),
        };
        let mut metadata = Metadata::default();
        metadata.add(
            crate::audio::metadata::TagKey::Other("ENCODER".to_string()),
            "Lavf61.7.100",
        );
        let mut bytes = Vec::new();
        let mut notes = Notes::default();
        {
            let options = Options {
                rate: super::super::Rate::Variable(80),
                effort: crate::format::Effort::Balanced,
            };
            let mut writer = AdtsWriter::new(&mut bytes, options).with_tags(tags);
            writer.start(&spec, &metadata).unwrap();
            writer.block(Block::Int(&[0; 4096])).unwrap();
            writer.finish().unwrap();
            writer.notes(&mut notes);
        }
        (bytes, notes)
    }

    #[test]
    fn tags_are_dropped_unless_asked_for() {
        // Even an encoder's name alone: Firefox refuses the stream behind
        // any ID3 tag.
        let (plain, notes) = written(false);
        assert!(AdtsHeader::parse(&plain).is_some());
        assert_eq!(notes.losses, vec![TAGS_DROPPED.to_string()]);
        let (tagged, notes) = written(true);
        assert!(tagged.starts_with(b"ID3"));
        assert!(notes.losses.is_empty());
        let tag = crate::io::id3::tag_length(&tagged).unwrap();
        assert_eq!(&tagged[tag..], &plain[..]);
    }
}
