//! The prefix codes, as tables read by the next few bits: a first table
//! whose entries are a value or the place of a second table for the codes
//! too long for it. Built from `tables`, where a code is the list of its
//! symbols and lengths in the order of their codewords.

use super::tables::{self, LENGTH_BITS};
use crate::io::aac::huffman::Table as ScaleTable;
use crate::io::mp3::bits::BitReader;

/// An entry leads to a second table when this bit is set; the place is
/// above `SHIFT` and the second table's bits below.
const LINK: u32 = 1 << 31;

/// Where an entry's value starts, above its codeword's length.
const SHIFT: u32 = 5;
const LENGTH: u32 = (1 << SHIFT) - 1;

/// The bits the first table is read by.
const FIRST_BITS: u32 = 10;

/// One prefix code.
pub struct Book {
    entries: Vec<u32>,
}

impl Book {
    /// The code of `words` (a symbol above `LENGTH_BITS` of length, in the
    /// order of their codewords), each symbol standing for what `value`
    /// says: under 26 bits of it.
    fn new(words: &[u16], value: impl Fn(u16) -> u32) -> Book {
        let mut entries = vec![0u32; 1 << FIRST_BITS];
        let length_of = |word: u16| u32::from(word) & ((1 << LENGTH_BITS) - 1);
        // The codeword that starts next, in the top bits.
        let mut code = 0u64;
        let codeword = |code: u64, length: u32| (code >> (32 - length)) as usize;
        let mut longest = vec![0u32; 1 << FIRST_BITS];
        for word in words {
            let length = length_of(*word);
            if length > FIRST_BITS
                && let Some(longest) = longest.get_mut(codeword(code, FIRST_BITS))
            {
                *longest = (*longest).max(length - FIRST_BITS);
            }
            code += 1 << (32 - length);
        }
        for (prefix, bits) in longest.iter().enumerate() {
            if *bits > 0 {
                entries[prefix] = LINK | (entries.len() as u32) << SHIFT | bits;
                entries.resize(entries.len() + (1 << bits), 0);
            }
        }
        code = 0;
        for word in words {
            let length = length_of(*word);
            let stands = value(word >> LENGTH_BITS) << SHIFT;
            let (start, spare, entry) = if length <= FIRST_BITS {
                let start = codeword(code, FIRST_BITS);
                (start, FIRST_BITS - length, stands | length)
            } else {
                let link = entries[codeword(code, FIRST_BITS)];
                let second = link & LENGTH;
                let tail = codeword(code, FIRST_BITS + second) & ((1 << second) - 1);
                let start = ((link & !LINK) >> SHIFT) as usize + tail;
                let rest = length - FIRST_BITS;
                (start, second - rest, stands | rest)
            };
            for slot in entries.iter_mut().skip(start).take(1 << spare) {
                *slot = entry;
            }
            code += 1 << (32 - length);
        }
        Book { entries }
    }

    /// The value whose codeword starts `window` (the bits ahead, the next
    /// one on top), and the codeword's length. The codes are complete:
    /// every run of bits starts with one.
    #[inline]
    pub fn find(&self, window: u64) -> (u32, u32) {
        let index = (window >> (64 - FIRST_BITS)) as usize;
        let entry = self.entries.get(index).copied().unwrap_or(0);
        if entry & LINK == 0 {
            return (entry >> SHIFT, entry & LENGTH);
        }
        let second = entry & LENGTH;
        let rest = (window << FIRST_BITS) >> (64 - second);
        let index = ((entry & !LINK) >> SHIFT) as usize + rest as usize;
        let entry = self.entries.get(index).copied().unwrap_or(0);
        (entry >> SHIFT, FIRST_BITS + (entry & LENGTH))
    }

    #[inline]
    pub fn read(&self, reader: &mut BitReader<'_>) -> u32 {
        let (value, length) = self.find(reader.window());
        reader.skip(length as usize);
        value
    }
}

/// A coefficient code's value: a level above `RUN_BITS` of the zeros
/// before it, or, with no level, one of the two below.
pub const RUN_BITS: u32 = 10;
/// The level and the run follow as plain numbers.
pub const ESCAPE: u32 = 0;
/// No more coefficients in the block.
pub const END: u32 = 1;

fn coefficients(words: &[u16], runs: &[u16]) -> Book {
    // Symbols count through the runs of level 1, then of level 2, ...
    let mut values = vec![ESCAPE, END];
    for (index, runs) in runs.iter().enumerate() {
        let level = index as u32 + 1;
        values.extend((0..u32::from(*runs)).map(|run| level << RUN_BITS | run));
    }
    Book::new(words, |symbol| {
        values.get(usize::from(symbol)).copied().unwrap_or(END)
    })
}

/// The codes one stream is written in.
pub struct Books {
    /// The coefficients', of the first channel and of a side channel.
    pub coefficients: [Book; 2],
    /// The change of a noise band's gain, plus 18.
    pub noise_gains: Book,
    /// The change of a scale factor, plus 60: AAC's own code.
    pub scale_factors: ScaleTable,
}

impl Books {
    pub fn new(pair: usize) -> Books {
        use tables::*;
        let coefficients = match pair {
            0 => [
                coefficients(&COEFFICIENTS_0, &RUNS_0),
                coefficients(&COEFFICIENTS_1, &RUNS_1),
            ],
            1 => [
                coefficients(&COEFFICIENTS_2, &RUNS_2),
                coefficients(&COEFFICIENTS_3, &RUNS_3),
            ],
            _ => [
                coefficients(&COEFFICIENTS_4, &RUNS_4),
                coefficients(&COEFFICIENTS_5, &RUNS_5),
            ],
        };
        Books {
            coefficients,
            noise_gains: Book::new(&NOISE_GAINS, u32::from),
            scale_factors: ScaleTable::scalefactors(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_codeword_is_read_back() {
        let codes: [&[u16]; 7] = [
            &tables::COEFFICIENTS_0,
            &tables::COEFFICIENTS_1,
            &tables::COEFFICIENTS_2,
            &tables::COEFFICIENTS_3,
            &tables::COEFFICIENTS_4,
            &tables::COEFFICIENTS_5,
            &tables::NOISE_GAINS,
        ];
        for words in codes {
            let book = Book::new(words, u32::from);
            let mut code = 0u64;
            for word in words {
                let length = u32::from(word & 31);
                let window = code << 32;
                // Whatever follows the codeword.
                for after in [0, u64::MAX >> length] {
                    assert_eq!(
                        book.find(window | after),
                        (u32::from(word >> LENGTH_BITS), length)
                    );
                }
                code += 1 << (32 - length);
            }
            assert_eq!(code, 1 << 32);
        }
    }

    #[test]
    fn a_symbol_is_a_level_and_a_run() {
        let book = coefficients(&tables::COEFFICIENTS_5, &tables::RUNS_5);
        let mut seen = std::collections::BTreeSet::new();
        for index in 0..1u64 << 20 {
            seen.insert(book.find(index << 44).0);
        }
        assert_eq!(seen.len(), 435);
        assert!(seen.contains(&(1 << RUN_BITS)));
        assert!(seen.contains(&(40 << RUN_BITS)));
    }
}
