//! A file that stays with its host, read a slice at a time: the input
//! of whatever may not hold the file it reads (a browser, a `File` of a
//! gigabyte). The stream copies of `media::stream::slices` read through
//! one, and so does the streaming decoder (`audio::decode`).
//!
//! A `Window` holds the slices of the file the host has fed and nothing
//! else. A read of bytes that are not there fails with `WouldBlock` and
//! notes the range wanted; the host feeds it and the reader's step is
//! taken again. What the reader has passed is dropped, so the window is
//! a slice or two however long the file is.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::rc::Rc;

use super::AudioError;
use super::source::Seekable;
use crate::limits::SLICE_WINDOW;

/// One fed slice, and the turn it was fed in.
struct Slice {
    bytes: Vec<u8>,
    turn: u64,
}

/// The slices of a file in hand, and where its reader is.
pub struct Window {
    length: u64,
    /// What is asked for at a time when a read wants less.
    chunk: u64,
    position: u64,
    slices: BTreeMap<u64, Slice>,
    held: u64,
    /// Counts the reader's steps: a slice fed since the last one is
    /// what the step now being taken again asked for, and is kept
    /// wherever it lies.
    turn: u64,
    missing: Option<(u64, u64)>,
    /// Bytes fed in all, and the most held at once.
    fed: u64,
    peak: u64,
    /// The reads made to wait once though their bytes were there
    /// (`reluctant`), since the reader's last step.
    refused: Option<Vec<(u64, u64)>>,
    /// Places the reader will come back to (`mark`): a slice that
    /// holds one is kept.
    marks: Vec<u64>,
}

impl Window {
    /// A file of `length` bytes of which nothing is here yet, asked for
    /// `chunk` bytes at a time.
    pub fn new(length: u64, chunk: u64) -> Window {
        Window {
            length,
            chunk: chunk.max(1),
            position: 0,
            slices: BTreeMap::new(),
            held: 0,
            turn: 0,
            missing: None,
            fed: 0,
            peak: 0,
            refused: None,
            marks: Vec::new(),
        }
    }

    /// Names the places the reader will read next, wherever they lie
    /// (the next sample of each track of a file with an index, which
    /// need not be stored in order): the slices that hold them are kept
    /// beside the one the reader is in, so that a reader going back
    /// and forth between two places does not have each fed again.
    pub fn mark(&mut self, places: &[u64]) {
        self.marks.clear();
        self.marks.extend_from_slice(places);
    }

    /// Makes every read wait once before it is given what is already
    /// here, asking for nothing: for the tests that a demuxer's step
    /// can be taken again from any of its reads, on files too small to
    /// be fed in slices.
    #[doc(hidden)]
    pub fn reluctant(&mut self) {
        self.refused = Some(Vec::new());
    }

    pub fn length(&self) -> u64 {
        self.length
    }

    /// Changes what is asked for at a time when a read wants less: a
    /// reader that jumps about (a seek by bisection) asks for little,
    /// one that reads on asks for more.
    pub fn set_chunk(&mut self, chunk: u64) {
        self.chunk = chunk.max(1);
    }

    /// What is asked for at a time when a read wants less.
    pub fn chunk(&self) -> u64 {
        self.chunk
    }

    /// Where the reader is.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Bytes fed so far, whether or not they are still held.
    pub fn fed(&self) -> u64 {
        self.fed
    }

    /// The most bytes held at once so far.
    pub fn peak(&self) -> u64 {
        self.peak
    }

    /// Takes the file's bytes at `offset`. They must lie inside the
    /// file and outside what is held.
    pub fn feed(&mut self, offset: u64, bytes: Vec<u8>) -> Result<(), &'static str> {
        let count = bytes.len() as u64;
        let Some(end) = offset.checked_add(count).filter(|end| *end <= self.length) else {
            return Err("the bytes fed lie past the end of the file");
        };
        if count == 0 {
            return Ok(());
        }
        let before = self.slices.range(..end).next_back();
        if before.is_some_and(|(start, slice)| start + slice.bytes.len() as u64 > offset) {
            return Err("the bytes fed were fed already");
        }
        self.held += count;
        self.fed += count;
        self.peak = self.peak.max(self.held);
        let turn = self.turn;
        self.slices.insert(offset, Slice { bytes, turn });
        Ok(())
    }

    /// The first byte from `from` on that is not in hand, when one of
    /// the next `count` is not.
    fn gap(&self, from: u64, count: u64) -> Option<u64> {
        let end = from + count;
        let mut at = from;
        while at < end {
            match self.slices.range(..=at).next_back() {
                Some((start, slice)) if at < start + slice.bytes.len() as u64 => {
                    at = start + slice.bytes.len() as u64;
                }
                _ => return Some(at),
            }
        }
        None
    }

    /// Fills `buffer` from the reader's position, or as much of it as
    /// the file has left: all of that, or none of it and `WouldBlock`
    /// with the range to feed noted. Never a part, so that a caller
    /// reading in a loop loses nothing when it is stopped.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.length || buffer.is_empty() {
            return Ok(0);
        }
        let want = (buffer.len() as u64).min(self.length - self.position);
        if let Some(first) = self.gap(self.position, want) {
            let mut wanted = (self.position + want - first)
                .max(self.chunk)
                .min(self.length - first);
            // Not over what a later slice already holds.
            if let Some((next, _)) = self.slices.range(first..).next() {
                wanted = wanted.min(next - first);
            }
            self.missing = Some((first, wanted));
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if let Some(refused) = &mut self.refused
            && !refused.contains(&(self.position, want))
        {
            refused.push((self.position, want));
            self.missing = Some((self.position, 0));
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let mut filled = 0usize;
        let want = want as usize;
        while filled < want {
            let at = self.position;
            let Some((start, slice)) = self.slices.range(..=at).next_back() else {
                break;
            };
            let from = (at - start) as usize;
            let Some(bytes) = slice.bytes.get(from..) else {
                break;
            };
            let count = bytes.len().min(want - filled);
            if count == 0 {
                break;
            }
            buffer[filled..filled + count].copy_from_slice(&bytes[..count]);
            filled += count;
            self.position += count as u64;
        }
        Ok(filled)
    }

    /// Asks, for the read that waits, for the bytes up to `end` too
    /// (not past the file, nor over what a later slice holds): a reader
    /// that knows what it will read next (the run of samples of the
    /// tracks a copy keeps) has it fed at once, and nothing else.
    pub fn reach_to(&mut self, end: u64) {
        let Some((first, wanted)) = self.missing.as_mut() else {
            return;
        };
        // A read made to wait for what is here asks for nothing.
        if *wanted == 0 {
            return;
        }
        let mut reach = end.min(self.length).saturating_sub(*first);
        if let Some((next, _)) = self.slices.range(*first..).next() {
            reach = reach.min(next - *first);
        }
        *wanted = (*wanted).max(reach);
    }

    /// The reader took a step: what was fed for it has done its work.
    pub fn progress(&mut self) {
        self.turn += 1;
        if let Some(refused) = &mut self.refused {
            refused.clear();
        }
    }

    /// Whether a read is waiting for bytes.
    pub fn waits(&self) -> bool {
        self.missing.is_some()
    }

    /// The range to feed before the reader's step is taken again, when
    /// a read failed for want of it. What the reader has passed is
    /// dropped first: every slice but those the step now waiting was
    /// fed, and the run of slices its position lies in.
    pub fn need(&mut self) -> Result<Option<(u64, u64)>, AudioError> {
        let Some((offset, wanted)) = self.missing.take() else {
            return Ok(None);
        };
        let position = self.position;
        let mut reach = position;
        while let Some((start, slice)) = self.slices.range(..=reach).next_back() {
            let end = start + slice.bytes.len() as u64;
            if end <= reach {
                break;
            }
            reach = end;
        }
        let turn = self.turn;
        let marks = &self.marks;
        let mut held = 0u64;
        self.slices.retain(|start, slice| {
            let end = start + slice.bytes.len() as u64;
            let marked = marks.iter().any(|mark| (*start..end).contains(mark));
            let keep = marked || slice.turn == turn || (end > position && *start <= reach);
            if keep {
                held += slice.bytes.len() as u64;
            }
            keep
        });
        self.held = held;
        if held.saturating_add(wanted) > SLICE_WINDOW {
            return Err(AudioError::malformed(
                "the file asks for more of itself at once than is held: a packet or an element larger than any real one",
            ));
        }
        Ok(Some((offset, wanted)))
    }
}

/// A `Window` as the source a demuxer reads: shared with whoever feeds
/// it. Each front keeps its own place in the file, so that two readers
/// of one window (the decoder's sniff and a demuxer) do not move each
/// other.
pub struct Front {
    window: Rc<RefCell<Window>>,
    position: u64,
}

impl Front {
    /// A reader of `window` at the file's start.
    pub fn new(window: Rc<RefCell<Window>>) -> Front {
        Front {
            window,
            position: 0,
        }
    }
}

impl Read for Front {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut window = self.window.borrow_mut();
        window.position = self.position;
        let read = window.read(buffer);
        self.position = window.position;
        read
    }
}

impl Seekable for Front {
    fn seek_to(&mut self, position: u64) -> io::Result<()> {
        self.position = position;
        self.window.borrow_mut().position = position;
        Ok(())
    }

    fn length(&self) -> Option<u64> {
        Some(self.window.borrow().length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Source;

    fn file(length: usize) -> Vec<u8> {
        (0..length as u32)
            .map(|value| (value * 7 % 251) as u8)
            .collect()
    }

    /// Feeds whatever the window asks for from `bytes`.
    fn feed(window: &Rc<RefCell<Window>>, bytes: &[u8]) -> (u64, u64) {
        let (offset, length) = window.borrow_mut().need().unwrap().unwrap();
        let slice = bytes[offset as usize..(offset + length) as usize].to_vec();
        window.borrow_mut().feed(offset, slice).unwrap();
        (offset, length)
    }

    #[test]
    fn a_read_is_whole_or_waits_and_names_what_it_wants() {
        let bytes = file(10_000);
        let window = Rc::new(RefCell::new(Window::new(bytes.len() as u64, 1024)));
        let mut source = Source::owned(Box::new(Front::new(window.clone())));
        let mut buffer = [0u8; 3000];
        let error = source.fill(&mut buffer).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(window.borrow().waits());
        // More than a chunk was wanted: all of it is asked for.
        assert_eq!(feed(&window, &bytes), (0, 3000));
        assert_eq!(source.fill(&mut buffer).unwrap(), 3000);
        assert_eq!(buffer[..], bytes[..3000]);
        // Less than a chunk: a chunk is asked for, and nothing of the
        // read is lost though its first bytes were there.
        window.borrow_mut().progress();
        let mut small = [0u8; 10];
        assert!(source.fill(&mut small).is_err());
        assert_eq!(feed(&window, &bytes), (3000, 1024));
        assert_eq!(source.fill(&mut small).unwrap(), 10);
        assert_eq!(small[..], bytes[3000..3010]);
        // The end of the file is a short read, not a wait.
        source.seek_to(9_996).unwrap();
        assert!(source.fill(&mut small).is_err());
        assert_eq!(feed(&window, &bytes), (9_996, 4));
        assert_eq!(source.fill(&mut small).unwrap(), 4);
        assert_eq!(source.fill(&mut small).unwrap(), 0);
        assert_eq!(window.borrow().fed(), 3000 + 1024 + 4);
    }

    #[test]
    fn what_the_reader_passed_is_dropped_and_what_a_step_asked_for_is_kept() {
        let bytes = file(100_000);
        let window = Rc::new(RefCell::new(Window::new(bytes.len() as u64, 1000)));
        let mut source = Source::owned(Box::new(Front::new(window.clone())));
        let mut buffer = [0u8; 500];
        let mut read = 0;
        while read < 50_000 {
            match source.fill(&mut buffer) {
                Ok(count) => {
                    assert_eq!(buffer[..count], bytes[read..read + count]);
                    read += count;
                    window.borrow_mut().progress();
                }
                Err(_) => {
                    feed(&window, &bytes);
                }
            }
        }
        // Fifty slices went by; two at most are held.
        assert!(window.borrow().held <= 2000, "{}", window.borrow().held);
        assert!(window.borrow().peak() <= 2000);
        // One step that reads far ahead, then back where it was: both
        // slices stay until the step is done.
        let step = |source: &mut Source<'_>| -> io::Result<()> {
            let mut far = [0u8; 100];
            let mut near = [0u8; 100];
            source.seek_to(90_000)?;
            source.fill(&mut far)?;
            source.seek_to(50_000)?;
            source.fill(&mut near)?;
            assert_eq!(far[..], bytes[90_000..90_100]);
            assert_eq!(near[..], bytes[50_000..50_100]);
            Ok(())
        };
        let mut rounds = 0;
        while step(&mut source).is_err() {
            source.seek_to(50_000).unwrap();
            feed(&window, &bytes);
            rounds += 1;
            assert!(rounds < 4);
        }
        assert_eq!(rounds, 2);
        // After it, the far slice goes with the next wait.
        window.borrow_mut().progress();
        source.seek_to(51_000).unwrap();
        assert!(source.fill(&mut buffer).is_err());
        feed(&window, &bytes);
        assert!(window.borrow().slices.keys().all(|start| *start < 60_000));
    }

    #[test]
    fn bytes_outside_the_file_or_fed_twice_are_refused() {
        let mut window = Window::new(100, 10);
        assert!(window.feed(95, vec![0; 6]).is_err());
        assert!(window.feed(u64::MAX, vec![0; 2]).is_err());
        window.feed(10, vec![0; 10]).unwrap();
        assert!(window.feed(15, vec![0; 10]).is_err());
        assert!(window.feed(5, vec![0; 6]).is_err());
        window.feed(20, vec![0; 10]).unwrap();
        window.feed(0, vec![0; 10]).unwrap();
        assert_eq!(window.gap(0, 30), None);
        assert_eq!(window.gap(25, 10), Some(30));
    }

    #[test]
    fn a_wait_for_more_than_the_window_holds_is_an_error() {
        // Zeroed and never touched: no memory is used.
        let fill = |window: &mut Window| {
            for index in 0..3u64 {
                window
                    .feed(index * (110 << 20), vec![0; 110 << 20])
                    .unwrap();
            }
            window.position = 400 << 20;
            let mut byte = [0u8; 1];
            assert!(window.read(&mut byte).is_err());
        };
        // One step that asked for all of it: refused.
        let mut window = Window::new(1 << 40, 1 << 20);
        fill(&mut window);
        let refused = window.need().unwrap_err();
        assert!(refused.to_string().contains("at once"));
        // Asked for by steps since taken: dropped, and the read goes on.
        let mut window = Window::new(1 << 40, 1 << 20);
        for index in 0..3u64 {
            window
                .feed(index * (110 << 20), vec![0; 110 << 20])
                .unwrap();
        }
        window.progress();
        window.position = 400 << 20;
        let mut byte = [0u8; 1];
        assert!(window.read(&mut byte).is_err());
        assert_eq!(window.need().unwrap(), Some((400 << 20, 1 << 20)));
        assert_eq!(window.held, 0);
        assert_eq!(window.peak(), 330 << 20);
    }
}
