//! Reading WAV. A file is walked chunk by chunk; from a file that can be
//! moved about in, every chunk is found first (so tags stored after the
//! samples reach the sink with the stream's shape) and the samples are
//! read last; from a stream the samples are handed on as they pass.

use super::{FORMAT_EXTENSIBLE, FORMAT_FLOAT, FORMAT_PCM, GUID_TAIL, info_key};
use crate::audio::metadata::{MAX_BYTES, loose_text};
use crate::audio::pcm::{self, Endian, Packing};
use crate::audio::{AudioError, AudioSink, Block, Layout, MAX_CHANNELS, Metadata, Notes};
use crate::audio::{SampleFormat, Source, Spec};
use crate::io::id3::read_id3;

/// The bytes a reader takes from the file at once, about.
const READ_BYTES: usize = 1 << 16;

/// What the `fmt ` chunk settles.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    pub(super) float: bool,
    pub(super) channels: u16,
    pub(super) sample_rate: u32,
    /// Bytes one sample takes in the file.
    pub(super) container: usize,
    /// The bits of those bytes that are the sample.
    pub(super) bits: u8,
    pub(super) mask: u32,
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from(le32(bytes, at)) | (u64::from(le32(bytes, at + 4)) << 32)
}

pub(super) fn format_name(tag: u16) -> &'static str {
    match tag {
        0x0002 => "Microsoft ADPCM",
        0x0006 => "A-law",
        0x0007 => "mu-law",
        0x0011 => "IMA ADPCM",
        0x0031 => "GSM",
        0x0050 | 0x0055 => "MPEG audio",
        _ => "a compressed format",
    }
}

pub(super) fn read_shape(body: &[u8]) -> Result<Shape, AudioError> {
    if body.len() < 16 {
        return Err(AudioError::malformed("the WAV format chunk is too short"));
    }
    let mut tag = le16(body, 0);
    let channels = le16(body, 2);
    let sample_rate = le32(body, 4);
    let block_align = usize::from(le16(body, 12));
    let stored_bits = le16(body, 14);
    let mut valid_bits = stored_bits;
    let mut mask = 0;
    if tag == FORMAT_EXTENSIBLE {
        if body.len() < 40 {
            return Err(AudioError::malformed(
                "the WAV extensible format chunk is too short",
            ));
        }
        let declared_valid = le16(body, 18);
        if declared_valid != 0 {
            valid_bits = declared_valid;
        }
        mask = le32(body, 20);
        if body[26..40] != GUID_TAIL {
            return Err(AudioError::unsupported(
                "WAV audio in a vendor's own sub-format is not supported: only PCM and IEEE float are read",
            ));
        }
        tag = le16(body, 24);
    }
    if tag != FORMAT_PCM && tag != FORMAT_FLOAT {
        return Err(AudioError::unsupported(format!(
            "WAV audio in format {tag:#06x} ({}) is not supported: only PCM and IEEE float are read",
            format_name(tag)
        )));
    }
    if channels == 0 || channels > MAX_CHANNELS {
        return Err(AudioError::malformed(
            "the WAV declares no channels, or more than 255",
        ));
    }
    if sample_rate == 0 {
        return Err(AudioError::malformed("the WAV declares no sample rate"));
    }
    let float = tag == FORMAT_FLOAT;
    let from_bits = usize::from(stored_bits).div_ceil(8);
    // The block size says how many bytes a sample has when it is whole
    // samples (12 bits in two bytes, 24 in four); the bit count
    // otherwise.
    let per_channel = block_align / usize::from(channels);
    let aligned = block_align % usize::from(channels) == 0 && per_channel >= from_bits;
    let container = if aligned { per_channel } else { from_bits };
    let plausible = if float {
        (stored_bits == 32 || stored_bits == 64) && container == usize::from(stored_bits) / 8
    } else {
        (1..=4).contains(&container) && valid_bits >= 1 && usize::from(valid_bits) <= container * 8
    };
    if !plausible {
        return Err(AudioError::unsupported(format!(
            "WAV samples of {stored_bits} bits in {container} bytes are not supported"
        )));
    }
    Ok(Shape {
        float,
        channels,
        sample_rate,
        container,
        bits: valid_bits as u8,
        mask,
    })
}

/// Reads an `INFO` list's fields into `metadata`, each only where the
/// file's ID3 tag has not already given the field.
fn read_info(body: &[u8], metadata: &mut Metadata) {
    let mut rest = body;
    while rest.len() >= 8 {
        let identifier = [rest[0], rest[1], rest[2], rest[3]];
        let size = le32(rest, 4) as usize;
        let end = (8 + size).min(rest.len());
        let text = loose_text(&rest[8..end]);
        metadata.add_if_absent(info_key(identifier), text);
        let padded = end + (size & 1);
        rest = rest.get(padded..).unwrap_or(&[]);
    }
}

/// Hands the samples at the source's position to the sink: `bytes` of
/// them, or all there are when the file does not say.
fn play(
    source: &mut Source<'_>,
    sink: &mut dyn AudioSink,
    shape: Shape,
    bytes: Option<u64>,
    metadata: &Metadata,
    notes: &mut Notes,
) -> Result<(), AudioError> {
    let frame_bytes = shape.container * usize::from(shape.channels);
    let format = match (shape.float, shape.container) {
        (true, 4) => SampleFormat::Float32,
        (true, _) => SampleFormat::Float64,
        (false, _) => SampleFormat::Int(shape.bits),
    };
    let frames = bytes.map(|bytes| bytes / frame_bytes as u64);
    if bytes.is_some_and(|bytes| bytes % frame_bytes as u64 != 0) {
        notes.warn("the audio ends inside a frame: the partial frame is dropped");
    }
    let spec = Spec {
        channels: shape.channels,
        sample_rate: shape.sample_rate,
        format,
        layout: Layout(shape.mask),
        frames,
    };
    sink.start(&spec, metadata)?;
    let block_frames = (READ_BYTES / frame_bytes).max(1);
    let mut buffer = vec![0u8; block_frames * frame_bytes];
    let packing = Packing {
        bytes: shape.container,
        endian: Endian::Little,
        offset_binary: shape.container == 1,
        padding: (shape.container as u32 * 8) - u32::from(shape.bits.min(32)),
    };
    let mut ints: Vec<i32> = Vec::new();
    let mut floats: Vec<f32> = Vec::new();
    let mut doubles: Vec<f64> = Vec::new();
    let mut left = frames.map(|frames| frames * frame_bytes as u64);
    let mut padding_used = false;
    loop {
        let want = match left {
            Some(left) => left.min(buffer.len() as u64) as usize,
            None => buffer.len(),
        };
        if want == 0 {
            break;
        }
        let got = source.fill(&mut buffer[..want])?;
        if got < want && left.is_some() {
            return Err(AudioError::malformed("the file ends before its audio does"));
        }
        let whole = got - got % frame_bytes;
        if got % frame_bytes != 0 {
            notes.warn("the audio ends inside a frame: the partial frame is dropped");
        }
        let bytes = &buffer[..whole];
        match format {
            SampleFormat::Int(_) => {
                ints.clear();
                padding_used |= pcm::unpack(bytes, packing, &mut ints);
                sink.block(Block::Int(&ints))?;
            }
            SampleFormat::Float32 => {
                floats.clear();
                pcm::unpack_f32(bytes, Endian::Little, &mut floats);
                sink.block(Block::Float32(&floats))?;
            }
            SampleFormat::Float64 => {
                doubles.clear();
                pcm::unpack_f64(bytes, Endian::Little, &mut doubles);
                sink.block(Block::Float64(&doubles))?;
            }
        }
        match &mut left {
            Some(left) => *left -= got as u64,
            None if got < want => break,
            None => {}
        }
    }
    if padding_used {
        notes.lose(format!(
            "samples carried bits below the {} the file declares valid: those bits are dropped",
            shape.bits
        ));
    }
    sink.finish()?;
    Ok(())
}

/// Reads a WAV file into `sink`: the stream's shape and tags, then the
/// samples block by block. Returns what was tolerated or dropped.
pub fn read_wav(source: &mut Source<'_>, sink: &mut dyn AudioSink) -> Result<Notes, AudioError> {
    let mut notes = Notes::default();
    let mut header = [0u8; 12];
    let got = source.fill(&mut header)?;
    let wide = &header[..4] == b"RF64" || &header[..4] == b"BW64";
    if got < 12 || !(wide || &header[..4] == b"RIFF") || &header[8..12] != b"WAVE" {
        return Err(AudioError::malformed("not a WAV file"));
    }
    let riff_size = le32(&header, 4);
    let mut metadata = Metadata::default();
    let mut shape: Option<Shape> = None;
    let mut wide_data_size: Option<u64> = None;
    // Where the samples are and how many bytes, for a file read last.
    let mut data: Option<(u64, Option<u64>)> = None;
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
        let size = u64::from(le32(&chunk, 4));
        if &identifier == b"data" {
            if played || data.is_some() {
                notes.warn("a second data chunk is dropped");
                source.skip(size + (size & 1))?;
                continue;
            }
            let unknown = size == u64::from(u32::MAX)
                || (size == 0 && (riff_size == 0 || riff_size == u32::MAX));
            let declared = match (unknown, wide_data_size) {
                (true, Some(wide_size)) if wide => Some(wide_size),
                (true, _) => None,
                (false, _) => Some(size),
            };
            if let Some(length) = source.length() {
                let there = length.saturating_sub(source.position());
                if declared.is_some_and(|declared| declared > there) {
                    notes.warn("the file is cut short: the audio that is there is kept");
                }
                let kept = declared.map_or(there, |declared| declared.min(there));
                data = Some((source.position(), Some(kept)));
                source.skip(kept + (kept & 1))?;
                continue;
            }
            let Some(shape) = shape else {
                return Err(AudioError::malformed(
                    "the WAV's samples come before its format",
                ));
            };
            play(source, sink, shape, declared, &metadata, &mut notes)?;
            played = true;
            match declared {
                Some(declared) => source.skip(declared & 1)?,
                None => break,
            };
            continue;
        }
        if let Some(length) = source.length()
            && size > length.saturating_sub(source.position())
        {
            notes.warn("the last chunk is cut short and dropped");
            break;
        }
        let mut tags = Metadata::default();
        match &identifier {
            b"ds64" if wide => {
                let body = source.read_bytes(size, 1 << 20)?;
                if body.len() < 24 {
                    return Err(AudioError::malformed("the RF64 size chunk is too short"));
                }
                wide_data_size = Some(le64(&body, 8));
            }
            b"fmt " => {
                if shape.is_some() {
                    return Err(AudioError::malformed("the WAV has two format chunks"));
                }
                let body = source.read_bytes(size, 1 << 16)?;
                shape = Some(read_shape(&body)?);
            }
            b"LIST" => {
                let body = source.read_bytes(size, MAX_BYTES)?;
                if body.starts_with(b"INFO") {
                    read_info(&body[4..], &mut tags);
                } else {
                    let kind = String::from_utf8_lossy(body.get(..4).unwrap_or(&[])).into_owned();
                    notes.warn(format!(
                        "a {kind} list chunk is dropped (it is not carried)"
                    ));
                }
            }
            b"id3 " | b"ID3 " => {
                let body = source.read_bytes(size, MAX_BYTES)?;
                tags = read_id3(&body, &mut notes);
            }
            b"fact" | b"JUNK" | b"junk" | b"PAD " | b"FLLR" | b"ds64" => {
                source.skip(size)?;
            }
            _ => {
                let kind = String::from_utf8_lossy(&identifier).into_owned();
                notes.warn(format!("a {kind} chunk is dropped (it is not carried)"));
                source.skip(size)?;
            }
        }
        if !tags.is_empty() {
            if played {
                notes.lose(
                    "tags stored after the audio are dropped: read from a stream, they arrive too late",
                );
            } else if &identifier == b"LIST" {
                for tag in tags.tags {
                    metadata.add_if_absent(tag.key, tag.value);
                }
            } else {
                // The ID3 tag is the fuller of the two: its fields win.
                let earlier = std::mem::replace(&mut metadata, tags);
                for tag in earlier.tags {
                    metadata.add_if_absent(tag.key, tag.value);
                }
            }
            if metadata.bytes() > MAX_BYTES {
                return Err(AudioError::malformed(
                    "the file's tags are too large to hold",
                ));
            }
        }
        source.skip(size & 1)?;
    }
    if played {
        return Ok(notes);
    }
    match (data, shape) {
        (Some((position, bytes)), Some(shape)) => {
            source.seek_to(position)?;
            play(source, sink, shape, bytes, &metadata, &mut notes)?;
            Ok(notes)
        }
        (None, _) => Err(AudioError::malformed("the WAV holds no audio")),
        (_, None) => Err(AudioError::malformed("the WAV has no format chunk")),
    }
}
