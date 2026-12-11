//! Bits in and out of a FLAC stream, most significant first.
//!
//! The reader works on a slice and never fails in the middle of a read:
//! past the end it gives zeros and remembers (`overrun`), so the hot
//! loops carry no error path and a frame's decoder asks once at the end.

/// A reader over bytes held in memory.
pub struct BitReader<'a> {
    bytes: &'a [u8],
    /// The next byte to load into the window.
    position: usize,
    /// Bits not yet taken, from the top down; below `count` bits the
    /// window may already hold bits of bytes not yet counted in.
    window: u64,
    count: u32,
    overrun: bool,
}

impl<'a> BitReader<'a> {
    pub fn new(bytes: &'a [u8]) -> BitReader<'a> {
        BitReader {
            bytes,
            position: 0,
            window: 0,
            count: 0,
            overrun: false,
        }
    }

    /// Whether a read asked for bits past the end of the bytes.
    pub fn overrun(&self) -> bool {
        self.overrun
    }

    /// Bytes taken so far, counting a partly read byte as taken.
    pub fn bytes_taken(&self) -> usize {
        self.position - (self.count / 8) as usize
    }

    /// Whether the next bit starts a byte.
    pub fn is_aligned(&self) -> bool {
        self.count % 8 == 0
    }

    /// Tops the window up to at least 57 bits while bytes remain.
    #[inline(always)]
    fn refill(&mut self) {
        if let Some(next) = self.bytes.get(self.position..self.position + 8) {
            let word = u64::from_be_bytes([
                next[0], next[1], next[2], next[3], next[4], next[5], next[6], next[7],
            ]);
            self.window |= word >> self.count;
            let taken = (63 - self.count) >> 3;
            self.position += taken as usize;
            self.count += taken * 8;
            return;
        }
        self.refill_near_end();
    }

    #[inline(never)]
    fn refill_near_end(&mut self) {
        // The window may hold bits past `count` from an earlier whole
        // word: clear them, then add a byte at a time.
        if self.count == 0 {
            self.window = 0;
        } else {
            self.window &= !0u64 << (64 - self.count);
        }
        // At most 63 bits are held, here as after a whole word: a
        // shift by every bit held is then always a shift.
        while self.count < 56 && self.position < self.bytes.len() {
            self.window |= u64::from(self.bytes[self.position]) << (56 - self.count);
            self.position += 1;
            self.count += 8;
        }
    }

    /// The next `bits` bits (at most 56) as an unsigned number.
    #[inline(always)]
    pub fn read(&mut self, bits: u32) -> u64 {
        if bits == 0 {
            return 0;
        }
        if self.count < bits {
            self.refill();
            if self.count < bits {
                self.overrun = true;
                self.window = 0;
                self.count = 0;
                return 0;
            }
        }
        let value = self.window >> (64 - bits);
        self.window <<= bits;
        self.count -= bits;
        value
    }

    /// The next `bits` bits (at most 56) as a two's complement number.
    #[inline(always)]
    pub fn read_signed(&mut self, bits: u32) -> i64 {
        if bits == 0 {
            return 0;
        }
        let value = self.read(bits);
        let shift = 64 - bits;
        ((value << shift) as i64) >> shift
    }

    /// A count written as that many zero bits and a one.
    #[inline(always)]
    pub fn read_unary(&mut self) -> u64 {
        let mut total = 0u64;
        loop {
            if self.count == 0 {
                self.refill();
                if self.count == 0 {
                    self.overrun = true;
                    return total;
                }
            }
            // Bits below `count` may be set by bytes not yet counted in:
            // never look past `count`.
            let zeros = self.window.leading_zeros().min(self.count);
            if zeros < self.count {
                self.window <<= zeros + 1;
                self.count -= zeros + 1;
                return total + u64::from(zeros);
            }
            total += u64::from(self.count);
            self.window = 0;
            self.count = 0;
        }
    }

    /// One Rice-coded residual with parameter `parameter` (at most 30):
    /// the folded value, before its sign is unfolded.
    #[inline(always)]
    pub fn read_rice(&mut self, parameter: u32) -> u64 {
        if self.count < 57 {
            self.refill();
        }
        let zeros = self.window.leading_zeros();
        let needed = zeros + 1 + parameter;
        if needed <= self.count {
            // Quotient, stop bit and remainder all lie in the window.
            let after_stop = self.window << (zeros + 1);
            let remainder = if parameter == 0 {
                0
            } else {
                after_stop >> (64 - parameter)
            };
            self.window = after_stop << parameter;
            self.count -= needed;
            return (u64::from(zeros) << parameter) | remainder;
        }
        let quotient = self.read_unary();
        let remainder = self.read(parameter);
        (quotient << parameter) | remainder
    }

    /// A partition of Rice-coded residuals with parameter `parameter`
    /// (at most 30), unfolded into `values`. Returns every folded value
    /// or-ed together, for the caller to see whether one was too large.
    /// The decoder's hot loop: the reader's state is held in locals for
    /// its length, and the window is topped up only when it runs low.
    pub fn read_rice_partition(&mut self, parameter: u32, values: &mut [i32]) -> u64 {
        let bytes = self.bytes;
        let mut position = self.position;
        let mut window = self.window;
        let mut count = self.count;
        let mut excess = 0u64;
        let stop = parameter + 1;
        for value in values.iter_mut() {
            if count < 32
                && let Some(next) = bytes.get(position..position + 8)
            {
                let word = u64::from_be_bytes([
                    next[0], next[1], next[2], next[3], next[4], next[5], next[6], next[7],
                ]);
                window |= word >> count;
                let taken = (63 - count) >> 3;
                position += taken as usize;
                count += taken * 8;
            }
            let zeros = window.leading_zeros();
            let needed = zeros + stop;
            let folded = if needed <= count {
                // Quotient, stop bit and remainder all lie in the window
                // (which holds 63 bits at most, so `needed` is a
                // shift): its top `needed` bits are the stop bit and
                // the remainder.
                let tail = window >> (needed.wrapping_neg() & 63);
                window <<= needed;
                count -= needed;
                tail.wrapping_add(u64::from(zeros).wrapping_sub(1) << parameter)
            } else {
                // A long quotient, or the end of the bytes: the careful
                // path, through the reader itself.
                self.position = position;
                self.window = window;
                self.count = count;
                let folded = self.read_rice(parameter);
                position = self.position;
                window = self.window;
                count = self.count;
                folded
            };
            excess |= folded;
            *value = ((folded >> 1) as i32) ^ -((folded & 1) as i32);
        }
        self.position = position;
        self.window = window;
        self.count = count;
        excess
    }

    /// Drops the bits left in the current byte.
    pub fn align(&mut self) {
        let extra = self.count % 8;
        self.window <<= extra;
        self.count -= extra;
    }
}

/// A writer into a growing buffer.
#[derive(Default)]
pub struct BitWriter {
    pub bytes: Vec<u8>,
    /// Bits not yet in `bytes`, at the low end.
    pending: u64,
    count: u32,
}

impl BitWriter {
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.pending = 0;
        self.count = 0;
    }

    /// Writes the low `bits` bits of `value` (at most 32 bits).
    #[inline(always)]
    pub fn write(&mut self, value: u32, bits: u32) {
        debug_assert!(bits <= 32);
        if bits == 0 {
            return;
        }
        let masked = u64::from(value) & (!0u64 >> (64 - bits));
        self.pending = (self.pending << bits) | masked;
        self.count += bits;
        if self.count >= 32 {
            self.count -= 32;
            let word = (self.pending >> self.count) as u32;
            self.bytes.extend_from_slice(&word.to_be_bytes());
        }
    }

    /// Writes a two's complement number of `bits` bits (at most 33).
    #[inline(always)]
    pub fn write_signed(&mut self, value: i64, bits: u32) {
        if bits > 32 {
            self.write((value >> 32) as u32, bits - 32);
            self.write(value as u32, 32);
        } else {
            self.write(value as u32, bits);
        }
    }

    /// Writes `count` zero bits and a one.
    #[inline(always)]
    pub fn write_unary(&mut self, mut count: u32) {
        while count >= 32 {
            self.write(0, 32);
            count -= 32;
        }
        self.write(1, count + 1);
    }

    /// Writes a folded residual with Rice parameter `parameter`.
    #[inline(always)]
    pub fn write_rice(&mut self, folded: u32, parameter: u32) {
        let quotient = folded >> parameter;
        if quotient + 1 + parameter <= 32 {
            let stop = 1u32 << parameter;
            let remainder = folded & (stop - 1);
            self.write(stop | remainder, quotient + 1 + parameter);
        } else {
            self.write_unary(quotient);
            self.write(folded, parameter);
        }
    }

    /// Whether the next bit starts a byte.
    pub fn is_aligned(&self) -> bool {
        self.count % 8 == 0
    }

    /// Fills the current byte with zero bits and moves every whole byte
    /// into `bytes`.
    pub fn align(&mut self) {
        let extra = (8 - self.count % 8) % 8;
        self.write(0, extra);
        while self.count >= 8 {
            self.count -= 8;
            self.bytes.push((self.pending >> self.count) as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_read_back() {
        let mut writer = BitWriter::default();
        writer.write(0b101, 3);
        writer.write_signed(-5, 7);
        writer.write_signed(-(1i64 << 32), 33);
        writer.write_unary(0);
        writer.write_unary(70);
        writer.write(0xDEADBEEF, 32);
        for (value, parameter) in [(0u32, 0u32), (1, 0), (37, 3), (1 << 20, 2), (12345, 14)] {
            writer.write_rice(value, parameter);
        }
        writer.write_rice(u32::MAX, 30);
        writer.align();
        assert!(writer.is_aligned());
        let mut reader = BitReader::new(&writer.bytes);
        assert_eq!(reader.read(3), 0b101);
        assert_eq!(reader.read_signed(7), -5);
        assert_eq!(reader.read_signed(33), -(1i64 << 32));
        assert_eq!(reader.read_unary(), 0);
        assert_eq!(reader.read_unary(), 70);
        assert_eq!(reader.read(32), 0xDEADBEEF);
        for (value, parameter) in [(0u64, 0u32), (1, 0), (37, 3), (1 << 20, 2), (12345, 14)] {
            assert_eq!(reader.read_rice(parameter), value, "{value} {parameter}");
        }
        assert_eq!(reader.read_rice(30), u64::from(u32::MAX));
        reader.align();
        assert!(!reader.overrun());
        assert_eq!(reader.bytes_taken(), writer.bytes.len());
    }

    #[test]
    fn reading_past_the_end_gives_zeros_and_says_so() {
        let mut reader = BitReader::new(&[0xFF, 0x00]);
        assert_eq!(reader.read(8), 0xFF);
        assert_eq!(reader.read(4), 0);
        assert!(!reader.overrun());
        assert_eq!(reader.read(8), 0);
        assert!(reader.overrun());
        let mut zeros = BitReader::new(&[0, 0, 0]);
        assert_eq!(zeros.read_unary(), 24);
        assert!(zeros.overrun());
        let mut rice = BitReader::new(&[0x80]);
        assert_eq!(rice.read_rice(9), 0);
        assert!(rice.overrun());
    }

    #[test]
    fn bytes_taken_follows_the_bits() {
        let bytes: Vec<u8> = (0..32).collect();
        let mut reader = BitReader::new(&bytes);
        assert_eq!(reader.bytes_taken(), 0);
        reader.read(1);
        assert_eq!(reader.bytes_taken(), 1);
        reader.align();
        assert_eq!(reader.read(16), 0x0102);
        assert_eq!(reader.bytes_taken(), 3);
        for expected in 3..32u64 {
            assert_eq!(reader.read(8), expected);
        }
        assert_eq!(reader.bytes_taken(), 32);
    }
}
