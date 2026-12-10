//! Reading a FLAC file: the metadata blocks into the hub's metadata, then
//! the frames one at a time out of a window on the file, each handed to
//! the sink as a block. The decoded samples' MD5 is checked against the
//! stream's signature at the end.

use super::decode::{Decoder, FrameError, MAX_HEADER_BYTES};
use super::md5::Md5;
use super::meta::{self, StreamInfo};
use crate::audio::metadata::MAX_BYTES;
use crate::audio::pcm::{self, Endian, Packing};
use crate::audio::{AudioError, AudioSink, Block, Layout, Metadata, Notes, SampleFormat};
use crate::audio::{Source, Spec};

/// The bytes kept ready ahead of the decoder, when the file has them:
/// several ordinary frames.
const AHEAD: usize = 1 << 17;

/// The window's first size, and the most it grows to: past the largest
/// frame the format can describe (65535 samples of eight 33-bit
/// channels, stored verbatim).
const WINDOW: usize = 1 << 18;
const MAX_WINDOW: usize = 1 << 23;

/// A sliding window on the file's bytes.
struct Window {
    bytes: Vec<u8>,
    start: usize,
    end: usize,
    at_end: bool,
}

impl Window {
    fn new() -> Window {
        Window {
            bytes: vec![0; WINDOW],
            start: 0,
            end: 0,
            at_end: false,
        }
    }

    fn held(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    /// Reads more of the file behind what is held; `grow` first doubles
    /// the window. False when nothing more could be added.
    fn refill(&mut self, source: &mut Source<'_>, grow: bool) -> Result<bool, AudioError> {
        if self.at_end {
            return Ok(false);
        }
        self.bytes.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        if grow {
            if self.bytes.len() >= MAX_WINDOW {
                return Err(AudioError::malformed(
                    "a FLAC frame is larger than any frame can be",
                ));
            }
            self.bytes.resize(self.bytes.len() * 2, 0);
        }
        let read = source.fill(&mut self.bytes[self.end..])?;
        self.at_end = self.end + read < self.bytes.len();
        self.end += read;
        Ok(read > 0)
    }
}

/// Reads the metadata blocks after the `fLaC` marker. Returns the stream
/// description, the tags and pictures, and the speaker mask if any.
fn read_blocks(
    source: &mut Source<'_>,
    notes: &mut Notes,
) -> Result<(StreamInfo, Metadata, Option<Layout>), AudioError> {
    let mut info: Option<StreamInfo> = None;
    let mut metadata = Metadata::default();
    let mut layout = None;
    loop {
        let mut header = [0u8; 4];
        source.read_exact(&mut header)?;
        let last = header[0] & 0x80 != 0;
        let kind = header[0] & 0x7F;
        let length = u64::from(u32::from_be_bytes([0, header[1], header[2], header[3]]));
        match (kind, &info) {
            (meta::BLOCK_STREAMINFO, None) => {
                let body = source.read_bytes(length, 1 << 16)?;
                info = Some(StreamInfo::parse(&body)?);
            }
            (_, None) => {
                return Err(AudioError::malformed(
                    "the FLAC does not start with its stream description",
                ));
            }
            (meta::BLOCK_VORBIS_COMMENT, Some(_)) => {
                let body = source.read_bytes(length, MAX_BYTES)?;
                layout = meta::read_comments(&body, &mut metadata, notes).or(layout);
            }
            (meta::BLOCK_PICTURE, Some(_)) => {
                let body = source.read_bytes(length, MAX_BYTES)?;
                match meta::read_picture(&body) {
                    Some(picture) => metadata.pictures.push(picture),
                    None => notes.warn("a damaged FLAC picture block is dropped"),
                }
            }
            (kind, Some(_)) => {
                match kind {
                    meta::BLOCK_APPLICATION => {
                        notes.warn("an application's own FLAC block is dropped (it is not carried)")
                    }
                    meta::BLOCK_CUESHEET => {
                        notes.warn("the FLAC's cue sheet is dropped (it is not carried)")
                    }
                    meta::BLOCK_STREAMINFO => {
                        return Err(AudioError::malformed(
                            "the FLAC has two stream descriptions",
                        ));
                    }
                    _ => {}
                }
                if source.skip(length)? < length {
                    return Err(AudioError::malformed("the file ends inside a chunk"));
                }
            }
        }
        if metadata.bytes() > MAX_BYTES {
            return Err(AudioError::malformed(
                "the file's tags are too large to hold",
            ));
        }
        if last {
            break;
        }
    }
    match info {
        Some(info) => Ok((info, metadata, layout)),
        None => Err(AudioError::malformed(
            "the FLAC does not start with its stream description",
        )),
    }
}

/// Reads a FLAC file into `sink`. Returns what was tolerated or dropped;
/// a signature that does not match the decoded samples is a loss.
pub fn read_flac(source: &mut Source<'_>, sink: &mut dyn AudioSink) -> Result<Notes, AudioError> {
    let mut notes = Notes::default();
    let mut marker = [0u8; 4];
    let got = source.fill(&mut marker)?;
    if got == 4 && &marker[..3] == b"ID3" {
        // An ID3 tag set before the stream by a tagger that took the
        // file for an MP3: passed over.
        let mut rest = [0u8; 6];
        source.read_exact(&mut rest)?;
        let size = rest[2..]
            .iter()
            .fold(0u64, |size, byte| (size << 7) | u64::from(byte & 0x7F));
        source.skip(size)?;
        notes.warn("an ID3 tag before the FLAC stream is dropped");
        source.read_exact(&mut marker)?;
    }
    if got < 4 || &marker != b"fLaC" {
        return Err(AudioError::malformed("not a FLAC file"));
    }
    let (info, metadata, layout) = read_blocks(source, &mut notes)?;
    let channels = u16::from(info.channels);
    let spec = Spec {
        channels,
        sample_rate: info.sample_rate,
        format: SampleFormat::Int(info.bits),
        layout: layout.unwrap_or(Layout::implied(channels)),
        frames: (info.total_samples > 0).then_some(info.total_samples),
    };
    sink.start(&spec, &metadata)?;
    let mut decoder = Decoder::new(&info);
    let mut window = Window::new();
    let mut samples: Vec<i32> = Vec::new();
    let mut packed: Vec<u8> = Vec::new();
    let mut md5 = Md5::default();
    let packing = Packing {
        bytes: usize::from(info.bits).div_ceil(8),
        endian: Endian::Little,
        offset_binary: false,
        padding: 0,
    };
    let signed = info.md5 != [0u8; 16];
    let mut left = spec.frames;
    let mut frame_index = 0u64;
    loop {
        if left == Some(0) {
            break;
        }
        if window.held().len() < AHEAD {
            window.refill(source, false)?;
        }
        if window.held().is_empty() {
            break;
        }
        samples.clear();
        let frame = loop {
            match decoder.decode(window.held(), &mut samples) {
                Ok(frame) => break frame,
                Err(FrameError::Incomplete) => {
                    let full = window.start == 0 && window.end == window.bytes.len();
                    if window.refill(source, full)? {
                        continue;
                    }
                    // Bytes too few for a header after the last frame are
                    // padding or a tag at the end; a frame cut short is
                    // damage.
                    let held = window.held();
                    let stray = held.len() < MAX_HEADER_BYTES || held[0] != 0xFF;
                    if stray && left.is_none() {
                        notes.warn("stray bytes after the last frame are dropped");
                        return finish(sink, md5, signed, &info, notes);
                    }
                    return Err(AudioError::malformed("the file ends inside a FLAC frame"));
                }
                Err(FrameError::Malformed(message)) => {
                    // What follows the last frame of a stream of unknown
                    // length and is no frame at all (an ID3v1 tag) is not
                    // damage.
                    let no_sync = window.held()[0] != 0xFF;
                    if no_sync && left.is_none() && frame_index > 0 {
                        notes.warn("stray bytes after the last frame are dropped");
                        return finish(sink, md5, signed, &info, notes);
                    }
                    return Err(AudioError::malformed(format!(
                        "{message} (frame {frame_index})"
                    )));
                }
            }
        };
        window.start += frame.bytes;
        frame_index += 1;
        let frames = frame.header.block_size as u64;
        if let Some(left) = &mut left {
            if frames > *left {
                // The last block may be padded past the stream's length.
                samples.truncate(*left as usize * usize::from(channels));
                *left = 0;
            } else {
                *left -= frames;
            }
        }
        if signed {
            packed.clear();
            pcm::pack(&samples, packing, &mut packed);
            md5.update(&packed);
        }
        sink.block(Block::Int(&samples))?;
    }
    if left.is_some_and(|left| left > 0) {
        return Err(AudioError::malformed("the file ends before its audio does"));
    }
    finish(sink, md5, signed, &info, notes)
}

fn finish(
    sink: &mut dyn AudioSink,
    md5: Md5,
    signed: bool,
    info: &StreamInfo,
    mut notes: Notes,
) -> Result<Notes, AudioError> {
    if signed && md5.finish() != info.md5 {
        notes.lose(
            "the decoded audio does not match the FLAC's MD5 signature: the file is damaged or was written wrongly",
        );
    }
    sink.finish()?;
    Ok(notes)
}
