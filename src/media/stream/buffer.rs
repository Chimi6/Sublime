//! A demuxer's view of its `Source`: read through one buffer, so the
//! millions of small headers of a large file are not a system call
//! each, with skips that seek when the source can.

use std::io;

use crate::audio::Source;

/// The bytes read ahead.
pub const CAPACITY: usize = 256 << 10;

/// The most bytes `read_into` asks its vector for at once, so a size a
/// file lies about allocates only what the file backs.
const STEP: usize = 1 << 20;

/// A skip shorter than this is read through rather than seeked over.
const SEEK_PAST: u64 = 1 << 16;

/// A demuxer's source: lent for one call (a conversion), or its own (a
/// demuxer that is stepped as slices of its file arrive, and so
/// outlives every call).
pub enum Held<'s, 'a> {
    Lent(&'s mut Source<'a>),
    Owned(Box<Source<'a>>),
}

impl<'a> Held<'_, 'a> {
    pub fn get(&mut self) -> &mut Source<'a> {
        match self {
            Held::Lent(source) => source,
            Held::Owned(source) => source,
        }
    }

    fn shared(&self) -> &Source<'a> {
        match self {
            Held::Lent(source) => source,
            Held::Owned(source) => source,
        }
    }
}

pub struct Buffered<'s, 'a> {
    source: Held<'s, 'a>,
    buffer: Vec<u8>,
    start: usize,
    end: usize,
}

impl<'s, 'a> Buffered<'s, 'a> {
    pub fn new(source: &'s mut Source<'a>) -> Buffered<'s, 'a> {
        Buffered::over(Held::Lent(source))
    }

    pub fn over(source: Held<'s, 'a>) -> Buffered<'s, 'a> {
        Buffered {
            source,
            buffer: vec![0; CAPACITY],
            start: 0,
            end: 0,
        }
    }

    /// Bytes from the start of the source to the next byte read.
    pub fn position(&self) -> u64 {
        self.source.shared().position() - (self.end - self.start) as u64
    }

    pub fn can_seek(&self) -> bool {
        self.source.shared().can_seek()
    }

    pub fn length(&self) -> Option<u64> {
        self.source.shared().length()
    }

    pub fn seek_to(&mut self, position: u64) -> io::Result<()> {
        self.start = 0;
        self.end = 0;
        self.source.get().seek_to(position)
    }

    /// The next bytes without passing them: `count` of them (at most the
    /// buffer's size), fewer when the source ends first.
    pub fn peek(&mut self, count: usize) -> io::Result<&[u8]> {
        let count = count.min(CAPACITY);
        if self.end - self.start < count {
            self.buffer.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
            let read = self.source.get().fill(&mut self.buffer[self.end..])?;
            self.end += read;
        }
        let available = (self.end - self.start).min(count);
        Ok(&self.buffer[self.start..self.start + available])
    }

    /// Passes `count` bytes that `peek` returned.
    pub fn consume(&mut self, count: usize) {
        self.start = (self.start + count).min(self.end);
    }

    /// Fills `target` or as much of it as the source has; the bytes
    /// read.
    pub fn read(&mut self, target: &mut [u8]) -> io::Result<usize> {
        let held = (self.end - self.start).min(target.len());
        target[..held].copy_from_slice(&self.buffer[self.start..self.start + held]);
        self.start += held;
        if held == target.len() {
            return Ok(held);
        }
        let rest = &mut target[held..];
        if rest.len() >= CAPACITY {
            let read = self.source.get().fill(rest)?;
            return Ok(held + read);
        }
        let more = self.peek(rest.len())?;
        let count = more.len();
        rest[..count].copy_from_slice(more);
        self.consume(count);
        Ok(held + count)
    }

    /// Replaces `target`'s contents with the next `count` bytes, growing
    /// it as they arrive; the bytes read, fewer when the source ends.
    pub fn read_into(&mut self, target: &mut Vec<u8>, count: usize) -> io::Result<usize> {
        target.clear();
        let mut filled = 0;
        while filled < count {
            let step = (count - filled).min(STEP);
            target.resize(filled + step, 0);
            let read = self.read(&mut target[filled..])?;
            filled += read;
            if read < step {
                target.truncate(filled);
                break;
            }
        }
        Ok(filled)
    }

    /// Passes over `count` bytes; fewer when the source ends first. The
    /// bytes passed.
    pub fn skip(&mut self, count: u64) -> io::Result<u64> {
        let held = (self.end - self.start) as u64;
        if count <= held {
            self.start += count as usize;
            return Ok(count);
        }
        let beyond = count - held;
        self.start = 0;
        self.end = 0;
        if beyond >= SEEK_PAST && self.source.shared().can_seek() {
            let passed = self.source.get().skip(beyond)?;
            return Ok(held + passed);
        }
        let mut left = beyond;
        while left > 0 {
            let want = left.min(CAPACITY as u64) as usize;
            let read = self.source.get().fill(&mut self.buffer[..want])?;
            left -= read as u64;
            if read < want {
                break;
            }
        }
        Ok(count - left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_peeks_and_skips_agree_on_the_position() {
        let bytes: Vec<u8> = (0..600_000u32).map(|value| (value % 251) as u8).collect();
        let mut cursor = io::Cursor::new(bytes.clone());
        let mut source = Source::seekable(&mut cursor);
        let mut buffered = Buffered::new(&mut source);
        assert_eq!(buffered.peek(4).unwrap(), &bytes[..4]);
        buffered.consume(3);
        assert_eq!(buffered.position(), 3);
        let mut small = [0u8; 5];
        assert_eq!(buffered.read(&mut small).unwrap(), 5);
        assert_eq!(small, bytes[3..8]);
        assert_eq!(buffered.skip(100).unwrap(), 100);
        assert_eq!(buffered.skip(400_000).unwrap(), 400_000);
        assert_eq!(buffered.position(), 400_108);
        let mut block = Vec::new();
        assert_eq!(buffered.read_into(&mut block, 300_000).unwrap(), 199_892);
        assert_eq!(block, bytes[400_108..]);
        assert_eq!(buffered.peek(1).unwrap().len(), 0);
        buffered.seek_to(10).unwrap();
        assert_eq!(buffered.peek(2).unwrap(), &bytes[10..12]);
    }

    #[test]
    fn a_stream_is_skipped_by_reading() {
        let bytes: Vec<u8> = (0..300_000u32).map(|value| (value % 13) as u8).collect();
        let mut reader: &[u8] = &bytes;
        let mut source = Source::stream(&mut reader);
        let mut buffered = Buffered::new(&mut source);
        assert_eq!(buffered.skip(299_990).unwrap(), 299_990);
        assert_eq!(buffered.skip(100).unwrap(), 10);
    }
}
