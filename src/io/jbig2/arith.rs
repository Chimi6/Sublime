//! The MQ arithmetic decoder (T.88 annex E, which JPEG 2000 shares) and
//! the integers coded with it (annex A).

/// Each state: the estimate, the next state for the more and the less
/// likely symbol, and whether the less likely takes over.
#[rustfmt::skip]
const STATES: [(u32, u8, u8, bool); 47] = [
    (0x5601, 1, 1, true), (0x3401, 2, 6, false), (0x1801, 3, 9, false), (0x0AC1, 4, 12, false),
    (0x0521, 5, 29, false), (0x0221, 38, 33, false), (0x5601, 7, 6, true), (0x5401, 8, 14, false),
    (0x4801, 9, 14, false), (0x3801, 10, 14, false), (0x3001, 11, 17, false), (0x2401, 12, 18, false),
    (0x1C01, 13, 20, false), (0x1601, 29, 21, false), (0x5601, 15, 14, true), (0x5401, 16, 14, false),
    (0x5101, 17, 15, false), (0x4801, 18, 16, false), (0x3801, 19, 17, false), (0x3401, 20, 18, false),
    (0x3001, 21, 19, false), (0x2801, 22, 19, false), (0x2401, 23, 20, false), (0x2201, 24, 21, false),
    (0x1C01, 25, 22, false), (0x1801, 26, 23, false), (0x1601, 27, 24, false), (0x1401, 28, 25, false),
    (0x1201, 29, 26, false), (0x1101, 30, 27, false), (0x0AC1, 31, 28, false), (0x09C1, 32, 29, false),
    (0x08A1, 33, 30, false), (0x0521, 34, 31, false), (0x0441, 35, 32, false), (0x02A1, 36, 33, false),
    (0x0221, 37, 34, false), (0x0141, 38, 35, false), (0x0111, 39, 36, false), (0x0085, 40, 37, false),
    (0x0049, 41, 38, false), (0x0025, 42, 39, false), (0x0015, 43, 40, false), (0x0009, 44, 41, false),
    (0x0005, 45, 42, false), (0x0001, 45, 43, false), (0x5601, 46, 46, false),
];

/// A context: its state, and its more likely symbol in the lowest bit.
pub type Context = u8;

/// A context in `state` whose more likely symbol is 0.
pub const fn context(state: u8) -> Context {
    state << 1
}

pub struct Arithmetic<'a> {
    data: &'a [u8],
    at: usize,
    code: u32,
    range: u32,
    count: i32,
}

impl<'a> Arithmetic<'a> {
    pub fn new(data: &'a [u8]) -> Arithmetic<'a> {
        let first = data.first().copied().unwrap_or(0xFF);
        let mut decoder = Arithmetic {
            data,
            at: 0,
            code: u32::from(first) << 16,
            range: 0x8000,
            count: 0,
        };
        decoder.byte_in();
        decoder.code <<= 7;
        decoder.count -= 7;
        decoder
    }

    fn byte(&self, at: usize) -> u32 {
        u32::from(self.data.get(at).copied().unwrap_or(0xFF))
    }

    fn byte_in(&mut self) {
        if self.byte(self.at) == 0xFF {
            let next = self.byte(self.at + 1);
            if next > 0x8F {
                self.code += 0xFF00;
                self.count = 8;
            } else {
                self.at += 1;
                self.code += next << 9;
                self.count = 7;
            }
        } else {
            self.at += 1;
            self.code += self.byte(self.at) << 8;
            self.count = 8;
        }
    }

    #[inline]
    pub fn bit(&mut self, context: &mut Context) -> u8 {
        let (estimate, if_more, if_less, switches) = STATES[usize::from(*context >> 1)];
        let more = *context & 1;
        self.range -= estimate;
        let bit;
        if (self.code >> 16) < estimate {
            // The less likely part, unless the parts have changed places.
            if self.range < estimate {
                bit = more;
                *context = if_more << 1 | more;
            } else {
                bit = 1 - more;
                *context = if_less << 1 | if switches { bit } else { more };
            }
            self.range = estimate;
        } else {
            self.code -= estimate << 16;
            if self.range & 0x8000 != 0 {
                return more;
            }
            if self.range < estimate {
                bit = 1 - more;
                *context = if_less << 1 | if switches { bit } else { more };
            } else {
                bit = more;
                *context = if_more << 1 | more;
            }
        }
        loop {
            if self.count == 0 {
                self.byte_in();
            }
            self.range <<= 1;
            self.code <<= 1;
            self.count -= 1;
            if self.range & 0x8000 != 0 {
                break;
            }
        }
        bit
    }

    /// Whether the data was read well past its end: nothing real is left.
    pub fn is_spent(&self) -> bool {
        self.at > self.data.len() + 8
    }
}

/// The contexts one kind of integer is coded in.
pub struct Integers(Vec<Context>);

impl Default for Integers {
    fn default() -> Integers {
        Integers(vec![0; 512])
    }
}

impl Integers {
    /// The next integer; `None` for the out-of-band mark.
    pub fn next(&mut self, decoder: &mut Arithmetic<'_>) -> Option<i32> {
        let mut before = 1usize;
        let mut bit = |contexts: &mut [Context]| {
            let bit = decoder.bit(&mut contexts[before]);
            before = if before < 256 {
                before << 1 | usize::from(bit)
            } else {
                ((before << 1 | usize::from(bit)) & 511) | 256
            };
            u32::from(bit)
        };
        let contexts = &mut self.0;
        let is_negative = bit(contexts) == 1;
        const RANGES: [(u32, u32); 6] = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436)];
        let mut range = 0;
        while range < 5 && bit(contexts) == 1 {
            range += 1;
        }
        let (bits, first) = RANGES[range];
        let mut value = 0u32;
        for _ in 0..bits {
            value = value << 1 | bit(contexts);
        }
        let value = value.wrapping_add(first) as i32;
        match (is_negative, value) {
            (true, 0) => None,
            (true, value) => Some(value.wrapping_neg()),
            (false, value) => Some(value),
        }
    }
}

/// A symbol's number, `length` bits in contexts of their own.
pub fn symbol_id(decoder: &mut Arithmetic<'_>, contexts: &mut [Context], length: u32) -> usize {
    let mut before = 1usize;
    for _ in 0..length {
        let bit = decoder.bit(&mut contexts[before]);
        before = before << 1 | usize::from(bit);
    }
    before - (1 << length)
}
