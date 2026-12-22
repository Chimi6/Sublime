//! Writing WAV. The header states every size before the samples. A
//! stream whose length is known is written as it arrives with them; one
//! of unknown length is written as it arrives too, its sizes stated as
//! unknown (`0xFFFFFFFF`, which readers take as running to the end of
//! the file, as ffmpeg writes to a pipe) and, when the output can be
//! rewound, amended once the length is known (`WavWriter::amendment`).
//! Tags go before the samples, where a reader of a stream finds them in
//! time.

use std::io::{self, Write};

use super::{FORMAT_EXTENSIBLE, FORMAT_FLOAT, FORMAT_PCM, GUID_TAIL, info_identifier};
use crate::audio::pcm::{self, Endian, Packing};
use crate::audio::{AudioSink, Block, Layout, Metadata, Notes, Spec, cannot_hold};
use crate::io::id3::{MAX_TAG_BYTES, write_id3};

pub struct WavWriter<'a> {
    output: &'a mut dyn Write,
    spec: Option<Spec>,
    /// The chunks between the format and the samples: tags.
    tags: Vec<u8>,
    /// Sample bytes not yet written.
    bytes: Vec<u8>,
    /// Whether the output takes an amendment (`Context::output_rewindable`).
    rewindable: bool,
    /// The header written with its sizes unknown, when the length was.
    unstated: Option<usize>,
    /// The header with the sizes, to write over the first one.
    amendment: Option<Vec<u8>>,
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
    /// A writer whose output cannot be rewound: a stream of unknown
    /// length is written with its sizes unknown.
    pub fn new(output: &'a mut dyn Write) -> WavWriter<'a> {
        WavWriter {
            output,
            spec: None,
            tags: Vec::new(),
            bytes: Vec::new(),
            rewindable: false,
            unstated: None,
            amendment: None,
            frames: 0,
            notes: Notes::default(),
        }
    }

    /// A writer whose owner writes `amendment` over the output's start
    /// once it is done (a file, a buffer).
    pub fn rewindable(output: &'a mut dyn Write) -> WavWriter<'a> {
        let mut writer = WavWriter::new(output);
        writer.rewindable = true;
        writer
    }

    /// The header with the stream's sizes, to write at offset 0 over
    /// the one written with them unknown.
    pub fn amendment(&self) -> Option<(u64, Vec<u8>)> {
        self.amendment.clone().map(|bytes| (0, bytes))
    }

    /// Everything before the samples, for `frames` frames, or with every
    /// size unknown for `None`.
    fn header(&self, spec: &Spec, frames: Option<u64>) -> io::Result<Vec<u8>> {
        let channels = spec.channels;
        let container = spec.format.bytes();
        let frame_bytes = container as u64 * u64::from(channels);
        let unknown = frames.is_none();
        let frames = frames.unwrap_or(0);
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
            let stated = if wide || unknown {
                u32::MAX
            } else {
                frames as u32
            };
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
            let stated = if unknown { u32::MAX } else { riff_size as u32 };
            file.extend_from_slice(b"RIFF");
            file.extend_from_slice(&stated.to_le_bytes());
            file.extend_from_slice(b"WAVE");
        }
        file.extend_from_slice(&head);
        file.extend_from_slice(b"data");
        let stated = if wide || unknown {
            u32::MAX
        } else {
            data_bytes as u32
        };
        file.extend_from_slice(&stated.to_le_bytes());
        Ok(file)
    }
}

impl AudioSink for WavWriter<'_> {
    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        self.tags = tag_chunks(metadata, &mut self.notes);
        self.spec = Some(*spec);
        let header = self.header(spec, spec.frames)?;
        if spec.frames.is_none() {
            self.unstated = Some(header.len());
        }
        self.output.write_all(&header)
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        let Some(spec) = self.spec else {
            return Err(io::Error::other("audio samples before the audio's shape"));
        };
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
        self.output.write_all(&self.bytes)?;
        self.bytes.clear();
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        let Some(spec) = self.spec else {
            return Err(io::Error::other("the audio ended before it started"));
        };
        // Whether the data chunk's size is stated: a reader of one that
        // is not reads to the end, so it gets no padding byte.
        let mut sized = true;
        if let Some(unstated) = self.unstated {
            let header = self.header(&spec, Some(self.frames))?;
            sized = self.rewindable && header.len() == unstated;
            if !self.rewindable {
                self.notes.warn(
                    "the output cannot be rewound, so the WAV's sizes are written as unknown (0xFFFFFFFF), which readers take as running to the end of the file",
                );
            } else if header.len() == unstated {
                self.amendment = Some(header);
            } else {
                // Past 4 GiB the sizes go in a `ds64` chunk the header
                // has no room for.
                self.notes.warn(
                    "the WAV passed 4 GiB, so its sizes are left as unknown (0xFFFFFFFF), which readers take as running to the end of the file",
                );
            }
        } else if spec.frames != Some(self.frames) {
            return Err(io::Error::other(
                "the audio ended with another number of frames than it declared",
            ));
        }
        let data_bytes = self.frames * spec.frame_bytes() as u64;
        if sized && data_bytes % 2 == 1 {
            self.output.write_all(&[0])?;
        }
        Ok(())
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}
