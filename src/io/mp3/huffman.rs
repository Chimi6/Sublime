//! The Huffman codes as tables a decoder looks bits up in, built once
//! from the codes the encoder writes (`codes.rs`).

use std::sync::OnceLock;

use super::codes;
use super::tables::QUAD_A;

/// The bits the first lookup takes.
pub const ROOT: u32 = 9;

/// Set in an entry that ends a code: its length is in bits 8 to 12, the
/// pair of values in the low eight, and in bits 16 to 20 the length with
/// a bit for each value other than zero (its sign), which is what the
/// pair takes when neither value escapes. Otherwise the entry points at a
/// second table: its index bits in bits 16 and up, its place in the low
/// sixteen.
pub const LEAF: u32 = 1 << 31;

/// The code of one big-values table, as the encoder holds it.
pub struct Code {
    /// Values run from 0 to `side - 1`.
    pub side: usize,
    /// `code << 8 | length` for the pair `first * side + second`.
    pub words: &'static [u32],
}

/// The code table number `table` uses (0 to 31); none for the tables
/// that hold only zeros or do not exist.
pub fn code(table: usize) -> Option<Code> {
    let (side, words): (usize, &'static [u32]) = match table {
        1 => (2, &codes::CODES_1),
        2 => (3, &codes::CODES_2),
        3 => (3, &codes::CODES_3),
        5 => (4, &codes::CODES_5),
        6 => (4, &codes::CODES_6),
        7 => (6, &codes::CODES_7),
        8 => (6, &codes::CODES_8),
        9 => (6, &codes::CODES_9),
        10 => (8, &codes::CODES_10),
        11 => (8, &codes::CODES_11),
        12 => (8, &codes::CODES_12),
        13 => (16, &codes::CODES_13),
        15 => (16, &codes::CODES_15),
        16..=23 => (16, &codes::CODES_16),
        24..=31 => (16, &codes::CODES_24),
        _ => return None,
    };
    Some(Code { side, words })
}

/// One code's lookup tables.
#[derive(Default)]
pub struct Book {
    pub entries: Vec<u32>,
}

impl Book {
    fn build(code: &Code) -> Book {
        let root_size = 1usize << ROOT;
        let mut entries = vec![0u32; root_size];
        // The longest tail under each prefix of ROOT bits.
        let mut tails = vec![0u32; root_size];
        for word in code.words {
            let length = word & 0xFF;
            if length > ROOT {
                let prefix = ((word >> 8) >> (length - ROOT)) as usize;
                tails[prefix] = tails[prefix].max(length - ROOT);
            }
        }
        for (prefix, tail) in tails.iter().enumerate() {
            if *tail > 0 {
                entries[prefix] = (*tail << 16) | entries.len() as u32;
                let grown = entries.len() + (1usize << *tail);
                entries.resize(grown, 0);
            }
        }
        for (pair, word) in code.words.iter().enumerate() {
            let length = word & 0xFF;
            let bits = word >> 8;
            let first = (pair / code.side) as u32;
            let second = (pair % code.side) as u32;
            let signs = u32::from(first != 0) + u32::from(second != 0);
            let whole = (length + signs) << 16;
            let leaf = LEAF | whole | (length << 8) | (first << 4) | second;
            if length <= ROOT {
                let start = (bits << (ROOT - length)) as usize;
                let span = 1usize << (ROOT - length);
                entries[start..start + span].fill(leaf);
                continue;
            }
            let link = entries[(bits >> (length - ROOT)) as usize];
            let width = link >> 16;
            let place = (link & 0xFFFF) as usize;
            let tail = length - ROOT;
            let low = bits & ((1 << tail) - 1);
            let start = place + (low << (width - tail)) as usize;
            let span = 1usize << (width - tail);
            entries[start..start + span].fill(leaf);
        }
        Book { entries }
    }
}

/// Where table `table`'s book is: tables 16 to 23 share one code and 24
/// to 31 another, differing only in their escape bits.
#[inline]
pub fn slot(table: usize) -> usize {
    match table {
        16..=23 => 16,
        24..=31 => 24,
        other => other,
    }
}

pub struct Books {
    /// By `slot`; empty for a table without a code.
    pub books: Vec<Book>,
    /// Quadruple table A by the next six bits: the length in the high
    /// nibble, `v w x y` in the low.
    pub quads: [u8; 64],
    /// `n` to the power 4/3, for every value a code and its escape can
    /// spell.
    pub powers: Vec<f32>,
}

/// The largest value: 15 and thirteen escape bits.
pub const MAX_VALUE: usize = 15 + 8191;

/// The cube root by Newton's method: the same bits on every machine,
/// which a library's `cbrt` does not promise.
fn cube_root(value: f64) -> f64 {
    if value == 0.0 {
        return 0.0;
    }
    let mut guess = value.max(1.0);
    for _ in 0..64 {
        let next = (2.0 * guess + value / (guess * guess)) / 3.0;
        // Where it stands still it would stay: the same bits as all 64.
        if next == guess {
            break;
        }
        guess = next;
    }
    guess
}

pub fn books() -> &'static Books {
    static BOOKS: OnceLock<Books> = OnceLock::new();
    BOOKS.get_or_init(|| {
        let books = (0..32usize)
            .map(|table| match code(table) {
                Some(code) if slot(table) == table => Book::build(&code),
                _ => Book::default(),
            })
            .collect();
        let mut quads = [0u8; 64];
        for (values, (bits, length)) in QUAD_A.iter().enumerate() {
            let start = usize::from(*bits) << (6 - length);
            let span = 1usize << (6 - length);
            quads[start..start + span].fill((length << 4) | values as u8);
        }
        let powers = (0..=MAX_VALUE)
            .map(|value| {
                let value = value as f64;
                (value * cube_root(value)) as f32
            })
            .collect();
        Books {
            books,
            quads,
            powers,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every code of every table is found again by the lookup.
    #[test]
    fn every_code_decodes_to_its_pair() {
        let all = books();
        for table in 1..32usize {
            let Some(code) = code(table) else {
                assert!(all.books[table].entries.is_empty());
                continue;
            };
            let book = &all.books[slot(table)];
            for (pair, word) in code.words.iter().enumerate() {
                let length = word & 0xFF;
                let window = u64::from(word >> 8) << (64 - length);
                let mut entry = book.entries[(window >> (64 - ROOT)) as usize];
                if entry & LEAF == 0 {
                    let width = entry >> 16;
                    let index = ((window << ROOT) >> (64 - width)) as usize;
                    entry = book.entries[(entry & 0xFFFF) as usize + index];
                }
                assert_ne!(entry & LEAF, 0);
                assert_eq!((entry >> 8) & 31, length, "table {table} pair {pair}");
                let found = ((entry >> 4) & 15) as usize * code.side + (entry & 15) as usize;
                assert_eq!(found, pair, "table {table}");
            }
        }
    }

    #[test]
    fn the_quadruple_code_is_complete_and_the_powers_exact() {
        let all = books();
        assert!(all.quads.iter().all(|entry| entry >> 4 != 0));
        assert_eq!(all.powers[8], 16.0);
        assert_eq!(all.powers[27], 81.0);
        assert_eq!(all.powers[1000], 10000.0);
        assert_eq!(all.powers.len(), 8207);
    }
}
