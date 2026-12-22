//! The range decoder every layer of an Opus frame reads its symbols
//! through (RFC 6716, section 4.1): arithmetic-coded symbols from the
//! front of the frame, raw bits from its back. Reading past either end
//! yields zeros, as the specification asks: a frame cut short decodes
//! to something, never to a failure.

/// Bits of the coder's state that hold a symbol.
const SYMBOL_BITS: u32 = 8;
/// The top of the range: the state has 32 bits.
const CODE_TOP: u32 = 1 << 31;
/// The range is refilled when it falls to this.
const CODE_BOTTOM: u32 = CODE_TOP >> SYMBOL_BITS;
/// Bits of the first byte that are not part of the first symbol.
const CODE_EXTRA: u32 = 7;

pub struct RangeDecoder<'a> {
    data: &'a [u8],
    /// The bytes of `data` the frame may use: less than all of it once
    /// a redundant frame has been cut from the end.
    storage: usize,
    /// Bytes taken from the front.
    offset: usize,
    /// Bytes taken from the back.
    end_offset: usize,
    /// Raw bits taken from the back and not yet handed out.
    end_window: u32,
    end_bits: u32,
    /// Bits read so far, whole: `tell` takes the range's own share off.
    total_bits: i32,
    range: u32,
    value: u32,
    /// The last byte read, part of which belongs to the next symbol.
    remainder: u32,
    /// The divisor of the last `decode`: `update` needs it again.
    scale: u32,
}

impl<'a> RangeDecoder<'a> {
    pub fn new(data: &'a [u8]) -> RangeDecoder<'a> {
        let mut decoder = RangeDecoder {
            data,
            storage: data.len(),
            offset: 0,
            end_offset: 0,
            end_window: 0,
            end_bits: 0,
            total_bits: 9,
            range: 1 << CODE_EXTRA,
            value: 0,
            remainder: 0,
            scale: 1,
        };
        decoder.remainder = decoder.read_byte();
        let top = decoder.remainder >> (SYMBOL_BITS - CODE_EXTRA);
        decoder.value = decoder.range - 1 - top;
        decoder.normalize();
        decoder
    }

    fn read_byte(&mut self) -> u32 {
        if self.offset < self.storage {
            let byte = self.data[self.offset];
            self.offset += 1;
            u32::from(byte)
        } else {
            0
        }
    }

    fn read_byte_from_end(&mut self) -> u32 {
        if self.end_offset < self.storage {
            self.end_offset += 1;
            u32::from(self.data[self.storage - self.end_offset])
        } else {
            0
        }
    }

    fn normalize(&mut self) {
        while self.range <= CODE_BOTTOM {
            self.total_bits += SYMBOL_BITS as i32;
            self.range <<= SYMBOL_BITS;
            let carried = self.remainder;
            self.remainder = self.read_byte();
            let symbol = ((carried << SYMBOL_BITS) | self.remainder) >> (SYMBOL_BITS - CODE_EXTRA);
            self.value = ((self.value << SYMBOL_BITS) + (0xFF & !symbol)) & (CODE_TOP - 1);
        }
    }

    /// The bytes the frame may use.
    pub fn storage(&self) -> usize {
        self.storage
    }

    /// Takes `bytes` off the end of the frame: raw bits are read from
    /// before them from now on.
    pub fn shrink(&mut self, bytes: usize) {
        self.storage = self.storage.saturating_sub(bytes);
    }

    /// The coder's range: after the last symbol of a frame, a check
    /// value an encoder's matches.
    pub fn range(&self) -> u32 {
        self.range
    }

    /// Counts `bits` as read without reading them.
    pub fn skip_bits(&mut self, bits: i32) {
        self.total_bits += bits;
    }

    /// Whole bits read so far, rounded up.
    pub fn tell(&self) -> i32 {
        self.total_bits - bit_length(self.range)
    }

    /// Bits read so far in eighths of a bit, rounded up.
    pub fn tell_frac(&self) -> i32 {
        let bits = self.total_bits << 3;
        let mut length = bit_length(self.range);
        let mut mantissa = self.range >> (length - 16);
        for _ in 0..3 {
            mantissa = (mantissa * mantissa) >> 15;
            let carry = mantissa >> 16;
            length = (length << 1) | carry as i32;
            mantissa >>= carry;
        }
        bits - length
    }

    /// The cumulative frequency of the next symbol, out of `total`.
    pub fn decode(&mut self, total: u32) -> u32 {
        let total = total.max(1);
        self.scale = self.range / total;
        let scaled = self.value / self.scale.max(1);
        total - (scaled + 1).min(total)
    }

    /// `decode` with a total of `1 << bits`.
    pub fn decode_bin(&mut self, bits: u32) -> u32 {
        self.scale = self.range >> bits;
        let scaled = self.value / self.scale.max(1);
        let total = 1u32 << bits;
        total - (scaled + 1).min(total)
    }

    /// Takes the symbol `decode` found: the one whose frequencies run
    /// from `low` to `high` out of `total`.
    pub fn update(&mut self, low: u32, high: u32, total: u32) {
        let below = self.scale.wrapping_mul(total.wrapping_sub(high));
        self.value = self.value.wrapping_sub(below);
        self.range = if low > 0 {
            self.scale.wrapping_mul(high.wrapping_sub(low))
        } else {
            self.range.wrapping_sub(below)
        };
        self.normalize();
    }

    /// One bit that is set with probability `1 / (1 << log_probability)`.
    pub fn bit_logp(&mut self, log_probability: u32) -> bool {
        let split = self.range >> log_probability;
        let set = self.value < split;
        if set {
            self.range = split;
        } else {
            self.value -= split;
            self.range -= split;
        }
        self.normalize();
        set
    }

    /// A symbol by its table of inverse cumulative frequencies out of
    /// `1 << total_bits`: the table falls to zero at its last entry.
    pub fn icdf(&mut self, table: &[u8], total_bits: u32) -> usize {
        let unit = self.range >> total_bits;
        let mut upper = self.range;
        let mut symbol = 0;
        let mut lower;
        loop {
            let entry = table.get(symbol).copied().unwrap_or(0);
            lower = unit * u32::from(entry);
            if self.value >= lower {
                break;
            }
            upper = lower;
            symbol += 1;
        }
        self.value -= lower;
        self.range = upper - lower;
        self.normalize();
        symbol
    }

    /// An integer below `total`, every value as likely as another.
    pub fn uint(&mut self, total: u32) -> u32 {
        let top = total.max(2) - 1;
        let bits = bit_length(top) as u32;
        if bits > SYMBOL_BITS {
            let low_bits = bits - SYMBOL_BITS;
            let high_total = (top >> low_bits) + 1;
            let high = self.decode(high_total);
            self.update(high, high + 1, high_total);
            let whole = (high << low_bits) | self.bits(low_bits);
            whole.min(top)
        } else {
            let symbol = self.decode(top + 1);
            self.update(symbol, symbol + 1, top + 1);
            symbol
        }
    }

    /// `count` raw bits (at most 25) from the back of the frame.
    pub fn bits(&mut self, count: u32) -> u32 {
        let mut window = self.end_window;
        let mut available = self.end_bits;
        if available < count {
            loop {
                window |= self.read_byte_from_end() << available;
                available += SYMBOL_BITS;
                if available > 32 - SYMBOL_BITS {
                    break;
                }
            }
        }
        let value = window & ((1u32 << count) - 1);
        self.end_window = window >> count;
        self.end_bits = available - count;
        self.total_bits += count as i32;
        value
    }
}

/// The bits needed to write `value`: zero for zero.
pub fn bit_length(value: u32) -> i32 {
    (32 - value.leading_zeros()) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_frame_reads_as_zeros() {
        let mut decoder = RangeDecoder::new(&[]);
        assert_eq!(decoder.tell(), 1);
        for _ in 0..100 {
            decoder.bit_logp(1);
            decoder.uint(1000);
            decoder.bits(7);
            decoder.icdf(&[128, 0], 8);
        }
        assert!(decoder.tell() > 0);
    }

    #[test]
    fn raw_bits_come_from_the_back() {
        let mut decoder = RangeDecoder::new(&[0x00, 0x00, 0xA5]);
        assert_eq!(decoder.bits(4), 0x5);
        assert_eq!(decoder.bits(4), 0xA);
    }

    #[test]
    fn the_fractional_count_brackets_the_whole_one() {
        let mut decoder = RangeDecoder::new(&[0x5A, 0xC3, 0x11, 0x7E, 0x00, 0x42]);
        for _ in 0..12 {
            decoder.icdf(&[200, 90, 30, 0], 8);
            let whole = decoder.tell();
            let eighths = decoder.tell_frac();
            assert!(eighths <= whole * 8);
            assert!(eighths > (whole - 1) * 8);
        }
    }
}
