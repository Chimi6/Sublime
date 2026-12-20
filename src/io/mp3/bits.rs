//! Bits read from and written to a frame, most significant first.

/// Reads bits out of a slice. Past its end every bit is zero: a frame
/// that lies about its lengths decodes to something, never to a panic.
pub struct BitReader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(bytes: &'a [u8]) -> BitReader<'a> {
        BitReader { bytes, position: 0 }
    }

    /// Bits from the start of the slice.
    #[inline]
    pub fn position(&self) -> usize {
        self.position
    }

    #[inline]
    pub fn set_position(&mut self, position: usize) {
        self.position = position;
    }

    /// The bits ahead, the next one in the word's top bit: at least 57
    /// are real, the rest zero.
    #[inline]
    pub fn window(&self) -> u64 {
        self.window_at(self.position)
    }

    /// The bits from `position` on, as `window` gives them.
    #[inline]
    pub fn window_at(&self, position: usize) -> u64 {
        let index = position >> 3;
        let whole = self.bytes.get(index..index + 8);
        let word = match whole.and_then(|chunk| <[u8; 8]>::try_from(chunk).ok()) {
            Some(chunk) => u64::from_be_bytes(chunk),
            None => self.window_at_end(index),
        };
        word << (position & 7)
    }

    #[cold]
    fn window_at_end(&self, index: usize) -> u64 {
        let mut chunk = [0u8; 8];
        let rest = self.bytes.get(index..).unwrap_or(&[]);
        for (target, byte) in chunk.iter_mut().zip(rest) {
            *target = *byte;
        }
        u64::from_be_bytes(chunk)
    }

    /// The next `count` bits (at most 32) as a number.
    #[inline]
    pub fn read(&mut self, count: u32) -> u32 {
        if count == 0 {
            return 0;
        }
        let value = (self.window() >> (64 - count)) as u32;
        self.position += count as usize;
        value
    }

    #[inline]
    pub fn read_bool(&mut self) -> bool {
        self.read(1) != 0
    }

    #[inline]
    pub fn skip(&mut self, count: usize) {
        self.position += count;
    }
}

/// Writes bits onto the end of a byte vector.
#[derive(Default)]
pub struct BitWriter {
    pub bytes: Vec<u8>,
    hold: u64,
    held: u32,
}

impl BitWriter {
    pub fn new() -> BitWriter {
        BitWriter::default()
    }

    /// Bits written so far.
    pub fn position(&self) -> usize {
        self.bytes.len() * 8 + self.held as usize
    }

    /// Writes the low `count` bits (at most 32) of `value`.
    #[inline]
    pub fn write(&mut self, value: u32, count: u32) {
        debug_assert!(count <= 32);
        debug_assert!(count == 32 || u64::from(value) < (1u64 << count));
        self.hold = (self.hold << count) | u64::from(value);
        self.held += count;
        while self.held >= 8 {
            self.held -= 8;
            self.bytes.push((self.hold >> self.held) as u8);
        }
    }

    /// Pads with zero bits to a whole byte and gives up the bytes.
    pub fn finish(mut self) -> Vec<u8> {
        if self.held > 0 {
            let pad = 8 - self.held;
            self.write(0, pad);
        }
        self.bytes
    }

    pub fn clear(&mut self) {
        self.bytes.clear();
        self.hold = 0;
        self.held = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read() {
        let mut writer = BitWriter::new();
        let fields = [(1u32, 1u32), (0x2A, 7), (0xFFFF_FFFF, 32), (0, 3), (5, 13)];
        for (value, count) in fields {
            writer.write(value, count);
        }
        assert_eq!(writer.position(), 56);
        let bytes = writer.finish();
        let mut reader = BitReader::new(&bytes);
        for (value, count) in fields {
            assert_eq!(reader.read(count), value);
        }
        // Past the end is zeros.
        assert_eq!(reader.read(32), 0);
        assert_eq!(reader.read(0), 0);
    }
}
