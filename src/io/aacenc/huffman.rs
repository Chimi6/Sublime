//! The noiseless coding of a channel's quantised lines (ISO/IEC
//! 14496-3, 4.6.3): what each of the eleven spectral codebooks costs a
//! band, the division of a group's bands into sections that share a
//! codebook (chosen for the fewest bits in all, section headers
//! counted), and the writing of the codes, the scale factors and the
//! sections. The codes are the decoder's (`io::aac::tables`).

use std::sync::OnceLock;

use crate::io::aac::tables::{SCALEFACTOR_BITS, SCALEFACTOR_CODES, spectral_book};
use crate::io::mp3::bits::BitWriter;

/// The codebook of a band whose lines are all zero: no codes, no scale
/// factor.
pub const BOOK_ZERO: u8 = 0;
/// The largest value the escape codebook (11) codes without an escape.
const ESCAPE: u32 = 16;
/// The largest quantised magnitude a stream may hold.
pub const MAX_QUANTISED: u32 = 8191;
/// What a codebook costs a band that cannot use it.
pub const UNUSABLE: u32 = u32::MAX / 4;
/// The difference between two scale factors that a code can say.
pub const MAX_STEP: i32 = 60;

/// How a codebook reads its values: how many in a codeword, whether
/// they carry their sign in the code (or in a bit after it), the
/// largest magnitude it holds and the radix of its index.
#[derive(Clone, Copy)]
struct Shape {
    tuple: usize,
    signed: bool,
    largest: u32,
    radix: u32,
}

const SHAPES: [Shape; 12] = [
    Shape {
        tuple: 4,
        signed: true,
        largest: 0,
        radix: 1,
    },
    Shape {
        tuple: 4,
        signed: true,
        largest: 1,
        radix: 3,
    },
    Shape {
        tuple: 4,
        signed: true,
        largest: 1,
        radix: 3,
    },
    Shape {
        tuple: 4,
        signed: false,
        largest: 2,
        radix: 3,
    },
    Shape {
        tuple: 4,
        signed: false,
        largest: 2,
        radix: 3,
    },
    Shape {
        tuple: 2,
        signed: true,
        largest: 4,
        radix: 9,
    },
    Shape {
        tuple: 2,
        signed: true,
        largest: 4,
        radix: 9,
    },
    Shape {
        tuple: 2,
        signed: false,
        largest: 7,
        radix: 8,
    },
    Shape {
        tuple: 2,
        signed: false,
        largest: 7,
        radix: 8,
    },
    Shape {
        tuple: 2,
        signed: false,
        largest: 12,
        radix: 13,
    },
    Shape {
        tuple: 2,
        signed: false,
        largest: 12,
        radix: 13,
    },
    Shape {
        tuple: 2,
        signed: false,
        largest: MAX_QUANTISED,
        radix: 17,
    },
];

/// The bits of each codeword with the sign bits an unsigned codebook
/// writes after it, by codebook and index.
struct Costs {
    books: Vec<Vec<u8>>,
}

fn costs() -> &'static Costs {
    static COSTS: OnceLock<Costs> = OnceLock::new();
    COSTS.get_or_init(|| {
        let mut books = vec![Vec::new()];
        for (book, shape) in SHAPES.iter().enumerate().skip(1) {
            let shape = *shape;

            let (_, lengths) = spectral_book(book);
            let table = lengths
                .iter()
                .enumerate()
                .map(|(index, length)| {
                    let signs = if shape.signed {
                        0
                    } else {
                        let mut rest = index as u32;
                        let mut nonzero = 0;
                        for _ in 0..shape.tuple {
                            if rest % shape.radix != 0 {
                                nonzero += 1;
                            }
                            rest /= shape.radix;
                        }
                        nonzero
                    };
                    length + signs
                })
                .collect();
            books.push(table);
        }
        Costs { books }
    })
}

/// The bits an escape sequence takes for a magnitude of 16 or more.
fn escape_bits(magnitude: u32) -> u32 {
    let width = 31 - magnitude.leading_zeros();
    // `width - 4` ones, a zero, then `width` bits.
    2 * width - 3
}

/// The smallest codebook that holds magnitudes up to `largest`.
pub fn smallest_book(largest: u32) -> u8 {
    match largest {
        0 => BOOK_ZERO,
        1 => 1,
        2 => 3,
        3..=4 => 5,
        5..=7 => 7,
        8..=12 => 9,
        _ => 11,
    }
}

/// The index of a tuple of `values` in codebook `book`.
#[inline]
fn index_of(shape: &Shape, values: &[i16]) -> usize {
    let mut index = 0u32;
    for value in values {
        let digit = if shape.signed {
            (i32::from(*value) + shape.largest as i32) as u32
        } else {
            u32::from(value.unsigned_abs()).min(ESCAPE)
        };
        index = index * shape.radix + digit;
    }
    index as usize
}

/// The bits `book` codes `values` (a band's quantised lines, signed)
/// in; `UNUSABLE` when the book cannot hold them.
pub fn band_bits(book: u8, values: &[i16], largest: u32) -> u32 {
    if book == BOOK_ZERO {
        return if largest == 0 { 0 } else { UNUSABLE };
    }
    let shape = &SHAPES[usize::from(book)];
    if largest > shape.largest {
        return UNUSABLE;
    }
    let table = &costs().books[usize::from(book)];
    let mut bits = 0u32;
    if shape.tuple == 4 {
        for quad in values.chunks_exact(4) {
            bits += u32::from(table[index_of(shape, quad)]);
        }
    } else {
        for pair in values.chunks_exact(2) {
            bits += u32::from(table[index_of(shape, pair)]);
        }
        if book == 11 && largest >= ESCAPE {
            for value in values {
                let magnitude = u32::from(value.unsigned_abs());
                if magnitude >= ESCAPE {
                    bits += escape_bits(magnitude);
                }
            }
        }
    }
    bits
}

/// What every codebook costs one band: `UNUSABLE` for those that cannot
/// hold it. With `thorough` off only the two smallest that can (and the
/// zero book) are costed, the rest left unusable.
pub fn band_costs(values: &[i16], thorough: bool) -> [u32; 12] {
    let largest = values
        .iter()
        .map(|value| u32::from(value.unsigned_abs()))
        .max()
        .unwrap_or(0);
    let mut costs = [UNUSABLE; 12];
    let first = smallest_book(largest);
    if first == BOOK_ZERO {
        costs[0] = 0;
        // A zero band may still join a neighbour's section.
        if thorough {
            for book in 1..12u8 {
                costs[usize::from(book)] = band_bits(book, values, 0);
            }
        }
        return costs;
    }
    let last = if thorough { 11 } else { (first + 1).min(11) };
    for book in first..=last {
        costs[usize::from(book)] = band_bits(book, values, largest);
    }
    costs
}

/// The bits a section's length takes in a window of `short` blocks.
fn length_bits(length: usize, short: bool) -> u32 {
    let (bits, escape) = if short { (3, 7) } else { (5, 31) };
    (length / escape + 1) as u32 * bits
}

/// Chooses each band's codebook for the fewest bits, the sections'
/// headers counted: `costs` are each band's (`band_costs`), with
/// `extra` added to each band coded with a book other than zero (its
/// scale factor). Fills `books` and gives the bits of the sections and
/// the codes.
pub fn choose_books(costs: &[[u32; 12]], extra: u32, short: bool, books: &mut [u8]) -> u32 {
    let bands = costs.len();
    if bands == 0 {
        return 0;
    }
    let header = 4 + if short { 3 } else { 5 };
    // The best total up to each band ending in each book, and where
    // each came from.
    let mut best = [[UNUSABLE; 12]; 64];
    let mut from = [[0u8; 12]; 64];
    if bands > best.len() {
        return UNUSABLE;
    }
    for band in 0..bands {
        let (mut cheapest, mut cheapest_book) = (UNUSABLE, 0u8);
        if band > 0 {
            for (book, total) in best[band - 1].iter().enumerate() {
                if *total < cheapest {
                    cheapest = *total;
                    cheapest_book = book as u8;
                }
            }
        }
        for book in 0..12 {
            let own = costs[band][book];
            if own >= UNUSABLE {
                continue;
            }
            let own = own + if book == 0 { 0 } else { extra };
            let (total, previous) = if band == 0 {
                (header + own, book as u8)
            } else {
                let staying = best[band - 1][book].saturating_add(own);
                let moving = cheapest.saturating_add(header + own);
                if staying <= moving {
                    (staying, book as u8)
                } else {
                    (moving, cheapest_book)
                }
            };
            best[band][book] = total;
            from[band][book] = previous;
        }
    }
    let mut book = 0u8;
    let mut total = UNUSABLE;
    for (index, value) in best[bands - 1].iter().enumerate() {
        if *value < total {
            total = *value;
            book = index as u8;
        }
    }
    for band in (0..bands).rev() {
        books[band] = book;
        book = from[band][usize::from(book)];
    }
    // The exact cost: the sections as chosen, their lengths' escapes
    // counted.
    let mut exact = 0u32;
    let mut start = 0;
    while start < bands {
        let mut end = start + 1;
        while end < bands && books[end] == books[start] {
            end += 1;
        }
        exact += 4 + length_bits(end - start, short);
        for band in start..end {
            let book = usize::from(books[band]);
            exact += costs[band][book] + if book == 0 { 0 } else { extra };
        }
        start = end;
    }
    exact
}

/// Writes `section_data` for one group's books.
pub fn write_sections(writer: &mut BitWriter, books: &[u8], short: bool) {
    let (bits, escape) = if short { (3, 7) } else { (5, 31) };
    let mut start = 0;
    while start < books.len() {
        let mut end = start + 1;
        while end < books.len() && books[end] == books[start] {
            end += 1;
        }
        writer.write(u32::from(books[start]), 4);
        let mut length = end - start;
        while length >= escape {
            writer.write(escape as u32, bits);
            length -= escape;
        }
        writer.write(length as u32, bits);
        start = end;
    }
}

/// The bits a scale factor difference takes.
#[inline]
pub fn step_bits(step: i32) -> u32 {
    let index = (step.clamp(-MAX_STEP, MAX_STEP) + MAX_STEP) as usize;
    u32::from(SCALEFACTOR_BITS[index])
}

/// Writes a scale factor difference.
pub fn write_step(writer: &mut BitWriter, step: i32) {
    debug_assert!(step.abs() <= MAX_STEP, "a factor's difference of {step}");
    let index = (step.clamp(-MAX_STEP, MAX_STEP) + MAX_STEP) as usize;
    writer.write(SCALEFACTOR_CODES[index], u32::from(SCALEFACTOR_BITS[index]));
}

/// Writes a band's quantised lines in `book`, which must hold them.
pub fn write_band(writer: &mut BitWriter, book: u8, values: &[i16]) {
    if book == BOOK_ZERO || book > 11 {
        return;
    }
    let shape = &SHAPES[usize::from(book)];
    let (codes, lengths) = spectral_book(usize::from(book));
    for tuple in values.chunks_exact(shape.tuple) {
        let index = index_of(shape, tuple);
        let (Some(code), Some(length)) = (codes.get(index), lengths.get(index)) else {
            continue;
        };
        writer.write(u32::from(*code), u32::from(*length));
        if shape.signed {
            continue;
        }
        for value in tuple {
            if *value != 0 {
                writer.write(u32::from(*value < 0), 1);
            }
        }
        if book == 11 {
            for value in tuple {
                let magnitude = u32::from(value.unsigned_abs()).min(MAX_QUANTISED);
                if magnitude >= ESCAPE {
                    let width = 31 - magnitude.leading_zeros();
                    let ones = width - 4;
                    writer.write((1u32 << ones) - 1, ones);
                    writer.write(0, 1);
                    writer.write(magnitude - (1 << width), width);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_cost_what_they_write() {
        for magnitude in [16u32, 17, 31, 32, 100, 1000, 8191] {
            let mut writer = BitWriter::new();
            write_band(&mut writer, 11, &[magnitude as i16, 0]);
            let (_, lengths) = spectral_book(11);
            let index = 16 * 17;
            let expected = u32::from(lengths[index]) + 1 + escape_bits(magnitude);
            assert_eq!(writer.position() as u32, expected);
            assert_eq!(band_bits(11, &[magnitude as i16, 0], magnitude), expected);
        }
    }

    #[test]
    fn every_book_costs_what_it_writes() {
        let values: [i16; 8] = [1, -1, 0, 1, 0, 0, -1, 1];
        for book in 1..12u8 {
            let mut writer = BitWriter::new();
            write_band(&mut writer, book, &values);
            assert_eq!(band_bits(book, &values, 1), writer.position() as u32);
        }
    }

    #[test]
    fn sections_cost_what_they_write() {
        let costs: Vec<[u32; 12]> = (0..40)
            .map(|band| {
                let values: Vec<i16> = (0..8)
                    .map(|line| ((band * 7 + line) % 5) as i16 - 2)
                    .collect();
                band_costs(&values, true)
            })
            .collect();
        let mut books = vec![0u8; costs.len()];
        let bits = choose_books(&costs, 0, false, &mut books);
        let mut writer = BitWriter::new();
        write_sections(&mut writer, &books, false);
        let spectral: u32 = books
            .iter()
            .zip(&costs)
            .map(|(book, cost)| cost[usize::from(*book)])
            .sum();
        assert_eq!(writer.position() as u32 + spectral, bits);
    }
}
