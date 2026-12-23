//! A file of ADTS frames (`.aac`) as packets for the streaming decoder
//! (`audio::decode`): each frame whole, header included, out of a file
//! that is fed as it is asked for. The frames are found as `read_aac`
//! finds them: a first frame is one that another of the same stream
//! follows, and bytes between frames that are no frame are passed over.
//!
//! The file says nothing of its length. A file of a few hundred
//! kilobytes has its frames counted, header by header, so its length is
//! exact; a longer one's is estimated from the frames of three stretches
//! of it (its start, its middle and its end), whose average size the
//! file's size is divided by, and the decoding runs to the last frame.
//! (A frame's header gives its length, but a walk of the headers reads
//! the whole file: the frames lie back to back.) A seek reads
//! the frame headers from the first (a frame's header gives its length
//! and its blocks, of 1024 frames, or 2048 with band replication), so
//! the frame reached is the one asked for to the sample. An ADTS header
//! never says whether the stream is HE-AAC: the first frame is looked
//! at before the stream is described (`Config::settled`).

use std::collections::VecDeque;

use super::config::{AdtsHeader, Config, Program};
use super::decode::FRAME;
use crate::audio::decode::{Bytes, Coding, DecodeError, Described, Packet, PacketDecoder, Packets};
use crate::io::id3;
use crate::io::mp3::bits::{BitReader, BitWriter};

/// The bytes read from the file at a time: several of the largest
/// frames (8191 bytes).
const READ_BYTES: usize = 1 << 16;

/// Whether `head`, a file's first bytes, starts with an ADTS frame that
/// another of the same stream follows (or that runs past what is
/// there).
pub fn sniff(head: &[u8]) -> bool {
    let Some(first) = AdtsHeader::parse(head) else {
        return false;
    };
    match head.get(first.frame_bytes..) {
        Some(rest) if rest.len() >= AdtsHeader::BYTES => {
            AdtsHeader::parse(rest).is_some_and(|next| next.same_stream(&first))
        }
        _ => true,
    }
}

/// The frames of an ADTS file.
pub struct AdtsPackets {
    bytes: Bytes,
    /// A run of the file's bytes, and where it starts.
    held: Vec<u8>,
    held_at: u64,
    /// The first frame's header and offset, once found.
    first: Option<(AdtsHeader, u64)>,
    /// The offset of the frame now next and the decode-line frame it
    /// starts at.
    offset: u64,
    position: u64,
    /// The length of the frame handed out.
    pending: usize,
    /// The offsets and positions of the last frames a seek passed over,
    /// as many as the decoder warms up on.
    recent: VecDeque<(u64, u64)>,
    /// The frames a raw data block decodes to: 2048 with band
    /// replication.
    block_frames: u64,
    /// Bytes between the frames handed out, and whether the file ends
    /// inside a frame.
    passed: u64,
    cut_short: bool,
}

impl AdtsPackets {
    pub fn new(bytes: Bytes) -> AdtsPackets {
        AdtsPackets {
            bytes,
            held: Vec::new(),
            held_at: 0,
            first: None,
            offset: 0,
            position: 0,
            pending: 0,
            recent: VecDeque::new(),
            block_frames: FRAME as u64,
            passed: 0,
            cut_short: false,
        }
    }

    /// The bytes from `at`, at least `count` of them unless the file
    /// ends first. Reads when they are not held; a wait changes nothing.
    fn bytes_at(&mut self, at: u64, count: usize) -> Result<&[u8], DecodeError> {
        let length = self.bytes.length();
        let wanted_end = at.saturating_add(count as u64).min(length);
        let held_end = self.held_at + self.held.len() as u64;
        let covered = at >= self.held_at && wanted_end <= held_end;
        if !covered {
            let size = (length.saturating_sub(at)).min(READ_BYTES.max(count) as u64) as usize;
            let mut fresh = vec![0u8; size];
            let read = self.bytes.read_at(at, &mut fresh)?;
            fresh.truncate(read);
            self.held = fresh;
            self.held_at = at;
        }
        let from = (at - self.held_at) as usize;
        Ok(self.held.get(from..).unwrap_or(&[]))
    }

    /// The frame at or after `at`: its offset and header, the frame held
    /// whole from that offset; `None` when the file has no more.
    fn frame_from(&mut self, mut at: u64) -> Result<Option<(u64, AdtsHeader)>, DecodeError> {
        let first = self.first.map(|(header, _)| header);
        loop {
            let near = self.bytes_at(at, AdtsHeader::BYTES)?;
            if near.len() < AdtsHeader::BYTES {
                return Ok(None);
            }
            let header = AdtsHeader::parse(near)
                .filter(|header| first.is_none_or(|first| first.same_stream(header)));
            let Some(header) = header else {
                // On to the next byte that could start a header.
                let onward = near[1..].iter().position(|byte| *byte == 0xFF);
                at += onward.map_or(near.len(), |position| position + 1) as u64;
                continue;
            };
            let whole = self.bytes_at(at, header.frame_bytes + AdtsHeader::BYTES)?;
            if whole.len() < header.frame_bytes {
                if first.is_some() {
                    // The last frame is cut short: dropped, as
                    // `read_aac` drops it.
                    return Ok(None);
                }
                at += 1;
                continue;
            }
            if first.is_none() {
                let next = whole
                    .get(header.frame_bytes..)
                    .filter(|rest| rest.len() >= AdtsHeader::BYTES);
                let follows = match next {
                    Some(rest) => {
                        AdtsHeader::parse(rest).is_some_and(|next| next.same_stream(&header))
                    }
                    None => true,
                };
                if !follows {
                    at += 1;
                    continue;
                }
            }
            return Ok(Some((at, header)));
        }
    }
}

/// The AudioSpecificConfig of a stream whose ADTS headers state no
/// channel configuration: the program configuration that starts
/// `payload`, the first frame's, written into the setup (where a
/// configuration of 0 is followed by one), as the conversion reads it.
fn program_setup(header: &AdtsHeader, payload: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let mut reader = BitReader::new(payload);
    if reader.read(3) != PROGRAM_ELEMENT {
        return Err(DecodeError::unsupported(
            "aac",
            "the AAC stream does not say how its channels are arranged",
        ));
    }
    let program = Program::read(&mut reader, 0);
    if reader.position() > payload.len() * 8 {
        return Err(DecodeError::damaged(
            "the AAC stream's program configuration is cut short",
        ));
    }
    let lfe = u32::try_from(program.lfe.len()).unwrap_or(u32::MAX);
    let counts = [program.front.len(), program.side.len(), program.back.len()];
    if counts.iter().any(|count| *count > 15) || lfe > 3 {
        return Err(DecodeError::damaged(
            "the AAC stream's program configuration lists more elements than it can",
        ));
    }
    let mut writer = BitWriter::new();
    // Object type, sampling frequency index, channel configuration 0,
    // then the GASpecificConfig: 1024-sample frames, no core coder, no
    // extension, and the program configuration.
    let object_type = u32::from(header.profile) + 1;
    let frequency_index = (header.frequency_index & 0x0F) as u32;
    writer.write(object_type, 5);
    writer.write(frequency_index, 4);
    writer.write(0, 4);
    writer.write(0, 3);
    // The element's tag, its object type and frequency index.
    writer.write(0, 4);
    writer.write(u32::from(header.profile & 0x03), 2);
    writer.write(frequency_index, 4);
    for count in counts {
        writer.write(count as u32, 4);
    }
    writer.write(lfe, 2);
    // No associated data or coupling elements, no mixdowns.
    writer.write(0, 3);
    writer.write(0, 4);
    writer.write(0, 3);
    for list in [&program.front, &program.side, &program.back] {
        for listed in list {
            writer.write(u32::from(listed.pair), 1);
            writer.write(u32::from(listed.tag & 0x0F), 4);
        }
    }
    for tag in &program.lfe {
        writer.write(u32::from(tag & 0x0F), 4);
    }
    // Aligned to a byte of the setup, and no comment.
    let past = writer.position() % 8;
    if past != 0 {
        writer.write(0, 8 - past as u32);
    }
    writer.write(0, 8);
    Ok(writer.finish())
}

/// The identifier of a program configuration element.
const PROGRAM_ELEMENT: u32 = 5;

impl AdtsPackets {
    /// The frames an ADTS frame decodes to.
    fn frames_of(&self, header: &AdtsHeader) -> u64 {
        header.blocks as u64 * self.block_frames
    }

    /// The stream's length in frames from its first frame (at `offset`,
    /// `first`): counted, and so exact (the count beside it), when the
    /// file is short enough that its stretches would be most of it;
    /// otherwise the bytes after `offset` over the average size of the
    /// frames of its start, its middle and its end.
    fn length(
        &mut self,
        offset: u64,
        first: &AdtsHeader,
    ) -> Result<(f64, Option<u64>), DecodeError> {
        let length = self.bytes.length();
        let span = length.saturating_sub(offset);
        let stretch = READ_BYTES as u64;
        if span <= STRETCHES * stretch {
            let mut counted = 0u64;
            let mut at = offset;
            while let Some((found, header)) = self.frame_from(at)? {
                counted += self.frames_of(&header);
                at = found + header.frame_bytes as u64;
            }
            return Ok((counted as f64, Some(counted)));
        }
        let middle = offset + span / 2 - stretch / 2;
        let end = length - stretch;
        let mut bytes = 0u64;
        let mut counted = 0u64;
        for start in [offset, middle, end] {
            let (stretch_bytes, stretch_frames) = self.stretch(start)?;
            bytes += stretch_bytes;
            counted += stretch_frames;
        }
        if bytes == 0 || counted == 0 {
            // No run of frames anywhere but the first: its size is all
            // there is to go by.
            let frames = span as f64 / first.frame_bytes.max(1) as f64;
            return Ok((frames * self.frames_of(first) as f64, None));
        }
        Ok((span as f64 * counted as f64 / bytes as f64, None))
    }

    /// The bytes and the decoded frames of the run of whole frames in
    /// the stretch of the file from `start`: from the first place a
    /// header of the stream is followed by another, to the last frame
    /// the stretch holds whole.
    fn stretch(&mut self, start: u64) -> Result<(u64, u64), DecodeError> {
        let Some((first, _)) = self.first else {
            return Ok((0, 0));
        };
        let block_frames = self.block_frames;
        let near = self.bytes_at(start, READ_BYTES)?;
        let header_at = |at: usize| {
            near.get(at..)
                .and_then(AdtsHeader::parse)
                .filter(|header| header.same_stream(&first))
        };
        let mut at = 0;
        let found = loop {
            if at + AdtsHeader::BYTES > near.len() {
                break None;
            }
            if near[at] == 0xFF
                && let Some(header) = header_at(at)
                && header_at(at + header.frame_bytes).is_some()
            {
                break Some(at);
            }
            at += 1;
        };
        let Some(begin) = found else {
            return Ok((0, 0));
        };
        let mut at = begin;
        let mut frames = 0u64;
        while let Some(header) = header_at(at) {
            if at + header.frame_bytes > near.len() {
                break;
            }
            frames += header.blocks as u64 * block_frames;
            at += header.frame_bytes;
        }
        Ok(((at - begin) as u64, frames))
    }
}

/// How many stretches of `READ_BYTES` a file's length is estimated
/// from: one at its start, one in its middle and one at its end. A file
/// no longer than they are has its frames counted instead.
const STRETCHES: u64 = 3;

impl Packets for AdtsPackets {
    fn open(&mut self) -> Result<Described, DecodeError> {
        let (header, offset) = match self.first {
            Some(first) => first,
            None => {
                let head = self.bytes_at(0, 10)?;
                let start = id3::tag_length(head).unwrap_or(0) as u64;
                let Some((offset, header)) = self.frame_from(start)? else {
                    return Err(DecodeError::NotAudio(
                        "the file holds no AAC audio".to_string(),
                    ));
                };
                self.first = Some((header, offset));
                self.offset = offset;
                self.passed = offset - start;
                (header, offset)
            }
        };
        // The first frame: a program configuration where the headers
        // state no numbered arrangement, and whether the stream has band
        // replication and parametric stereo.
        let frame = self.bytes_at(offset, header.frame_bytes)?;
        let end = header.frame_bytes.min(frame.len());
        let payload = frame.get(header.payload_start()..end).unwrap_or(&[]);
        let setup = if header.channel_config == 0 {
            // No numbered arrangement: the first frame starts with a
            // program configuration, which the setup carries instead.
            program_setup(&header, payload)?
        } else {
            Config::from_adts(&header).to_vec()
        };
        let as_decode_error = |error| match error {
            crate::audio::AudioError::Unsupported(message) => {
                DecodeError::unsupported("aac", message)
            }
            other => DecodeError::from(other),
        };
        Config::parse(&setup).map_err(as_decode_error)?;
        // The setup is restated to say what the first frame showed.
        let private = Config::settled(&setup, payload);
        let config = Config::parse(&private).map_err(as_decode_error)?;
        self.block_frames = config.frames_per_block() as u64;
        let channels = if config.parametric() {
            2
        } else {
            config.channels()? as u16
        };
        let output_rate = config.output_rate();
        let rate = f64::from(output_rate.max(1));
        let (frames, exact) = self.length(offset, &header)?;
        Ok(Described {
            container: "aac",
            coding: Coding::Aac { adts: true },
            private,
            sample_rate: output_rate,
            channels,
            bits: None,
            lead: 0,
            frames: exact,
            duration: Some(frames / rate),
            estimated: exact.is_none(),
            start_us: Some(0),
        })
    }

    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        let Some((_, start)) = self.first else {
            return Ok(0);
        };
        if self.position > frame {
            self.offset = start;
            self.position = 0;
            self.recent.clear();
        }
        // The frames passed over, the last few kept for the warm-up. A
        // wait below is taken again from where the walk was.
        let warmup = decoder.warmup() as usize;
        while let Some((at, header)) = self.frame_from(self.offset)? {
            let length = self.frames_of(&header);
            if self.position + length > frame {
                break;
            }
            self.recent.push_back((self.offset, self.position));
            if self.recent.len() > warmup {
                self.recent.pop_front();
            }
            self.offset = at + header.frame_bytes as u64;
            self.position += length;
            self.bytes.progress();
        }
        if let Some((offset, position)) = self.recent.front() {
            self.offset = *offset;
            self.position = *position;
        }
        self.recent.clear();
        Ok(self.position)
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        let from = self.offset;
        let Some((at, header)) = self.frame_from(from)? else {
            let first = self.first.map(|(header, _)| header);
            let rest = self.bytes_at(from, AdtsHeader::BYTES)?;
            let begun = AdtsHeader::parse(rest)
                .is_some_and(|header| first.is_none_or(|first| first.same_stream(&header)));
            if begun {
                self.cut_short = true;
            } else {
                self.passed += self.bytes.length().saturating_sub(from);
            }
            self.offset = self.bytes.length();
            return Ok(None);
        };
        self.passed += at - from;
        self.offset = at;
        self.pending = header.frame_bytes;
        let bytes = self.bytes_at(at, header.frame_bytes)?;
        Ok(Some(Packet {
            data: &bytes[..header.frame_bytes.min(bytes.len())],
            open: false,
            trim_end: 0,
            restart: None,
            trim_start: 0,
        }))
    }

    fn passed(&self) -> (u64, bool) {
        (self.passed, self.cut_short)
    }

    fn advance(&mut self, _taken: usize) -> Result<(), DecodeError> {
        self.offset += self.pending as u64;
        self.pending = 0;
        Ok(())
    }
}
