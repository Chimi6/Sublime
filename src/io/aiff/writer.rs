//! Writing AIFF. Integers go in a plain AIFF, big-endian; floats need
//! AIFF-C (`fl32`, `fl64`). Sizes are 32 bits with no wider form, so a
//! stream past 4 GiB is refused. Tags go before the samples. A stream of
//! unknown length is written as it arrives when the output can be
//! rewound, and its sizes amended at the end (`AiffWriter::amendment`);
//! otherwise it is held (within the hub's budget) until it ends, since
//! AIFF has no way to say a size is unknown.

use std::io::{self, Write};

use super::{AIFC_VERSION, TEXT_CHUNKS, rate_to_extended};
use crate::audio::pcm::{self, Endian, Packing};
use crate::audio::{AudioSink, Block, Metadata, Notes, SampleFormat, Spec, cannot_hold};
use crate::io::id3::{MAX_TAG_BYTES, write_id3};
use crate::limits;

pub struct AiffWriter<'a> {
    output: &'a mut dyn Write,
    spec: Option<Spec>,
    tags: Vec<u8>,
    bytes: Vec<u8>,
    held: bool,
    /// Whether the output takes an amendment (`Context::output_rewindable`).
    rewindable: bool,
    /// The length of the header written before the length was known.
    unstated: Option<usize>,
    /// The header with the sizes, to write over the first one.
    amendment: Option<Vec<u8>>,
    frames: u64,
    notes: Notes,
}

fn chunk(bytes: &mut Vec<u8>, identifier: &[u8; 4], body: &[u8]) {
    bytes.extend_from_slice(identifier);
    bytes.extend_from_slice(&(body.len() as u32).to_be_bytes());
    bytes.extend_from_slice(body);
    if body.len() % 2 == 1 {
        bytes.push(0);
    }
}

/// The tag chunks for `metadata`: the text chunks for the four fields
/// they name, and, when anything is left over, an `ID3 ` chunk holding
/// everything.
fn tag_chunks(metadata: &Metadata, notes: &mut Notes) -> Vec<u8> {
    let mut chunks = Vec::new();
    let mut used: Vec<[u8; 4]> = Vec::new();
    let mut leftover = !metadata.pictures.is_empty();
    for tag in &metadata.tags {
        let identifier = TEXT_CHUNKS
            .iter()
            .find(|(_, key)| *key == tag.key)
            .map(|(identifier, _)| **identifier)
            // Only annotations may repeat.
            .filter(|identifier| identifier == b"ANNO" || !used.contains(identifier));
        match identifier {
            Some(identifier) => {
                used.push(identifier);
                chunk(&mut chunks, &identifier, tag.value.as_bytes());
            }
            None => leftover = true,
        }
    }
    if leftover {
        let tag = write_id3(metadata);
        if tag.len() > MAX_TAG_BYTES {
            notes.lose("the tags and pictures are too large for an ID3 chunk and are dropped");
        } else {
            chunk(&mut chunks, b"ID3 ", &tag);
        }
    }
    chunks
}

impl<'a> AiffWriter<'a> {
    pub fn new(output: &'a mut dyn Write) -> AiffWriter<'a> {
        AiffWriter {
            output,
            spec: None,
            tags: Vec::new(),
            bytes: Vec::new(),
            held: false,
            rewindable: false,
            unstated: None,
            amendment: None,
            frames: 0,
            notes: Notes::default(),
        }
    }

    /// A writer whose owner writes `amendment` over the output's start
    /// once it is done (a file, a buffer).
    pub fn rewindable(output: &'a mut dyn Write) -> AiffWriter<'a> {
        let mut writer = AiffWriter::new(output);
        writer.rewindable = true;
        writer
    }

    /// The header with the stream's sizes, to write at offset 0 over the
    /// one written before the length was known.
    pub fn amendment(&self) -> Option<(u64, Vec<u8>)> {
        self.amendment.clone().map(|bytes| (0, bytes))
    }

    fn write_header(&mut self, spec: &Spec, frames: u64) -> io::Result<()> {
        let file = self.header(spec, frames)?;
        self.output.write_all(&file)
    }

    /// Everything before the samples, for `frames` frames.
    fn header(&self, spec: &Spec, frames: u64) -> io::Result<Vec<u8>> {
        let too_long =
            || cannot_hold("the audio is too long for an AIFF file, which ends at 4 GiB");
        let frame_bytes = spec.frame_bytes() as u64;
        let data_bytes = frames.checked_mul(frame_bytes).ok_or_else(too_long)?;
        let frame_count = u32::try_from(frames).map_err(|_| too_long())?;
        let coding: Option<(&[u8; 4], &str)> = match spec.format {
            SampleFormat::Int(_) => None,
            SampleFormat::Float32 => Some((b"fl32", "32-bit floating point")),
            SampleFormat::Float64 => Some((b"fl64", "64-bit floating point")),
        };
        let mut common = Vec::with_capacity(48);
        common.extend_from_slice(&spec.channels.to_be_bytes());
        common.extend_from_slice(&frame_count.to_be_bytes());
        common.extend_from_slice(&(spec.format.bits() as u16).to_be_bytes());
        common.extend_from_slice(&rate_to_extended(spec.sample_rate));
        if let Some((identifier, name)) = coding {
            common.extend_from_slice(identifier);
            common.push(name.len() as u8);
            common.extend_from_slice(name.as_bytes());
            if name.len() % 2 == 0 {
                common.push(0);
            }
        }
        let mut head = Vec::with_capacity(96 + self.tags.len());
        if coding.is_some() {
            chunk(&mut head, b"FVER", &AIFC_VERSION.to_be_bytes());
        }
        chunk(&mut head, b"COMM", &common);
        head.extend_from_slice(&self.tags);
        let sound_size = data_bytes.checked_add(8).ok_or_else(too_long)?;
        let form_size = 4 + head.len() as u64 + 8 + sound_size + (sound_size & 1);
        let form_size = u32::try_from(form_size).map_err(|_| too_long())?;
        let mut file = Vec::with_capacity(head.len() + 32);
        file.extend_from_slice(b"FORM");
        file.extend_from_slice(&form_size.to_be_bytes());
        file.extend_from_slice(if coding.is_some() { b"AIFC" } else { b"AIFF" });
        file.extend_from_slice(&head);
        file.extend_from_slice(b"SSND");
        file.extend_from_slice(&(sound_size as u32).to_be_bytes());
        file.extend_from_slice(&[0; 8]);
        Ok(file)
    }
}

impl AudioSink for AiffWriter<'_> {
    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        if spec.channels > i16::MAX as u16 {
            return Err(cannot_hold("AIFF holds at most 32767 channels"));
        }
        // A layout that is the one the channel count implies says
        // nothing a reader of the AIFF will not assume.
        if spec.layout.differs_from_implied(spec.channels) {
            self.notes.lose(
                "AIFF does not store which speaker each channel feeds: the channels keep their order and the layout is dropped",
            );
        }
        self.tags = tag_chunks(metadata, &mut self.notes);
        self.spec = Some(*spec);
        match spec.frames {
            Some(frames) => self.write_header(spec, frames),
            None if self.rewindable => {
                // Sizes for no samples, amended at the end.
                let header = self.header(spec, 0)?;
                self.unstated = Some(header.len());
                self.output.write_all(&header)
            }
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
        match block {
            Block::Int(samples) => {
                let bits = spec.format.bits() as u8;
                let packing = Packing::new(bits, Endian::Big, false);
                pcm::pack(samples, packing, &mut self.bytes);
            }
            Block::Float32(samples) => pcm::pack_f32(samples, Endian::Big, &mut self.bytes),
            Block::Float64(samples) => pcm::pack_f64(samples, Endian::Big, &mut self.bytes),
        }
        self.frames += (block.samples() / usize::from(spec.channels)) as u64;
        if self.held {
            limits::bytes(self.bytes.len() as u64, 1)?;
            return Ok(());
        }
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
        } else if let Some(unstated) = self.unstated {
            let header = self.header(&spec, self.frames)?;
            if header.len() != unstated {
                return Err(io::Error::other("the AIFF header changed length"));
            }
            self.amendment = Some(header);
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
