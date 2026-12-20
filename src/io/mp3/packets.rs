//! An MP3 file as packets for the streaming decoder (`audio::decode`):
//! the frames `reader` finds, one at a time, out of a file that is fed
//! as it is asked for. The description frame (`Xing`, `Info`, `VBRI`)
//! is read and passed over, and what it says of the encoder's delay and
//! padding becomes the stream's lead and length, as `read_mp3` cuts
//! them.
//!
//! A seek counts frames from the first: a frame's header gives its
//! length, so the file is read through without decoding, and the frame
//! reached is the one asked for to the sample. (The table of contents a
//! description frame may hold is a hundred points of a variable-rate
//! file: near, and not exact.)

use std::cell::RefCell;
use std::rc::Rc;

use super::header::{Header, Info, read_info};
use super::reader::{DECODER_DELAY, Feed, Framer, header_at};
use crate::audio::Source;
use crate::audio::decode::{Coding, DecodeError, Described, Packet, PacketDecoder, Packets};
use crate::audio::window::{Front, Window};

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
        }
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
        })
    }

    fn seek(&mut self, frame: u64, decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        let (Some(header), Some((framer, offset))) = (self.header, self.start.as_ref()) else {
            return Ok(0);
        };
        let per_frame = header.samples() as u64;
        let wanted = (frame / per_frame).saturating_sub(u64::from(decoder.warmup()));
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

    fn advance(&mut self, _taken: usize) -> Result<(), DecodeError> {
        self.feed.skip(&mut self.source, self.pending as u64)?;
        self.pending = 0;
        self.index += 1;
        Ok(())
    }
}
