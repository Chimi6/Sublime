//! A FLAC file as packets, for moving its frames into and out of a
//! container (Ogg FLAC, Matroska) without decoding them. A frame does
//! not state its length, so the reader finds where each ends: at the
//! next frame header that parses and is preceded by the checksum of
//! everything since the last one.

use std::io::{self, Write};

use super::crc::crc16_update;
use super::header::{FrameError, MAX_HEADER_BYTES, parse_header};
use super::meta::{self, StreamInfo};
use crate::audio::Source;
use crate::media::stream::buffer::Buffered;
use crate::media::stream::{
    Audio, Codec, Header, Kind, MediaError, MediaSink, Notes, Packet, Steps, Track, cannot_hold,
};

/// The most bytes one frame may take: the largest block (65,535
/// samples) of eight channels at 32 bits, stored verbatim, is 2 MiB.
const MAX_FRAME_BYTES: usize = 16 << 20;

/// Reads a FLAC file from `source` into `sink`, a frame a packet.
pub fn read_flac_packets(
    source: &mut Source<'_>,
    sink: &mut dyn MediaSink,
) -> Result<Notes, MediaError> {
    let mut reader = FlacPacketReader::new(source);
    crate::media::stream::run(&mut reader, sink)
}

/// Where a `FlacPacketReader` is in its file.
enum Stage<'s, 'a> {
    /// Before the marker and the metadata blocks.
    Head(&'s mut Source<'a>),
    /// Among the frames.
    Frames(Buffered<'s, 'a>),
    /// Past the last frame it will hand out.
    Over,
}

/// A FLAC file being read as packets: its description on the first
/// step, then a frame a step.
pub struct FlacPacketReader<'s, 'a> {
    stage: Stage<'s, 'a>,
    notes: Notes,
    /// The bytes from the start of the frame being measured.
    window: Vec<u8>,
    /// How far the window has been searched, and the checksum of the
    /// window up to two bytes before that.
    searched: usize,
    summed: usize,
    crc: u16,
    position: i64,
    ended: bool,
}

impl<'s, 'a> FlacPacketReader<'s, 'a> {
    pub fn new(source: &'s mut Source<'a>) -> FlacPacketReader<'s, 'a> {
        FlacPacketReader {
            stage: Stage::Head(source),
            notes: Notes::default(),
            window: Vec::new(),
            searched: 0,
            summed: 0,
            crc: 0,
            position: 0,
            ended: false,
        }
    }

    /// Reads the marker and the metadata blocks and starts the sink.
    fn head(
        &mut self,
        source: &'s mut Source<'a>,
        sink: &mut dyn MediaSink,
    ) -> Result<(), MediaError> {
        let mut marker = [0u8; 4];
        let got = source.fill(&mut marker)?;
        if got == 4 && &marker[..3] == b"ID3" {
            let mut rest = [0u8; 6];
            source.read_exact(&mut rest)?;
            let size = rest[2..]
                .iter()
                .fold(0u64, |size, byte| (size << 7) | u64::from(byte & 0x7F));
            source.skip(size)?;
            self.notes
                .warn("an ID3 tag before the FLAC stream is dropped");
            source.read_exact(&mut marker)?;
        }
        if got < 4 || &marker != b"fLaC" {
            return Err(MediaError::malformed("not a FLAC file"));
        }
        let (info, metadata, _) = meta::read_blocks(source, &mut self.notes)?;
        if info.sample_rate == 0 {
            return Err(MediaError::malformed(
                "the FLAC states a sample rate of zero",
            ));
        }
        let mut track = Track::new(1, Kind::Audio, Codec::Flac, info.sample_rate);
        track.audio = Some(Audio {
            sample_rate: f64::from(info.sample_rate),
            channels: u16::from(info.channels),
            bit_depth: u16::from(info.bits),
        });
        track.private = crate::io::ogg::flac_private(&info.to_bytes());
        let duration = (info.total_samples > 0).then(|| {
            (u128::from(info.total_samples) * 1_000_000_000 / u128::from(info.sample_rate)) as u64
        });
        let header = Header {
            tracks: vec![track],
            metadata,
            duration,
            ..Header::default()
        };
        sink.start(&header)?;
        self.stage = Stage::Frames(Buffered::new(source));
        Ok(())
    }

    /// Finds the frame at the window's start and hands it to the sink;
    /// `false` when it was the last.
    fn frame(
        &mut self,
        input: &mut Buffered<'s, 'a>,
        sink: &mut dyn MediaSink,
    ) -> Result<bool, MediaError> {
        // Find the end of the frame at the window's start.
        let mut frame_end = None;
        loop {
            // A header needs its bytes ahead of where it is looked for.
            while !self.ended && self.window.len() < self.searched + MAX_HEADER_BYTES + 2 {
                let more = input.peek(1 << 16)?;
                if more.is_empty() {
                    self.ended = true;
                    break;
                }
                let count = more.len();
                self.window.extend_from_slice(more);
                input.consume(count);
            }
            if self.window.len() > MAX_FRAME_BYTES {
                return Err(MediaError::malformed(
                    "a FLAC frame does not end: the stream is damaged",
                ));
            }
            // A frame is at least its header and its checksum.
            self.searched = self.searched.max(7);
            let limit = if self.ended {
                self.window.len()
            } else {
                self.window.len().saturating_sub(MAX_HEADER_BYTES)
            };
            let mut found = None;
            // The frame after this one continues its numbering: with
            // the checksum, that leaves no room for audio that happens
            // to look like a header.
            let Ok(current) = parse_header(&self.window) else {
                break;
            };
            let next_number = if current.variable {
                current.number + current.block_size as u64
            } else {
                current.number + 1
            };
            let window = &self.window;
            while self.searched < limit {
                let searched = self.searched;
                let candidate = window[searched] == 0xFF
                    && window
                        .get(searched + 1)
                        .is_some_and(|next| next & 0xFE == 0xF8);
                let follows = candidate
                    && parse_header(&window[searched..])
                        .is_ok_and(|next| next.number == next_number);
                if follows {
                    self.crc = crc16_update(self.crc, &window[self.summed..searched - 2]);
                    self.summed = searched - 2;
                    let stored = u16::from_be_bytes([window[searched - 2], window[searched - 1]]);
                    if stored == self.crc {
                        found = Some(searched);
                        break;
                    }
                }
                self.searched += 1;
            }
            if found.is_some() {
                frame_end = found;
                break;
            }
            if self.ended {
                break;
            }
        }
        let end = frame_end.unwrap_or(self.window.len());
        if end == 0 {
            return Ok(false);
        }
        let frame = &self.window[..end];
        match parse_header(frame) {
            Ok(frame_header) => {
                if frame_end.is_none() {
                    // The last frame: its checksum is the file's last
                    // two bytes, unless a tag follows the audio.
                    let body_end = end.saturating_sub(2).max(self.summed);
                    let sum = crc16_update(self.crc, &frame[self.summed..body_end]);
                    let stored = frame.get(body_end..end);
                    if stored != Some(&sum.to_be_bytes()[..]) {
                        self.notes.warn(
                            "the FLAC's last frame is damaged or followed by other data: it is dropped",
                        );
                        return Ok(false);
                    }
                }
                let samples = frame_header.block_size as u64;
                sink.packet(&Packet {
                    track: 0,
                    pts: self.position,
                    dts: None,
                    duration: Some(samples),
                    keyframe: true,
                    discard_end: 0,
                    data: frame,
                    origin: None,
                })?;
                self.position += samples as i64;
            }
            Err(FrameError::Incomplete) => return Ok(false),
            Err(FrameError::Malformed(_)) => {
                if self.position == 0 {
                    return Err(MediaError::malformed(
                        "the FLAC's audio does not start with a frame",
                    ));
                }
                self.notes
                    .warn("the FLAC's audio is damaged: what follows the damage is dropped");
                return Ok(false);
            }
        }
        if frame_end.is_none() {
            return Ok(false);
        }
        self.window.drain(..end);
        self.searched = 0;
        self.summed = 0;
        self.crc = 0;
        Ok(true)
    }
}

impl Steps for FlacPacketReader<'_, '_> {
    /// The description first, then a frame.
    fn step(&mut self, sink: &mut dyn MediaSink) -> Result<bool, MediaError> {
        match std::mem::replace(&mut self.stage, Stage::Over) {
            Stage::Head(source) => {
                self.head(source, sink)?;
                Ok(true)
            }
            Stage::Frames(mut input) => {
                let more = self.frame(&mut input, sink)?;
                if more {
                    self.stage = Stage::Frames(input);
                }
                Ok(more)
            }
            Stage::Over => Ok(false),
        }
    }

    fn end(&mut self, sink: &mut dyn MediaSink) -> Result<(), MediaError> {
        if let Stage::Head(source) = std::mem::replace(&mut self.stage, Stage::Over) {
            self.head(source, sink)?;
        }
        self.stage = Stage::Over;
        sink.finish()?;
        Ok(())
    }

    fn take_notes(&mut self) -> Notes {
        std::mem::take(&mut self.notes)
    }
}

/// A `MediaSink` writing one FLAC track as a FLAC file.
pub struct FlacStreamWriter<'a> {
    output: Box<dyn Write + 'a>,
    info: StreamInfo,
    /// Where the stream description's body is in the output.
    info_at: u64,
    samples: u64,
    notes: Notes,
}

impl<'a> FlacStreamWriter<'a> {
    pub fn new(output: &'a mut dyn Write) -> FlacStreamWriter<'a> {
        FlacStreamWriter::owning(Box::new(output))
    }

    /// A writer that keeps its output: one fed a step at a time
    /// (`media::stream::slices`).
    pub fn owning(output: Box<dyn Write + 'a>) -> FlacStreamWriter<'a> {
        FlacStreamWriter {
            output,
            info: StreamInfo::default(),
            info_at: 8,
            samples: 0,
            notes: Notes::default(),
        }
    }

    /// The stream description to write over the one the file started
    /// with, when the frames written are not the stream it described
    /// (a cut): the new length, and no signature.
    pub fn amendment(&self) -> Option<(u64, Vec<u8>)> {
        if self.samples == self.info.total_samples {
            return None;
        }
        let mut info = self.info;
        info.total_samples = self.samples;
        info.md5 = [0; 16];
        Some((self.info_at, info.to_bytes().to_vec()))
    }
}

/// Whether a FLAC file holds `track`.
pub fn holds(track: &Track) -> bool {
    track.kind == Kind::Audio && track.codec == Codec::Flac
}

impl MediaSink for FlacStreamWriter<'_> {
    fn start(&mut self, header: &Header) -> io::Result<()> {
        let [track] = header.tracks.as_slice() else {
            return Err(cannot_hold("a FLAC file holds one stream"));
        };
        let info_bytes = track
            .private
            .strip_prefix(b"fLaC")
            .and_then(|blocks| blocks.get(4..4 + StreamInfo::BYTES))
            .filter(|_| holds(track));
        let Some(info_bytes) = info_bytes else {
            return Err(cannot_hold(format!(
                "{}: a FLAC file holds FLAC, with its stream description",
                track.describe()
            )));
        };
        self.info = StreamInfo::parse(info_bytes)
            .map_err(|_| cannot_hold("the FLAC stream's description is damaged"))?;
        if !header.chapters.is_empty() || !header.attachments.is_empty() {
            self.notes
                .lose("chapters and attachments are dropped: a FLAC file does not hold them");
        }
        let mut tags = header.metadata.clone();
        tags.tags.extend(track.tags.iter().cloned());
        let mut blocks = vec![(
            meta::BLOCK_VORBIS_COMMENT,
            meta::write_comments(&tags, crate::audio::Layout::UNSPECIFIED, 0),
        )];
        for picture in &header.metadata.pictures {
            let body = meta::write_picture(picture);
            if body.len() > meta::MAX_BLOCK_BYTES {
                self.notes
                    .lose("a picture too large for a FLAC metadata block is dropped");
                continue;
            }
            blocks.push((meta::BLOCK_PICTURE, body));
        }
        let mut head = Vec::new();
        head.extend_from_slice(b"fLaC");
        head.extend_from_slice(&[meta::BLOCK_STREAMINFO, 0, 0, StreamInfo::BYTES as u8]);
        head.extend_from_slice(info_bytes);
        let count = blocks.len();
        for (number, (kind, body)) in blocks.into_iter().enumerate() {
            let last = if number + 1 == count { 0x80 } else { 0 };
            head.push(last | kind);
            head.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
            head.extend_from_slice(&body);
        }
        self.output.write_all(&head)
    }

    fn packet(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        if let Ok(frame) = parse_header(packet.data) {
            self.samples += frame.block_size as u64;
        }
        self.output.write_all(packet.data)
    }

    fn finish(&mut self) -> io::Result<()> {
        self.output.flush()
    }

    fn notes(&mut self, notes: &mut Notes) {
        notes.append(std::mem::take(&mut self.notes));
    }
}
