//! The boolean entropy encoder of VP8 (RFC 6386, section 7).

/// Writes bits under probabilities; the counterpart of `BoolDecoder`.
/// `range` is the interval's width less one; `low` its lower end, of which
/// `count` bits have moved past the eight that `range` is compared with.
pub(super) struct BoolEncoder {
    out: Vec<u8>,
    low: u64,
    range: u32,
    count: u32,
}

impl BoolEncoder {
    pub(super) fn with_capacity(bytes: usize) -> BoolEncoder {
        BoolEncoder {
            out: Vec::with_capacity(bytes),
            low: 0,
            range: 254,
            count: 0,
        }
    }

    /// Writes `bit`, which is false with a probability of
    /// `probability / 256`.
    #[inline(always)]
    pub(super) fn put(&mut self, bit: bool, probability: u8) {
        let split = (self.range * u32::from(probability)) >> 8;
        let width = if bit { self.range - split } else { split + 1 };
        if bit {
            self.low += u64::from(split) + 1;
        }
        let shift = width.leading_zeros() - 24;
        self.range = (width << shift) - 1;
        self.low <<= shift;
        self.count += shift;
        if self.count >= 32 {
            self.flush();
        }
    }

    #[inline(never)]
    fn flush(&mut self) {
        let left = self.count - 32 + 8;
        let ready = self.low >> left;
        self.carry(ready >> 32 != 0);
        self.out.extend_from_slice(&(ready as u32).to_be_bytes());
        self.low &= (1 << left) - 1;
        self.count -= 32;
    }

    pub(super) fn put_flag(&mut self, bit: bool) {
        self.put(bit, 128);
    }

    /// The low `length` bits of `value`, the highest first.
    pub(super) fn put_value(&mut self, value: u32, length: u32) {
        for position in (0..length).rev() {
            self.put_flag((value >> position) & 1 != 0);
        }
    }

    /// A magnitude of `length` bits and its sign.
    pub(super) fn put_signed(&mut self, value: i32, length: u32) {
        self.put_value(value.unsigned_abs(), length);
        self.put_flag(value < 0);
    }

    /// A flag for whether `value` is there, and it if it is not zero.
    pub(super) fn put_optional_signed(&mut self, value: i32, length: u32) {
        self.put_flag(value != 0);
        if value != 0 {
            self.put_signed(value, length);
        }
    }

    /// Adds what ran over the end of the bits held to what is written.
    #[inline(always)]
    fn carry(&mut self, is_over: bool) {
        if is_over {
            for byte in self.out.iter_mut().rev() {
                *byte = byte.wrapping_add(1);
                if *byte != 0 {
                    break;
                }
            }
        }
    }

    /// Every byte a decoder looks at: it takes a file that ends before what
    /// it reads ahead for one cut short.
    pub(super) fn finish(mut self) -> Vec<u8> {
        let length = self.count + 8;
        let bytes = length.div_ceil(8);
        let ready = self.low << (bytes * 8 - length);
        self.carry(ready >> (bytes * 8) != 0);
        for index in (0..bytes).rev() {
            self.out.push((ready >> (index * 8)) as u8);
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::BoolEncoder;
    use crate::io::webp::lossy::BoolDecoder;

    #[test]
    fn a_decoder_reads_what_was_written() {
        for seed in 1..200u32 {
            let mut state = seed.wrapping_mul(0x9e37_79b9);
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state
            };
            let bits: Vec<(bool, u8)> = (0..seed * 7)
                .map(|_| {
                    let probability = (next() % 256) as u8;
                    // Mostly what is likely, so that carries run far.
                    let bit = next() % 300 >= u32::from(probability);
                    (bit, probability)
                })
                .collect();
            let mut encoder = BoolEncoder::with_capacity(16);
            for (bit, probability) in &bits {
                encoder.put(*bit, *probability);
            }
            let bytes = encoder.finish();
            let mut decoder = BoolDecoder::new(&bytes);
            for (index, (bit, probability)) in bits.iter().enumerate() {
                assert_eq!(decoder.bit(*probability), *bit, "bit {index} of {seed}");
            }
        }
    }
}
