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
use std::io::{self, Read, Write};
use std::rc::Rc;

use crate::audio::source::Seekable;
pub use crate::audio::window::{Front, Window};

/// A `Window` read anywhere, as a file with an index is read (the boxes
/// of an MP4 wherever they lie, then its samples by their offsets): a
/// read of bytes not fed waits and names them, as a `Front` does.
pub struct Reach(Front);

impl Reach {
    pub fn new(window: Rc<RefCell<Window>>) -> Reach {
        Reach(Front::new(window))
    }
}

impl crate::media::Source for Reach {
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
        self.0.seek_to(offset)?;
        let mut filled = 0;
        while filled < buffer.len() {
            let read = self.0.read(&mut buffer[filled..])?;
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            filled += read;
        }
        Ok(())
    }

    fn length(&self) -> u64 {
        self.0.length().unwrap_or(0)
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
