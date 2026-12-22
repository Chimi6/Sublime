//! Where an audio reader's bytes come from: a stream read once from its
//! start, or a file it may also move about in (to find the tags a WAV
//! keeps after its samples before the samples are handed on). The hub's
//! own type, so the audio readers know nothing of the converter layer.

use std::io::{self, Read};

use super::AudioError;

/// A source that can be read from any offset.
pub trait Seekable: Read {
    /// Moves to `position` bytes from the start.
    fn seek_to(&mut self, position: u64) -> io::Result<()>;
    /// The bytes the source holds, when it can say without reading them.
    fn length(&self) -> Option<u64>;
}

impl<T: AsRef<[u8]>> Seekable for io::Cursor<T> {
    fn seek_to(&mut self, position: u64) -> io::Result<()> {
        self.set_position(position);
        Ok(())
    }

    fn length(&self) -> Option<u64> {
        Some(self.get_ref().as_ref().len() as u64)
    }
}

enum Reader<'a> {
    Stream(&'a mut dyn Read),
    Seekable(&'a mut dyn Seekable),
    /// A file the source keeps for itself.
    Owned(Box<dyn Seekable + 'a>),
}

/// An audio file being read, and how far into it the reader is.
pub struct Source<'a> {
    reader: Reader<'a>,
    position: u64,
}

impl<'a> Source<'a> {
    /// A source read once, front to back.
    pub fn stream(reader: &'a mut dyn Read) -> Source<'a> {
        Source {
            reader: Reader::Stream(reader),
            position: 0,
        }
    }

    /// A source at its start that can be moved about in.
    pub fn seekable(reader: &'a mut dyn Seekable) -> Source<'a> {
        Source {
            reader: Reader::Seekable(reader),
            position: 0,
        }
    }

    /// A source at its start that can be moved about in, and that
    /// keeps its file: for a reader that outlives the call that made
    /// it (a file read a slice at a time, as the slices arrive).
    pub fn owned(reader: Box<dyn Seekable + 'a>) -> Source<'a> {
        Source {
            reader: Reader::Owned(reader),
            position: 0,
        }
    }

    /// Bytes from the start of the source.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// The source's whole length, when it is a file that knows it.
    pub fn length(&self) -> Option<u64> {
        match &self.reader {
            Reader::Stream(_) => None,
            Reader::Seekable(reader) => reader.length(),
            Reader::Owned(reader) => reader.length(),
        }
    }

    /// Whether `seek_to` works: the source is a file of known length.
    pub fn can_seek(&self) -> bool {
        self.length().is_some()
    }

    pub fn seek_to(&mut self, position: u64) -> io::Result<()> {
        match &mut self.reader {
            Reader::Stream(_) => Err(io::Error::other("a stream cannot be rewound")),
            Reader::Seekable(reader) => {
                reader.seek_to(position)?;
                self.position = position;
                Ok(())
            }
            Reader::Owned(reader) => {
                reader.seek_to(position)?;
                self.position = position;
                Ok(())
            }
        }
    }

    /// Reads until `buffer` is full or the source ends; the bytes read.
    pub fn fill(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut filled = 0;
        while filled < buffer.len() {
            let read = match &mut self.reader {
                Reader::Stream(reader) => reader.read(&mut buffer[filled..]),
                Reader::Seekable(reader) => reader.read(&mut buffer[filled..]),
                Reader::Owned(reader) => reader.read(&mut buffer[filled..]),
            };
            match read {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        self.position += filled as u64;
        Ok(filled)
    }

    /// Fills `buffer` or fails: the source ending first is the file's
    /// fault.
    pub fn read_exact(&mut self, buffer: &mut [u8]) -> Result<(), AudioError> {
        let filled = self.fill(buffer)?;
        if filled < buffer.len() {
            return Err(AudioError::malformed("the file ends inside a chunk"));
        }
        Ok(())
    }

    /// Passes over `count` bytes; fewer when the source ends first. The
    /// bytes passed.
    pub fn skip(&mut self, count: u64) -> io::Result<u64> {
        if let Some(length) = self.length() {
            let target = self.position.saturating_add(count).min(length);
            let passed = target.saturating_sub(self.position);
            self.seek_to(target)?;
            return Ok(passed);
        }
        let mut scratch = [0u8; 8192];
        let mut left = count;
        while left > 0 {
            let want = left.min(scratch.len() as u64) as usize;
            let read = self.fill(&mut scratch[..want])?;
            left -= read as u64;
            if read < want {
                break;
            }
        }
        Ok(count - left)
    }

    /// Reads `count` bytes into a buffer that grows as they arrive, so a
    /// count the file lies about allocates nothing the file does not
    /// back; refuses a count past `most`.
    pub fn read_bytes(&mut self, count: u64, most: u64) -> Result<Vec<u8>, AudioError> {
        if count > most {
            return Err(AudioError::malformed(
                "a chunk declares a size too large to hold",
            ));
        }
        let mut bytes = Vec::new();
        let mut scratch = [0u8; 8192];
        let mut left = count;
        while left > 0 {
            let want = left.min(scratch.len() as u64) as usize;
            self.read_exact(&mut scratch[..want])?;
            bytes.extend_from_slice(&scratch[..want]);
            left -= want as u64;
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_skips_by_reading_and_stops_at_the_end() {
        let mut bytes: &[u8] = &[1, 2, 3, 4, 5];
        let mut source = Source::stream(&mut bytes);
        assert_eq!(source.skip(2).unwrap(), 2);
        let mut one = [0u8; 1];
        source.read_exact(&mut one).unwrap();
        assert_eq!(one, [3]);
        assert_eq!(source.skip(10).unwrap(), 2);
        assert_eq!(source.position(), 5);
        assert!(source.read_exact(&mut one).is_err());
        assert!(!source.can_seek());
    }

    #[test]
    fn a_file_skips_by_seeking_and_reads_from_anywhere() {
        let mut cursor = io::Cursor::new(vec![1u8, 2, 3, 4, 5]);
        let mut source = Source::seekable(&mut cursor);
        assert_eq!(source.length(), Some(5));
        assert_eq!(source.skip(4).unwrap(), 4);
        assert_eq!(source.skip(4).unwrap(), 1);
        source.seek_to(1).unwrap();
        assert_eq!(source.read_bytes(2, 16).unwrap(), [2, 3]);
        assert!(source.read_bytes(9, 16).is_err());
        assert!(source.read_bytes(1, 0).is_err());
    }
}
