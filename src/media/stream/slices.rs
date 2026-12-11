//! A file that stays with its host, read a slice at a time, and a file
//! written as a plan: what a stream copy of a Matroska, WebM, Ogg or
//! MPEG-TS file is made of when neither the input nor the output may be
//! held (a browser, a `File` of a gigabyte).
//!
//! These containers have no index to plan a copy from (Matroska's Cues
//! are optional and often missing, Ogg and MPEG-TS have none), so the
//! file is read through once, front to back, by the same demuxer,
//! filter and muxer a conversion runs. Two things differ:
//!
//! - **The input is a `Window`.** It holds the slices of the file the
//!   host has fed and nothing else. A read of bytes that are not there
//!   fails with `WouldBlock` and notes the range wanted; the host feeds
//!   it and the demuxer's step is taken again (`stream::awaits`). What
//!   the demuxer has passed is dropped, so the window is a slice or two
//!   however long the file is.
//! - **The output is a `Recorder`.** It keeps the bytes the muxer makes
//!   (headers, the index, small packets) and, for a packet the muxer
//!   says is a run of the source (`Claim`, `Recorder::copy`), only the
//!   range: the host copies that itself, in a browser as a slice of the
//!   `File`, which reads nothing. The pieces are handed over as they
//!   are made, so the plan is never held either.
//!
//! The bytes planned are the bytes a conversion writes: the same code
//! made them, and a range stands for bytes that code would have copied.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::rc::Rc;

use super::MediaError;
use crate::audio::source::Seekable;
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
        }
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
    pub fn need(&mut self) -> Result<Option<(u64, u64)>, MediaError> {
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
        let mut held = 0u64;
        self.slices.retain(|start, slice| {
            let end = start + slice.bytes.len() as u64;
            let keep = slice.turn == turn || (end > position && *start <= reach);
            if keep {
                held += slice.bytes.len() as u64;
            }
            keep
        });
        self.held = held;
        if held.saturating_add(wanted) > SLICE_WINDOW {
            return Err(MediaError::malformed(
                "the file asks for more of itself at once than is held: a packet or an element larger than any real one",
            ));
        }
        Ok(Some((offset, wanted)))
    }
}

/// A `Window` as the source a demuxer reads: shared with whoever feeds
/// it.
pub struct Front(pub Rc<RefCell<Window>>);

impl Read for Front {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.borrow_mut().read(buffer)
    }
}

impl Seekable for Front {
    fn seek_to(&mut self, position: u64) -> io::Result<()> {
        self.0.borrow_mut().position = position;
        Ok(())
    }

    fn length(&self) -> Option<u64> {
        Some(self.0.borrow().length)
    }
}

/// One piece of a planned file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece {
    /// The next so many of the bytes made here.
    Bytes(u64),
    /// A range of the source, copied by the host.
    Copy { offset: u64, length: u64 },
}

/// A muxer's word that the bytes it writes next are a run of the
/// source: `next(origin, length)`, then one `write_all` of exactly
/// those `length` bytes. A muxer that writes a packet straight from
/// its `Packet::origin` says so; nothing else changes in what it
/// writes, and without a `Recorder` behind it the word is never read.
#[derive(Clone, Default)]
pub struct Claim(Rc<Cell<Option<(u64, usize)>>>);

impl Claim {
    pub fn next(&self, origin: u64, length: usize) {
        self.0.set(Some((origin, length)));
    }

    fn take(&self) -> Option<(u64, usize)> {
        self.0.take()
    }
}

/// A file being written as pieces, handed over as they are made.
pub struct Recorder {
    /// Whether the bytes and pieces are kept for the host; otherwise
    /// they are only counted (a pass that measures the file).
    keep: bool,
    position: u64,
    bytes: Vec<u8>,
    pieces: Vec<Piece>,
    claim: Claim,
    /// Ranges planned so far, and the bytes they stand for. A range
    /// that goes on from the one before it, with nothing written
    /// between, is the same range, even when the pieces were taken in
    /// between: the host joins the two.
    copies: u64,
    copied: u64,
    /// Where in the source the last range ended, when nothing was
    /// written after it.
    run_end: Option<u64>,
}

impl Recorder {
    pub fn new(keep: bool) -> Recorder {
        Recorder {
            keep,
            position: 0,
            bytes: Vec::new(),
            pieces: Vec::new(),
            claim: Claim::default(),
            copies: 0,
            copied: 0,
            run_end: None,
        }
    }

    /// The word a muxer gives before it writes a run of the source.
    pub fn claim(&self) -> Claim {
        self.claim.clone()
    }

    /// Bytes of the file so far.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// How many ranges of the source the file has so far, and their
    /// bytes.
    pub fn copies(&self) -> (u64, u64) {
        (self.copies, self.copied)
    }

    /// The next `length` bytes of the file are the source's at
    /// `offset`.
    pub fn copy(&mut self, offset: u64, length: u64) {
        if length == 0 {
            return;
        }
        self.position += length;
        self.copied += length;
        let goes_on = self.run_end == Some(offset);
        self.run_end = offset.checked_add(length);
        if let Some(Piece::Copy {
            offset: last,
            length: run,
        }) = self.pieces.last_mut()
            && *last + *run == offset
        {
            *run += length;
            return;
        }
        if !goes_on {
            self.copies += 1;
        }
        if self.keep {
            self.pieces.push(Piece::Copy { offset, length });
        }
    }

    fn literal(&mut self, bytes: &[u8]) {
        self.position += bytes.len() as u64;
        if !bytes.is_empty() {
            self.run_end = None;
        }
        if !self.keep || bytes.is_empty() {
            return;
        }
        self.bytes.extend_from_slice(bytes);
        match self.pieces.last_mut() {
            Some(Piece::Bytes(run)) => *run += bytes.len() as u64,
            _ => self.pieces.push(Piece::Bytes(bytes.len() as u64)),
        }
    }

    /// Bytes and pieces waiting to be taken.
    pub fn waiting(&self) -> (usize, usize) {
        (self.bytes.len(), self.pieces.len())
    }

    /// The pieces made since the last call, in order, and the bytes of
    /// those that are bytes, end to end.
    pub fn take(&mut self) -> (Vec<Piece>, Vec<u8>) {
        (
            std::mem::take(&mut self.pieces),
            std::mem::take(&mut self.bytes),
        )
    }
}

/// A `Recorder` as the output a muxer writes to: shared with whoever
/// takes the pieces.
pub struct Tape(pub Rc<RefCell<Recorder>>);

impl Write for Tape {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let mut recorder = self.0.borrow_mut();
        match recorder.claim.take() {
            Some((origin, length)) if length == buffer.len() => {
                recorder.copy(origin, length as u64);
            }
            _ => recorder.literal(buffer),
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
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
        let mut source = Source::owned(Box::new(Front(window.clone())));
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
        let mut source = Source::owned(Box::new(Front(window.clone())));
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

    #[test]
    fn a_recorder_joins_runs_and_takes_a_claim_for_the_next_write_only() {
        let recorder = Rc::new(RefCell::new(Recorder::new(true)));
        let claim = recorder.borrow().claim();
        let mut tape = Tape(recorder.clone());
        tape.write_all(b"head").unwrap();
        tape.write_all(b"er").unwrap();
        claim.next(100, 5);
        tape.write_all(b"12345").unwrap();
        claim.next(105, 3);
        tape.write_all(b"678").unwrap();
        tape.write_all(b"tail").unwrap();
        // A claim for another length is not taken, and does not stay.
        claim.next(500, 9);
        tape.write_all(b"xy").unwrap();
        tape.write_all(b"123456789").unwrap();
        recorder.borrow_mut().copy(900, 10);
        let (pieces, bytes) = recorder.borrow_mut().take();
        assert_eq!(
            pieces,
            [
                Piece::Bytes(6),
                Piece::Copy {
                    offset: 100,
                    length: 8
                },
                Piece::Bytes(15),
                Piece::Copy {
                    offset: 900,
                    length: 10
                },
            ]
        );
        assert_eq!(bytes, b"headertailxy123456789");
        assert_eq!(recorder.borrow().position(), 39);
        assert_eq!(recorder.borrow().copies(), (2, 18));
        assert_eq!(recorder.borrow().waiting(), (0, 0));
    }

    #[test]
    fn a_range_that_goes_on_after_the_pieces_were_taken_is_counted_once() {
        let recorder = Rc::new(RefCell::new(Recorder::new(true)));
        let mut tape = Tape(recorder.clone());
        recorder.borrow_mut().copy(100, 10);
        assert_eq!(recorder.borrow_mut().take().0.len(), 1);
        // Taken between: handed over as two pieces, counted as one.
        recorder.borrow_mut().copy(110, 10);
        assert_eq!(
            recorder.borrow_mut().take().0,
            [Piece::Copy {
                offset: 110,
                length: 10
            }]
        );
        assert_eq!(recorder.borrow().copies(), (1, 20));
        // Bytes written between end the run.
        tape.write_all(b"x").unwrap();
        recorder.borrow_mut().copy(120, 10);
        assert_eq!(recorder.borrow().copies(), (2, 30));
        // A pass that only measures counts the same.
        let measuring = Rc::new(RefCell::new(Recorder::new(false)));
        measuring.borrow_mut().copy(100, 10);
        measuring.borrow_mut().copy(110, 10);
        Tape(measuring.clone()).write_all(b"x").unwrap();
        measuring.borrow_mut().copy(120, 10);
        assert_eq!(measuring.borrow().copies(), (2, 30));
    }

    #[test]
    fn a_recorder_that_only_measures_keeps_nothing() {
        let recorder = Rc::new(RefCell::new(Recorder::new(false)));
        let mut tape = Tape(recorder.clone());
        tape.write_all(&[0; 1000]).unwrap();
        recorder.borrow_mut().copy(5, 500);
        assert_eq!(recorder.borrow().position(), 1500);
        assert_eq!(recorder.borrow().waiting(), (0, 0));
    }
}
