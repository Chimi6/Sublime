//! An MP3 file as packets for the streaming decoder (`audio::decode`):
//! the frames `reader` finds, one at a time, out of a file that is fed
//! as it is asked for. The description frame (`Xing`, `Info`, `VBRI`)
//! is read and passed over, and what it says of the encoder's delay and
//! padding becomes the stream's lead and length, as `read_mp3` cuts
//! them.
//!
//! A seek goes straight to its frame in a constant-rate stream: frame
//! `k` of one lies `k` frames' bytes after the first, plus the padding
//! bytes the standard's rule (a byte whenever the fractions of a byte
//! the rate leaves add up to one) has put before it (`Constant`). That
//! is believed only when the file bears it out: the audio's bytes come
//! to what a whole number of frames take (as many as the description
//! frame states, when it does), a header of the stream's rate lies
//! where frame `k` starts, and the frames after it follow where the
//! rule puts them. Otherwise, and in a variable-rate stream, a seek
//! counts frames from the first: a frame's header gives its length, so
//! the file is read through without decoding, and the frame reached is
//! the one asked for to the sample.
//!
//! The table of contents a `Xing` or `VBRI` frame may hold is not used.
//! It says where a point of the stream lies to a 256th of the file
//! (Xing) or in steps of the frames its writer chose (VBRI, its sizes
//! scaled), but never which frame starts where a jump lands, and
//! nothing in a frame says its number: a span read from there would be
//! near the frames asked for, not those frames. Exactness wins, so a
//! variable-rate file is still counted through.

use std::cell::RefCell;
use std::rc::Rc;

use super::header::{Header, Info, read_info};
use super::reader::{DECODER_DELAY, Feed, Framer, header_at};
use super::tags::{APE_FOOTER_BYTES, ID3V1_BYTES, ape_size};
use crate::audio::Source;
use crate::audio::decode::{Bytes, Coding, DecodeError, Described, Packet, PacketDecoder, Packets};
use crate::audio::window::{Front, Window};

/// The frames a seek passes over before a jump is worth the reads that
/// check it.
const JUMP_FRAMES: u64 = 64;

/// The frames after the one a jump lands on whose places are checked.
const CHECKED_FRAMES: u64 = 16;

/// The bytes of a file's end read for the tags after its audio.
const TAIL_BYTES: u64 = 1 << 12;

/// Where the frames of a constant-rate stream lie: frame `k` starts
/// `k * base + (k * remainder) / rate` bytes after the first, or a
/// byte later (where the padding starts its round is the encoder's).
#[derive(Debug, Clone, Copy)]
struct Constant {
    /// The first audio frame's offset.
    start: u64,
    /// A frame's bytes without padding.
    base: u64,
    /// What a frame leaves over of a byte, in 1/`rate` bytes.
    remainder: u64,
    rate: u64,
    /// The first audio frame's header: every frame's rate and kind.
    header: Header,
}

impl Constant {
    /// Bytes from the first audio frame to frame `index`, or a byte
    /// short of it.
    fn offset(&self, index: u64) -> u64 {
        let padded = u128::from(index) * u128::from(self.remainder) / u128::from(self.rate.max(1));
        let whole = u128::from(index) * u128::from(self.base) + padded;
        u64::try_from(whole).unwrap_or(u64::MAX)
    }

    /// Whether `bytes` from the first frame on are `frames` frames.
    fn holds(&self, frames: u64, bytes: u64) -> bool {
        let least = self.offset(frames);
        bytes == least || bytes == least.saturating_add(1)
    }

    /// The frames `bytes` from the first frame on come to, rounded.
    fn frames_in(&self, bytes: u64) -> u64 {
        let per_frame = self.base as f64 + self.remainder as f64 / self.rate.max(1) as f64;
        (bytes as f64 / per_frame.max(1.0)).round() as u64
    }
}

/// The frames of an MP3 file.
pub struct Mp3Packets {
    window: Rc<RefCell<Window>>,
    source: Source<'static>,
    feed: Feed,
    framer: Framer,
    /// The framer as it was at the first audio frame, and that frame's
    /// offset: where a seek starts counting.
    start: Option<(Framer, u64)>,
    header: Option<Header>,
    info: Option<Info>,
    /// Whether the first frame has been looked at for a description.
    looked: bool,
    /// The index of the frame now next.
    index: u64,
    /// The length of the frame handed out.
    pending: usize,
    /// Where each frame of a constant-rate stream lies, once looked
    /// for: `None` inside when the file does not bear the rule out.
    constant: Option<Option<Constant>>,
}

/// Whether `head`, a file's first bytes, holds two Layer III frames of
/// one stream end to end: what tells an MP3 with nothing before its
/// audio (or a little that is not a tag) from a file that is none.
pub fn sniff(head: &[u8]) -> bool {
    let mut at = 0;
    while at + 4 <= head.len() {
        let Some(step) = head[at..].iter().position(|byte| *byte == 0xFF) else {
            return false;
        };
        at += step;
        let first = header_at(head, at).filter(|header| header.layer == 3);
        if let Some(first) = first {
            // A free-format frame's length is not in its header: the
            // reader finds it, and the file is taken for an MP3.
            let Some(length) = first.frame_bytes() else {
                return true;
            };
            let next = header_at(head, at + length);
            let follows = next.is_some_and(|next| next.layer == 3 && first.same_stream(&next));
            if follows || at + length + 4 > head.len() {
                return true;
            }
        }
        at += 1;
    }
    false
}

impl Mp3Packets {
    pub fn new(window: Rc<RefCell<Window>>) -> Mp3Packets {
        Mp3Packets {
            source: Source::owned(Box::new(Front::new(window.clone()))),
            window,
            feed: Feed::new(),
            framer: Framer::default(),
            start: None,
            header: None,
            info: None,
            looked: false,
            index: 0,
            pending: 0,
            constant: None,
        }
    }

    /// The file read at offsets, asking for what the reading asks for
    /// once a jump is done.
    fn bytes(&self) -> Bytes {
        let chunk = self.window.borrow().chunk();
        Bytes::new(self.window.clone(), chunk)
    }

    /// Where the frames lie, when the stream is of a constant rate and
    /// the file bears that out: its audio, from the first frame to the
    /// tags at its end, is the bytes a whole number of frames take (as
    /// many as the description frame states, when it states them).
    fn constant(&mut self) -> Result<Option<Constant>, DecodeError> {
        if let Some(constant) = self.constant {
            return Ok(constant);
        }
        let (Some(header), Some((_, start))) = (self.header, self.start.as_ref()) else {
            return Ok(None);
        };
        let start = *start;
        // A free-format stream's frame length is found, not stated.
        if header.frame_bytes().is_none() {
            self.constant = Some(None);
            return Ok(None);
        }
        let slot: u64 = if header.is_mpeg1() { 144 } else { 72 };
        let rate = u64::from(header.sample_rate().max(1));
        let product = slot * u64::from(header.bitrate());
        let constant = Constant {
            start,
            base: product / rate,
            remainder: product % rate,
            rate,
            header,
        };
        let end = self.audio_end()?;
        let bytes = end.saturating_sub(start);
        let frames = self
            .info
            .and_then(|info| info.frames)
            .map_or_else(|| constant.frames_in(bytes), u64::from);
        let found = (constant.base > 0 && constant.holds(frames, bytes)).then_some(constant);
        self.constant = Some(found);
        Ok(found)
    }

    /// Where the audio ends: before an ID3v1 tag and an APE tag at the
    /// file's end.
    fn audio_end(&mut self) -> Result<u64, DecodeError> {
        let mut bytes = self.bytes();
        let length = bytes.length();
        let from = length.saturating_sub(TAIL_BYTES);
        let mut tail = vec![0u8; (length - from) as usize];
        bytes.sparing(Some(TAIL_BYTES));
        let read = bytes.read_at(from, &mut tail);
        bytes.sparing(None);
        read?;
        let mut end = tail.len();
        if end >= ID3V1_BYTES && tail[end - ID3V1_BYTES..].starts_with(b"TAG") {
            end -= ID3V1_BYTES;
        }
        if end >= APE_FOOTER_BYTES
            && let Some(size) = ape_size(&tail[end - APE_FOOTER_BYTES..end])
        {
            // The size counts the items and the footer; a header before
            // them is as long as the footer.
            let items = end.saturating_sub(size);
            let headed = items >= APE_FOOTER_BYTES
                && tail[items - APE_FOOTER_BYTES..].starts_with(b"APETAGEX");
            end = if headed {
                items - APE_FOOTER_BYTES
            } else {
                items
            };
        }
        Ok(from + end as u64)
    }

    /// Where frame `index` of a constant-rate stream starts, when a
    /// header of the stream's rate lies there and the frames after it
    /// follow where the rule puts them.
    fn landing(&mut self, constant: &Constant, index: u64) -> Result<Option<u64>, DecodeError> {
        let least = constant.start.saturating_add(constant.offset(index));
        let reach = constant.offset(index + CHECKED_FRAMES + 1) - constant.offset(index) + 8;
        let mut bytes = self.bytes();
        let mut held = vec![0u8; reach as usize];
        bytes.sparing(Some(reach));
        let read = bytes.read_at(least, &mut held);
        bytes.sparing(None);
        held.truncate(read?);
        // Frame `index + frame` starts here, or a byte later.
        let places = |frame: u64| {
            let at = constant.offset(index + frame) - constant.offset(index);
            [at as usize, at as usize + 1]
        };
        let fits = |at: usize| {
            header_at(&held, at).filter(|found| {
                found.layer == 3
                    && found.same_stream(&constant.header)
                    && found.bitrate_index == constant.header.bitrate_index
            })
        };
        let Some(first) = places(0).into_iter().find(|at| fits(*at).is_some()) else {
            return Ok(None);
        };
        let mut at = first;
        for frame in 1..=CHECKED_FRAMES {
            let Some(length) = fits(at).and_then(|header| header.frame_bytes()) else {
                return Ok(None);
            };
            at += length;
            if at + 4 > held.len() {
                // The file ends: the frames checked are all it has.
                break;
            }
            if !places(frame).contains(&at) || fits(at).is_none() {
                return Ok(None);
            }
        }
        Ok(Some(least + first as u64))
    }

    /// Where the bytes the feed holds start in the file.
    fn held_at(&self) -> u64 {
        self.source.position() - self.feed.held().len() as u64
    }

    /// The frames to drop at the start and at the end: the encoder's
    /// delay and padding when the file states them, with the decoder's
    /// own delay moved from the one to the other.
    fn trim(&self) -> (u64, u64) {
        let stated = self
            .info
            .and_then(|info| info.delay)
            .filter(|delay| *delay != (0, 0));
        match stated {
            Some((delay, padding)) => (
                u64::from(delay) + DECODER_DELAY,
                u64::from(padding).saturating_sub(DECODER_DELAY),
            ),
            None => (0, 0),
        }
    }
}

impl Packets for Mp3Packets {
    fn open(&mut self) -> Result<Described, DecodeError> {
        let header = loop {
            if let Some(header) = self.header {
                break header;
            }
            let found = self.framer.next(&mut self.feed, &mut self.source)?;
            let Some((header, length)) = found else {
                return Err(DecodeError::NotAudio(
                    "the file holds no MP3 audio".to_string(),
                ));
            };
            if !self.looked {
                self.looked = true;
                self.info = read_info(&header, &self.feed.held()[..length]);
                if self.info.is_some() {
                    self.feed.skip(&mut self.source, length as u64)?;
                    self.window.borrow_mut().progress();
                    continue;
                }
            }
            self.start = Some((self.framer.clone(), self.held_at()));
            self.header = Some(header);
        };
        let (lead, tail) = self.trim();
        let per_frame = header.samples() as u64;
        let stated = self.info.and_then(|info| info.frames).map(u64::from);
        let frames = stated.map(|frames| {
            (frames * per_frame)
                .saturating_sub(lead)
                .saturating_sub(tail)
        });
        // Without a count, the length is what the file's size comes to
        // at the first frame's rate.
        let estimate = || {
            let start = self.start.as_ref().map_or(0, |(_, offset)| *offset);
            let bytes = self.source.length().unwrap_or(0).saturating_sub(start);
            let bits = bytes as f64 * 8.0;
            let rate = f64::from(header.bitrate().max(1));
            bits / rate
        };
        Ok(Described {
            container: "mp3",
            coding: Coding::Mp3,
            private: Vec::new(),
            sample_rate: header.sample_rate(),
            channels: header.channels() as u16,
            bits: None,
            lead,
            frames,
            duration: frames.is_none().then(estimate),
            estimated: frames.is_none(),
            start_us: Some(0),
        })
    }

    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        let Some(header) = self.header else {
            return Ok(0);
        };
        let per_frame = header.samples() as u64;
        let wanted = (frame / per_frame).saturating_sub(u64::from(decoder.warmup()));
        // A constant-rate stream: straight to the frame. Every read
        // comes before anything is changed, so a wait loses nothing.
        if wanted >= self.index.saturating_add(JUMP_FRAMES)
            && let Some(constant) = self.constant()?
            && let Some(offset) = self.landing(&constant, wanted)?
            && let Some((framer, _)) = self.start.as_ref()
        {
            self.framer = framer.clone();
            self.source.seek_to(offset)?;
            self.feed.restart();
            self.index = wanted;
            return Ok(self.index * per_frame);
        }
        let Some((framer, offset)) = self.start.as_ref() else {
            return Ok(0);
        };
        if wanted < self.index {
            self.framer = framer.clone();
            self.source.seek_to(*offset)?;
            self.feed.restart();
            self.index = 0;
        }
        while self.index < wanted {
            let found = self.framer.next(&mut self.feed, &mut self.source)?;
            let Some((_, length)) = found else {
                break;
            };
            self.feed.skip(&mut self.source, length as u64)?;
            self.index += 1;
            self.window.borrow_mut().progress();
        }
        Ok(self.index * per_frame)
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        let found = self.framer.next(&mut self.feed, &mut self.source)?;
        let Some((_, length)) = found else {
            return Ok(None);
        };
        self.pending = length;
        Ok(Some(Packet {
            data: &self.feed.held()[..length],
            open: false,
            trim_end: 0,
            restart: None,
            trim_start: 0,
        }))
    }

    fn passed(&self) -> (u64, bool) {
        self.framer.passed()
    }

    fn advance(&mut self, _taken: usize) -> Result<(), DecodeError> {
        self.feed.skip(&mut self.source, self.pending as u64)?;
        self.pending = 0;
        self.index += 1;
        Ok(())
    }
}
