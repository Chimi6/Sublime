//! Reading AIFF and AIFF-C. As with WAV, a file that can be moved about
//! in is walked whole first, so the description and tags that follow the
//! samples are known before the samples are handed on; a stream is
//! handed on as it passes.

use super::{TEXT_CHUNKS, rate_from_extended};
use crate::audio::metadata::{MAX_BYTES, loose_text};
use crate::audio::pcm::{self, Endian, Packing};
use crate::audio::{AudioError, AudioSink, Block, Layout, MAX_CHANNELS, Metadata, Notes};
use crate::audio::{SampleFormat, Source, Spec};
use crate::io::id3::read_id3;

const READ_BYTES: usize = 1 << 16;

/// What the common chunk settles.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    pub(super) channels: u16,
    pub(super) frames: u64,
    pub(super) sample_rate: u32,
    pub(super) format: SampleFormat,
    pub(super) endian: Endian,
    /// One-byte samples around 128 (`raw `) rather than signed.
    pub(super) offset_binary: bool,
}

impl Shape {
    fn frame_bytes(&self) -> usize {
        self.format.bytes() * usize::from(self.channels)
    }
}

fn be16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

pub(super) fn read_shape(
    body: &[u8],
    compressed: bool,
    notes: &mut Notes,
) -> Result<Shape, AudioError> {
    let needed = if compressed { 22 } else { 18 };
    if body.len() < needed {
        return Err(AudioError::malformed("the AIFF common chunk is too short"));
    }
    let channels = be16(body, 0);
    let frames = u64::from(be32(body, 2));
    let bits = be16(body, 6);
    let mut extended = [0u8; 10];
    extended.copy_from_slice(&body[8..18]);
    if channels == 0 || channels > MAX_CHANNELS {
        return Err(AudioError::malformed(
            "the AIFF declares no channels, or more than 255",
        ));
    }
    let Some(rate) = rate_from_extended(&extended).filter(|rate| *rate <= f64::from(u32::MAX))
    else {
        return Err(AudioError::malformed("the AIFF declares no sample rate"));
    };
    let sample_rate = (rate.round() as u32).max(1);
    if rate.fract() != 0.0 {
        notes.lose(format!(
            "the sample rate {rate:.3} Hz is rounded to {sample_rate} Hz"
        ));
    }
    let coding: [u8; 4] = if compressed {
        [body[18], body[19], body[20], body[21]]
    } else {
        *b"NONE"
    };
    let integer = |bits: u16| {
        if (1..=32).contains(&bits) {
            Ok(SampleFormat::Int(bits as u8))
        } else {
            Err(AudioError::unsupported(format!(
                "AIFF samples of {bits} bits are not supported"
            )))
        }
    };
    let (format, endian, offset_binary) = match &coding {
        b"NONE" | b"twos" | b"in24" | b"in32" => (integer(bits)?, Endian::Big, false),
        b"sowt" => (integer(bits)?, Endian::Little, false),
        b"raw " if bits <= 8 => (integer(bits)?, Endian::Big, true),
        b"fl32" | b"FL32" => (SampleFormat::Float32, Endian::Big, false),
        b"fl64" | b"FL64" => (SampleFormat::Float64, Endian::Big, false),
        _ => {
            let name = String::from_utf8_lossy(&coding).into_owned();
            return Err(AudioError::unsupported(format!(
                "AIFF-C audio compressed as '{name}' is not supported: only PCM and floats are read"
            )));
        }
    };
    Ok(Shape {
        channels,
        frames,
        sample_rate,
        format,
        endian,
        offset_binary,
    })
}

/// Hands `frames` frames at the source's position to the sink.
fn play(
    source: &mut Source<'_>,
    sink: &mut dyn AudioSink,
    shape: Shape,
    frames: u64,
    metadata: &Metadata,
) -> Result<(), AudioError> {
    let frame_bytes = shape.frame_bytes();
    let spec = Spec {
        channels: shape.channels,
        sample_rate: shape.sample_rate,
        format: shape.format,
        layout: Layout::UNSPECIFIED,
        frames: Some(frames),
    };
    sink.start(&spec, metadata)?;
    let block_frames = (READ_BYTES / frame_bytes).max(1);
    let mut buffer = vec![0u8; block_frames * frame_bytes];
    let mut ints: Vec<i32> = Vec::new();
    let mut floats: Vec<f32> = Vec::new();
    let mut doubles: Vec<f64> = Vec::new();
    let mut left = frames * frame_bytes as u64;
    while left > 0 {
        let want = left.min(buffer.len() as u64) as usize;
        let got = source.fill(&mut buffer[..want])?;
        if got < want {
            return Err(AudioError::malformed("the file ends before its audio does"));
        }
        let bytes = &buffer[..want];
        match shape.format {
            SampleFormat::Int(bits) => {
                ints.clear();
                let packing = Packing::new(bits, shape.endian, shape.offset_binary);
                pcm::unpack(bytes, packing, &mut ints);
                sink.block(Block::Int(&ints))?;
            }
            SampleFormat::Float32 => {
                floats.clear();
                pcm::unpack_f32(bytes, shape.endian, &mut floats);
                sink.block(Block::Float32(&floats))?;
            }
            SampleFormat::Float64 => {
                doubles.clear();
                pcm::unpack_f64(bytes, shape.endian, &mut doubles);
                sink.block(Block::Float64(&doubles))?;
            }
        }
        left -= want as u64;
    }
    sink.finish()?;
    Ok(())
}

/// The tags to hand on: the ID3 tag's, and the text chunks' for every
/// field the ID3 tag does not give.
fn combine(tagged: &Metadata, native: &Metadata) -> Metadata {
    let mut metadata = tagged.clone();
    for tag in &native.tags {
        if !tagged.has(&tag.key) {
            metadata.add(tag.key.clone(), tag.value.clone());
        }
    }
    metadata
}

/// Reads an AIFF or AIFF-C file into `sink`. Returns what was tolerated
/// or dropped.
pub fn read_aiff(source: &mut Source<'_>, sink: &mut dyn AudioSink) -> Result<Notes, AudioError> {
    let mut notes = Notes::default();
    let mut header = [0u8; 12];
    let got = source.fill(&mut header)?;
    let compressed = &header[8..12] == b"AIFC";
    if got < 12 || &header[..4] != b"FORM" || !(compressed || &header[8..12] == b"AIFF") {
        return Err(AudioError::malformed("not an AIFF file"));
    }
    let mut native = Metadata::default();
    let mut tagged = Metadata::default();
    let mut shape: Option<Shape> = None;
    // Where the samples start and the bytes of them there are.
    let mut data: Option<(u64, u64)> = None;
    let mut played = false;
    loop {
        let mut chunk = [0u8; 8];
        let got = source.fill(&mut chunk)?;
        if got == 0 {
            break;
        }
        if got < 8 {
            notes.warn("stray bytes after the last chunk are dropped");
            break;
        }
        let identifier = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let size = u64::from(be32(&chunk, 4));
        if &identifier == b"SSND" {
            if played || data.is_some() {
                notes.warn("a second sound chunk is dropped");
                source.skip(size + (size & 1))?;
                continue;
            }
            let mut offsets = [0u8; 8];
            source.read_exact(&mut offsets)?;
            let offset = u64::from(be32(&offsets, 0));
            source.skip(offset)?;
            let declared = size.saturating_sub(8 + offset);
            if let Some(length) = source.length() {
                let there = length.saturating_sub(source.position());
                let kept = declared.min(there);
                data = Some((source.position(), kept));
                source.skip(kept + (size & 1))?;
                continue;
            }
            let Some(shape) = shape else {
                return Err(AudioError::malformed(
                    "the AIFF's samples come before its description",
                ));
            };
            let wanted = shape.frames * shape.frame_bytes() as u64;
            if wanted > declared {
                return Err(AudioError::malformed(
                    "the AIFF declares more frames than its sound chunk holds",
                ));
            }
            let metadata = combine(&tagged, &native);
            play(source, sink, shape, shape.frames, &metadata)?;
            played = true;
            source.skip(declared - wanted + (size & 1))?;
            continue;
        }
        if let Some(length) = source.length()
            && size > length.saturating_sub(source.position())
        {
            notes.warn("the last chunk is cut short and dropped");
            break;
        }
        let text_key = TEXT_CHUNKS
            .iter()
            .find(|(known, _)| **known == identifier)
            .map(|(_, key)| key.clone());
        let mut late = false;
        match (&identifier, text_key) {
            (b"COMM", _) => {
                if shape.is_some() {
                    return Err(AudioError::malformed("the AIFF has two common chunks"));
                }
                let body = source.read_bytes(size, 1 << 16)?;
                shape = Some(read_shape(&body, compressed, &mut notes)?);
            }
            (_, Some(key)) => {
                let body = source.read_bytes(size, MAX_BYTES)?;
                native.add(key, loose_text(&body));
                late = played;
            }
            (b"ID3 " | b"id3 ", _) => {
                let body = source.read_bytes(size, MAX_BYTES)?;
                tagged.merge(read_id3(&body, &mut notes));
                late = played;
            }
            (b"FVER" | b"JUNK" | b"junk" | b"PAD ", _) => {
                source.skip(size)?;
            }
            _ => {
                let kind = String::from_utf8_lossy(&identifier).into_owned();
                notes.warn(format!("a {kind} chunk is dropped (it is not carried)"));
                source.skip(size)?;
            }
        }
        if late {
            notes.lose(
                "tags stored after the audio are dropped: read from a stream, they arrive too late",
            );
        }
        if native.bytes() + tagged.bytes() > MAX_BYTES {
            return Err(AudioError::malformed(
                "the file's tags are too large to hold",
            ));
        }
        source.skip(size & 1)?;
    }
    if played {
        return Ok(notes);
    }
    let Some(shape) = shape else {
        return Err(AudioError::malformed("the AIFF has no common chunk"));
    };
    let frame_bytes = shape.frame_bytes() as u64;
    let metadata = combine(&tagged, &native);
    match data {
        Some((position, bytes)) => {
            let there = bytes / frame_bytes;
            if there < shape.frames {
                notes.warn("the file is cut short: the audio that is there is kept");
            }
            source.seek_to(position)?;
            play(source, sink, shape, shape.frames.min(there), &metadata)?;
        }
        // No sound chunk is allowed when there are no frames.
        None if shape.frames == 0 => play(source, sink, shape, 0, &metadata)?,
        None => return Err(AudioError::malformed("the AIFF holds no audio")),
    }
    Ok(notes)
}
