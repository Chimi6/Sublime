//! Writing WAV. The header states every size before the samples, so a
//! stream whose length is known is written as it arrives; one of unknown
//! length is held (within the hub's budget) until it ends. Tags go
//! before the samples, where a reader of a stream finds them in time.

use std::io::{self, Write};

use super::{FORMAT_EXTENSIBLE, FORMAT_FLOAT, FORMAT_PCM, GUID_TAIL, info_identifier};
use crate::audio::pcm::{self, Endian, Packing};
use crate::audio::{AudioSink, Block, Layout, Metadata, Notes, Spec, cannot_hold};
use crate::io::id3::{MAX_TAG_BYTES, write_id3};
use crate::limits;

pub struct WavWriter<'a> {
    output: &'a mut dyn Write,
    spec: Option<Spec>,
    /// The chunks between the format and the samples: tags.
    tags: Vec<u8>,
    /// Sample bytes not yet written; all of them when the length is not
    /// known until the end.
    bytes: Vec<u8>,
    held: bool,
    frames: u64,
    notes: Notes,
}

fn chunk(bytes: &mut Vec<u8>, identifier: &[u8; 4], body: &[u8]) {
    bytes.extend_from_slice(identifier);
    bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(body);
    if body.len() % 2 == 1 {
        bytes.push(0);
    }
}

/// The tag chunks for `metadata`: an `INFO` list of the fields it has
/// names for, and, when anything is left over (another field, a second
/// value, a picture), an `id3 ` chunk holding everything.
fn tag_chunks(metadata: &Metadata, notes: &mut Notes) -> Vec<u8> {
    let mut chunks = Vec::new();
    let mut info = b"INFO".to_vec();
    let mut used: Vec<[u8; 4]> = Vec::new();
    let mut leftover = !metadata.pictures.is_empty();
    for tag in &metadata.tags {
        match info_identifier(&tag.key).filter(|identifier| !used.contains(identifier)) {
            Some(identifier) => {
                used.push(identifier);
                let mut text = tag.value.replace('\0', " ").into_bytes();
                text.push(0);
                chunk(&mut info, &identifier, &text);
            }
            None => leftover = true,
        }
    }
    if info.len() > 4 {
        chunk(&mut chunks, b"LIST", &info);
    }
    if leftover {
        let tag = write_id3(metadata);
        if tag.len() > MAX_TAG_BYTES {
            notes.lose("the tags and pictures are too large for an ID3 chunk and are dropped");
        } else {
            chunk(&mut chunks, b"id3 ", &tag);
        }
    }
    chunks
}

impl<'a> WavWriter<'a> {
    pub fn new(output: &'a mut dyn Write) -> WavWriter<'a> {
        WavWriter {
            output,
            spec: None,
            tags: Vec::new(),
            bytes: Vec::new(),
            held: false,
            frames: 0,
            notes: Notes::default(),
        }
    }

    /// Writes everything before the samples, for `frames` frames.
    fn write_header(&mut self, spec: &Spec, frames: u64) -> io::Result<()> {
        let channels = spec.channels;
        let container = spec.format.bytes();
        let frame_bytes = container as u64 * u64::from(channels);
        let data_bytes = frames
            .checked_mul(frame_bytes)
            .ok_or_else(|| cannot_hold("the audio is too long for a WAV file"))?;
        let float = spec.format.is_float();
        let bits = spec.format.bits();
        let extensible = channels > 2
            || (!float && (bits > 16 || bits % 8 != 0))
            || spec.layout.differs_from_implied(channels);
        let tag = if float { FORMAT_FLOAT } else { FORMAT_PCM };
        let mut format = Vec::with_capacity(40);
        let written_tag = if extensible { FORMAT_EXTENSIBLE } else { tag };
        format.extend_from_slice(&written_tag.to_le_bytes());
        format.extend_from_slice(&channels.to_le_bytes());
        format.extend_from_slice(&spec.sample_rate.to_le_bytes());
        let byte_rate = u64::from(spec.sample_rate) * frame_bytes;
        format.extend_from_slice(&(byte_rate.min(u64::from(u32::MAX)) as u32).to_le_bytes());
        format.extend_from_slice(&(frame_bytes as u16).to_le_bytes());
        format.extend_from_slice(&((container * 8) as u16).to_le_bytes());
        if extensible {
            let mask = if spec.layout.is_specified() {
                spec.layout
            } else {
                Layout::implied(channels)
            };
            format.extend_from_slice(&22u16.to_le_bytes());
            format.extend_from_slice(&(bits as u16).to_le_bytes());
            format.extend_from_slice(&mask.0.to_le_bytes());
            format.extend_from_slice(&tag.to_le_bytes());
            format.extend_from_slice(&GUID_TAIL);
        } else if float {
            format.extend_from_slice(&0u16.to_le_bytes());
        }
        let mut head = Vec::with_capacity(128 + self.tags.len());
        chunk(&mut head, b"fmt ", &format);
        let padded_data = data_bytes + (data_bytes & 1);
        // RIFF's size counts everything after itself: the form type,
        // every chunk, and (for RF64) the 36 bytes of the size chunk.
        let mut riff_size = 4 + head.len() as u64 + self.tags.len() as u64 + 8 + padded_data;
        if float {
            riff_size += 12;
        }
        let wide = riff_size > u64::from(u32::MAX) || data_bytes > u64::from(u32::MAX);
        if float {
            let stated = if wide { u32::MAX } else { frames as u32 };
            chunk(&mut head, b"fact", &stated.to_le_bytes());
        }
        head.extend_from_slice(&self.tags);
        let mut file = Vec::with_capacity(head.len() + 64);
        if wide {
            riff_size += 36;
            file.extend_from_slice(b"RF64");
            file.extend_from_slice(&u32::MAX.to_le_bytes());
            file.extend_from_slice(b"WAVE");
            let mut sizes = Vec::with_capacity(28);
            sizes.extend_from_slice(&riff_size.to_le_bytes());
            sizes.extend_from_slice(&data_bytes.to_le_bytes());
            sizes.extend_from_slice(&frames.to_le_bytes());
            sizes.extend_from_slice(&0u32.to_le_bytes());
            chunk(&mut file, b"ds64", &sizes);
        } else {
            file.extend_from_slice(b"RIFF");
            file.extend_from_slice(&(riff_size as u32).to_le_bytes());
            file.extend_from_slice(b"WAVE");
        }
        file.extend_from_slice(&head);
        file.extend_from_slice(b"data");
        let stated = if wide { u32::MAX } else { data_bytes as u32 };
        file.extend_from_slice(&stated.to_le_bytes());
        self.output.write_all(&file)
    }
}

impl AudioSink for WavWriter<'_> {
    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        self.tags = tag_chunks(metadata, &mut self.notes);
        self.spec = Some(*spec);
        match spec.frames {
            Some(frames) => self.write_header(spec, frames),
            None => {
                self.held = true;
                Ok(())
            }
        }
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        let Some(spec) = self.spec else {
            return Err(io::Error::other("audio samples before the audio's shape"));
        };
        let before = self.bytes.len();
        match block {
            Block::Int(samples) => {
                let bits = spec.format.bits() as u8;
                let packing = Packing::new(bits, Endian::Little, true);
                pcm::pack(samples, packing, &mut self.bytes);
            }
            Block::Float32(samples) => pcm::pack_f32(samples, Endian::Little, &mut self.bytes),
            Block::Float64(samples) => pcm::pack_f64(samples, Endian::Little, &mut self.bytes),
        }
        self.frames += (block.samples() / usize::from(spec.channels)) as u64;
        if self.held {
            limits::bytes(self.bytes.len() as u64, 1)?;
            return Ok(());
        }
        debug_assert_eq!(before, 0);
        self.output.write_all(&self.bytes)?;
        self.bytes.clear();
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(spec) = self.spec else {
            return Err(io::Error::other("the audio ended before it started"));
        };
        if self.held {
            self.write_header(&spec, self.frames)?;
            self.output.write_all(&self.bytes)?;
            self.bytes = Vec::new();
        } else if spec.frames != Some(self.frames) {
            return Err(io::Error::other(
                "the audio ended with another number of frames than it declared",
            ));
        }
        let data_bytes = self.frames * spec.frame_bytes() as u64;
        if data_bytes % 2 == 1 {
            self.output.write_all(&[0])?;
        }
        Ok(())
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}
