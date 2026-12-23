//! Huffman decoding by table: a first table indexed by the next few
//! bits, whose entries are either a symbol or the place of a second
//! table for the codes longer than that. Built once from the standard's
//! lists of codes and lengths.

use std::sync::OnceLock;

use super::tables;
use crate::io::mp3::bits::BitReader;

/// An entry marks a second table when this bit is set.
const LINK: u32 = 1 << 31;

/// One code's decoding table. An entry holds a length in its low eight
/// bits (zero where no code leads) and a value in the sixteen above.
pub struct Table {
    entries: Vec<u32>,
    first_bits: u32,
}

impl Table {
    /// Builds the table of `codes`, each a code (its bits right-aligned),
    /// its length (1 to 32 less `first_bits`' reach: at most 24) and the
    /// value it stands for. Codes of length zero are left out.
    pub fn build(codes: &[(u32, u8, u16)], first_bits: u32) -> Table {
        let first_size = 1usize << first_bits;
        let mut entries = vec![0u32; first_size];
        // The longest code under each prefix of the first table.
        let mut longest = vec![0u8; first_size];
        for (code, length, _) in codes {
            let length = u32::from(*length);
            if length > first_bits {
                let prefix = (code >> (length - first_bits)) as usize;
                if let Some(slot) = longest.get_mut(prefix) {
                    *slot = (*slot).max((length - first_bits) as u8);
                }
            }
        }
        for (prefix, bits) in longest.iter().enumerate() {
            if *bits > 0 {
                let offset = entries.len() as u32;
                entries[prefix] = LINK | (offset << 8) | u32::from(*bits);
                entries.resize(entries.len() + (1usize << bits), 0);
            }
        }
        for (code, length, value) in codes {
            let length = u32::from(*length);
            if length == 0 {
                continue;
            }
            let entry = (u32::from(*value) << 8) | length;
            if length <= first_bits {
                let spare = first_bits - length;
                let start = (code << spare) as usize;
                for slot in entries.iter_mut().skip(start).take(1 << spare) {
                    *slot = entry;
                }
                continue;
            }
            let rest = length - first_bits;
            let prefix = (code >> rest) as usize;
            let Some(link) = entries.get(prefix).copied() else {
                continue;
            };
            let sub_bits = link & 0xFF;
            let offset = ((link & !LINK) >> 8) as usize;
            let spare = sub_bits - rest;
            let tail = code & ((1 << rest) - 1);
            let start = offset + ((tail << spare) as usize);
            let entry = (u32::from(*value) << 8) | rest;
            for slot in entries.iter_mut().skip(start).take(1 << spare) {
                *slot = entry;
            }
        }
        Table {
            entries,
            first_bits,
        }
    }

    /// The code of the scale factor differences, plus 60: Windows Media
    /// Audio's too.
    pub fn scalefactors() -> Table {
        let codes: Vec<(u32, u8, u16)> = tables::SCALEFACTOR_CODES
            .iter()
            .zip(&tables::SCALEFACTOR_BITS)
            .enumerate()
            .map(|(index, (code, bits))| (*code, *bits, index as u16))
            .collect();
        Table::build(&codes, 9)
    }

    /// Reads one symbol. None where the bits are no code.
    #[inline]
    pub fn read(&self, reader: &mut BitReader<'_>) -> Option<u32> {
        let window = reader.window();
        let index = (window >> (64 - self.first_bits)) as usize;
        let mut entry = self.entries.get(index).copied().unwrap_or(0);
        let mut used = 0;
        if entry & LINK != 0 {
            let sub_bits = entry & 0xFF;
            let offset = ((entry & !LINK) >> 8) as usize;
            let rest = window << self.first_bits;
            let index = offset + (rest >> (64 - sub_bits)) as usize;
            entry = self.entries.get(index).copied().unwrap_or(0);
            used = self.first_bits;
        }
        let length = entry & 0xFF;
        if length == 0 {
            return None;
        }
        reader.skip((used + length) as usize);
        Some(entry >> 8)
    }
}

/// The tables of the core decoder.
pub struct Books {
    /// The scale factor differences: a symbol is the difference plus 60.
    pub scalefactor: Table,
    /// Spectral codebooks 1 to 11, at 0 to 10. A symbol is the tuple's
    /// values packed (see `pack`).
    pub spectral: Vec<Table>,
}

/// How many values a codeword of `book` carries and how they are packed
/// in a symbol: for books 1 to 4 four values of two bits each (the
/// first in the top bits; signed books store the value plus one), for
/// books 5 and 6 two of four bits (the value plus four), for 7 to 11
/// two of five bits.
fn pack(book: usize, index: usize) -> u16 {
    let value = match book {
        1..=4 => {
            let first = index / 27;
            let second = index / 9 % 3;
            let third = index / 3 % 3;
            let fourth = index % 3;
            (first << 6) | (second << 4) | (third << 2) | fourth
        }
        5 | 6 => ((index / 9) << 4) | (index % 9),
        7 | 8 => ((index / 8) << 5) | (index % 8),
        9 | 10 => ((index / 13) << 5) | (index % 13),
        _ => ((index / 17) << 5) | (index % 17),
    };
    value as u16
}

pub fn books() -> &'static Books {
    static BOOKS: OnceLock<Books> = OnceLock::new();
    BOOKS.get_or_init(|| {
        let mut spectral = Vec::with_capacity(11);
        for book in 1..=11 {
            let (codes, bits) = tables::spectral_book(book);
            let listed: Vec<(u32, u8, u16)> = codes
                .iter()
                .zip(bits)
                .enumerate()
                .map(|(index, (code, bits))| (u32::from(*code), *bits, pack(book, index)))
                .collect();
            spectral.push(Table::build(&listed, 9));
        }
        Books {
            scalefactor: Table::scalefactors(),
            spectral,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::mp3::bits::BitWriter;

    #[test]
    fn every_code_reads_back_as_its_symbol() {
        let books = books();
        for book in 1..=11 {
            let (codes, bits) = tables::spectral_book(book);
            let mut writer = BitWriter::new();
            for (code, length) in codes.iter().zip(bits) {
                writer.write(u32::from(*code), u32::from(*length));
            }
            let bytes = writer.finish();
            let mut reader = BitReader::new(&bytes);
            for index in 0..codes.len() {
                let symbol = books.spectral[book - 1].read(&mut reader);
                assert_eq!(symbol, Some(u32::from(pack(book, index))), "book {book}");
            }
        }
        let mut writer = BitWriter::new();
        for (code, length) in tables::SCALEFACTOR_CODES
            .iter()
            .zip(&tables::SCALEFACTOR_BITS)
        {
            writer.write(*code, u32::from(*length));
        }
        let bytes = writer.finish();
        let mut reader = BitReader::new(&bytes);
        for index in 0..121 {
            assert_eq!(books.scalefactor.read(&mut reader), Some(index));
        }
    }
}
