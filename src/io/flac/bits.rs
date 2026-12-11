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

/// Adds a code of `length` bits (at most 56, whose bits above its
/// lowest 32 are zero) under the `held` bits (fewer than 8) at the top
/// of `word`, stores the word at `buffer[at..]` and moves `at` past its
/// whole bytes. False, with nothing changed, when the buffer has no
/// room for the word.
#[inline(always)]
fn put(
    buffer: &mut [u8],
    at: &mut usize,
    word: &mut u64,
    held: &mut u32,
    code: u64,
    length: u32,
) -> bool {
    let Some(slot) = buffer.get_mut(*at..*at + 8) else {
        return false;
    };
    *held += length;
    *word |= code << (64 - *held);
    slot.copy_from_slice(&word.to_be_bytes());
    let whole = *held >> 3;
    *at += whole as usize;
    *word <<= whole * 8;
    *held &= 7;
    true
}

impl BitWriter {
    /// A writer with room for `bytes` bytes before its buffer grows.
    pub fn with_room(bytes: usize) -> BitWriter {
        BitWriter {
            bytes: Vec::with_capacity(bytes),
            pending: 0,
            count: 0,
        }
    }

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

    /// Writes a residual's partitions: before each its parameter in
    /// `parameter_bits` bits, then its folded values as Rice codes, the
    /// same bits `write_rice` writes for each. Partition `index` holds
    /// the values up to `(index + 1) * size - order`. `expected` is
    /// about the bits to come, to size the buffer once.
    ///
    /// The encoder's hot loop. The bits gather at the top of a word
    /// that is stored whole after every pair of codes, and how far the
    /// output moves is counted, not branched on; the quotients are
    /// taken a run at a time beforehand, in vector lanes.
    pub fn write_partitions(
        &mut self,
        folded: &[u32],
        parameters: &[u8],
        parameter_bits: u32,
        size: usize,
        order: usize,
        expected: u64,
    ) {
        /// Values whose quotients are taken at once.
        const RUN: usize = 256;
        /// The longest code that fits the word with the bits of a
        /// byte not yet whole.
        const LONGEST: u32 = 56;
        let room = (expected / 8) as usize + 16;
        let (mut at, mut word, mut held) = self.open(room);
        let mut quotients = [0u32; RUN];
        let mut start = 0;
        for (partition, parameter) in parameters.iter().enumerate() {
            let end = ((partition + 1) * size)
                .saturating_sub(order)
                .clamp(start, folded.len());
            let parameter = u32::from(*parameter).min(31);
            let buffer = self.bytes.as_mut_slice();
            if !put(
                buffer,
                &mut at,
                &mut word,
                &mut held,
                u64::from(parameter),
                parameter_bits,
            ) {
                self.close(at, word, held);
                self.write(parameter, parameter_bits);
                (at, word, held) = self.open(room);
            }
            let stop = 1u32 << parameter;
            let mask = stop - 1;
            let stop_bits = parameter + 1;
            // A quotient this long at most leaves a pair of codes
            // within the longest; none does past parameter 27.
            let limit = (LONGEST / 2).checked_sub(stop_bits);
            for values in folded[start..end].chunks(RUN) {
                let quotients = &mut quotients[..values.len()];
                for (quotient, value) in quotients.iter_mut().zip(values) {
                    *quotient = value >> parameter;
                }
                let mut done = 0;
                loop {
                    let buffer = self.bytes.as_mut_slice();
                    if let Some(limit) = limit {
                        let pairs = values[done..].chunks_exact(2);
                        let quotient_pairs = quotients[done..].chunks_exact(2);
                        for (pair, quotient) in pairs.zip(quotient_pairs) {
                            if quotient[0] > limit || quotient[1] > limit {
                                break;
                            }
                            let second_bits = quotient[1] + stop_bits;
                            let first = u64::from(stop | (pair[0] & mask));
                            let second = u64::from(stop | (pair[1] & mask));
                            let code = (first << second_bits) | second;
                            let length = quotient[0] + stop_bits + second_bits;
                            if !put(buffer, &mut at, &mut word, &mut held, code, length) {
                                break;
                            }
                            done += 2;
                        }
                    }
                    let Some(value) = values.get(done) else {
                        break;
                    };
                    // The odd one out, a long quotient, or a full
                    // buffer: one code alone, or through the writer
                    // itself, which grows the buffer.
                    let quotient = quotients[done];
                    let code = u64::from(stop | (value & mask));
                    let alone = quotient <= LONGEST - stop_bits
                        && put(
                            buffer,
                            &mut at,
                            &mut word,
                            &mut held,
                            code,
                            quotient + stop_bits,
                        );
                    if !alone {
                        self.close(at, word, held);
                        self.write_rice(*value, parameter);
                        (at, word, held) = self.open(room);
                    }
                    done += 1;
                }
            }
            start = end;
        }
        self.close(at, word, held);
    }

    /// Starts a run: makes `room` bytes of space after what is written
    /// and gives where the next byte goes, the bits of a byte not yet
    /// whole at the top of a word, and how many they are.
    fn open(&mut self, room: usize) -> (usize, u64, u32) {
        while self.count >= 8 {
            self.count -= 8;
            self.bytes.push((self.pending >> self.count) as u8);
        }
        let at = self.bytes.len();
        self.bytes.resize(at + room, 0);
        let held = self.count;
        let word = if held == 0 {
            0
        } else {
            self.pending << (64 - held)
        };
        (at, word, held)
    }

    /// Ends a run: the writer is as if every bit had gone through
    /// `write`.
    fn close(&mut self, at: usize, word: u64, held: u32) {
        self.bytes.truncate(at);
        self.pending = if held == 0 { 0 } else { word >> (64 - held) };
        self.count = held;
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

    /// The partitions are written as one `write` a parameter and one
    /// `write_rice` a value write them, whatever was pending before
    /// and however long the codes.
    #[test]
    fn partitions_are_the_codes_one_at_a_time() {
        let mut state = 99u32;
        let mut values = Vec::new();
        for index in 0..4096u32 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let wide = if index % 97 == 0 { 26 } else { 9 };
            values.push((state >> 4) % (1 << wide));
        }
        for (index, value) in [0, 1 << 22, 1, (1 << 22) - 1, 0].into_iter().enumerate() {
            values[1000 + index] = value;
        }
        for parameter in [0u8, 1, 4, 7, 14, 15, 27, 28, 30] {
            for lead in [0u32, 1, 7, 8, 13, 31] {
                for (order, partitions, expected) in [(0usize, 1usize, 0u64), (3, 8, 1 << 20)] {
                    let folded = &values[..values.len() - order];
                    let size = values.len() / partitions;
                    let parameters: Vec<u8> = (0..partitions)
                        .map(|index| if index % 2 == 0 { parameter } else { 9 })
                        .collect();
                    let mut plain = BitWriter::default();
                    let mut run = BitWriter::default();
                    plain.write(0x5A5A_5A5A, lead);
                    run.write(0x5A5A_5A5A, lead);
                    let mut start = 0;
                    for (index, parameter) in parameters.iter().enumerate() {
                        let end = (index + 1) * size - order;
                        plain.write(u32::from(*parameter), 5);
                        for value in &folded[start..end] {
                            plain.write_rice(*value, u32::from(*parameter));
                        }
                        start = end;
                    }
                    run.write_partitions(folded, &parameters, 5, size, order, expected);
                    plain.write(0b101, 3);
                    run.write(0b101, 3);
                    plain.align();
                    run.align();
                    assert!(plain.bytes == run.bytes, "{parameter} {lead} {order}");
                }
            }
        }
    }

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
