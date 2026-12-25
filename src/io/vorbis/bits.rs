//! Vorbis's bit packing: fields of any width up to 32 bits, the least
//! significant bit of each first, filling each byte from its low end.
//! Reading past the last byte is not a failure of the reader: the format
//! gives "end of packet" a meaning at every stage of decode, so a read
//! that would pass the end returns `None`, and every later one does too.

/// A packet's bits, in order.
pub struct BitReader<'a> {
    bytes: &'a [u8],
    /// The next byte to take into the window.
    next: usize,
    /// Bits taken from the bytes and not yet read, the next one lowest.
    window: u64,
    /// How many bits of the window are meant (zeros stand in for bytes
    /// past the end; `consumed` keeps them from being handed out).
    held: u32,
    /// Bits read so far. Past `total` once a read has failed.
    consumed: u64,
    total: u64,
}

impl<'a> BitReader<'a> {
    pub fn new(bytes: &'a [u8]) -> BitReader<'a> {
        BitReader {
            bytes,
            next: 0,
            window: 0,
            held: 0,
            consumed: 0,
            total: bytes.len() as u64 * 8,
        }
    }

    /// Fills the window to at least 57 bits.
    #[inline]
    fn refill(&mut self) {
        if let Some(eight) = self.bytes.get(self.next..self.next + 8) {
            // The common case: eight whole bytes are there, and as many
            // of them as fit are taken at once.
            let mut word = [0u8; 8];
            word.copy_from_slice(eight);
            let word = u64::from_le_bytes(word);
            let taken = (63 - self.held) >> 3;
            let kept = if taken == 8 {
                word
            } else {
                word & ((1u64 << (taken * 8)) - 1)
            };
            self.window |= kept << self.held;
            self.held += taken * 8;
            self.next += taken as usize;
            return;
        }
        while self.held <= 56 {
            let byte = self.bytes.get(self.next).copied().unwrap_or(0);
            self.window |= u64::from(byte) << self.held;
            self.held += 8;
            self.next = self.next.saturating_add(1);
        }
    }

    /// The next `count` bits (at most 32) as an unsigned integer; `None`
    /// when the packet has fewer left.
    #[inline]
    pub fn read(&mut self, count: u32) -> Option<u32> {
        debug_assert!(count <= 32);
        if self.consumed + u64::from(count) > self.total {
            self.consumed = self.total + 1;
            return None;
        }
        if self.held < count {
            self.refill();
        }
        let mask = (1u64 << count) - 1;
        let value = (self.window & mask) as u32;
        self.window >>= count;
        self.held -= count;
        self.consumed += u64::from(count);
        Some(value)
    }

    /// One bit as a flag.
    #[inline]
    pub fn flag(&mut self) -> Option<bool> {
        self.read(1).map(|bit| bit != 0)
    }

    /// `read`, for the headers: called, where a packet's reads are part of
    /// the loops they are in.
    #[inline(never)]
    pub fn field(&mut self, count: u32) -> Option<u32> {
        self.read(count)
    }

    /// `flag`, for the headers.
    pub fn mark(&mut self) -> Option<bool> {
        self.field(1).map(|bit| bit != 0)
    }

    /// The next 32 bits without passing them; zeros past the end.
    #[inline]
    pub fn peek(&mut self) -> u32 {
        if self.held < 32 {
            self.refill();
        }
        self.window as u32
    }

    /// Passes `count` bits (at most 32) that `peek` showed; `None` when
    /// the packet did not hold that many.
    #[inline]
    pub fn pass(&mut self, count: u32) -> Option<()> {
        if self.consumed + u64::from(count) > self.total {
            self.consumed = self.total + 1;
            return None;
        }
        self.window >>= count;
        self.held -= count;
        self.consumed += u64::from(count);
        Some(())
    }

    /// The bits not yet read.
    pub fn left(&self) -> u64 {
        self.total.saturating_sub(self.consumed)
    }
}

/// The bits it takes to write `value`: 0 for 0, 1 for 1, 3 for 7, 4 for
/// 8 (`ilog` of the specification).
pub fn ilog(value: u32) -> u32 {
    32 - value.leading_zeros()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_come_low_bit_first() {
        // The example of the specification's section 2.1.5: 12 as four
        // bits, -1 as seven... here the unsigned reads of 4, 3, 7, 13.
        let bytes = [0b1111_1100, 0b0100_1000, 0b1100_1110, 0b0000_0110];
        let mut reader = BitReader::new(&bytes);
        assert_eq!(reader.read(4), Some(12));
        assert_eq!(reader.read(3), Some(7));
        assert_eq!(reader.read(7), Some(17));
        assert_eq!(reader.read(13), Some(6969));
        assert_eq!(reader.left(), 5);
        assert_eq!(reader.read(6), None);
        assert_eq!(reader.read(1), None);
    }

    #[test]
    fn wide_fields_and_the_end() {
        let bytes: Vec<u8> = (0u8..23).collect();
        let mut reader = BitReader::new(&bytes);
        assert_eq!(reader.read(32), Some(0x0302_0100));
        assert_eq!(reader.read(0), Some(0));
        assert_eq!(reader.read(8), Some(4));
        assert_eq!(reader.peek(), 0x0807_0605);
        assert_eq!(reader.pass(4), Some(()));
        assert_eq!(reader.read(32), Some(0x9080_7060));
        for _ in 0..3 {
            assert!(reader.read(32).is_some());
        }
        assert_eq!(reader.left(), 12);
        assert_eq!(reader.peek() & 0xFFF, 0x161);
        assert_eq!(reader.read(12), Some(0x161));
        assert_eq!(reader.peek(), 0);
        assert_eq!(reader.pass(1), None);
    }

    #[test]
    fn ilog_counts_bits() {
        assert_eq!(ilog(0), 0);
        assert_eq!(ilog(1), 1);
        assert_eq!(ilog(2), 2);
        assert_eq!(ilog(3), 2);
        assert_eq!(ilog(4), 3);
        assert_eq!(ilog(7), 3);
        assert_eq!(ilog(u32::MAX), 32);
    }
}
