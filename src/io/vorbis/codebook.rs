//! Codebooks: the Huffman codes every value of a Vorbis stream is
//! written in, and the vectors some of their entries stand for
//! (section 3 of the specification). A stream brings its own books in
//! its setup header; nothing about them is fixed.

use super::bits::{BitReader, ilog};
use crate::audio::AudioError;

/// The bits of a codeword looked up in one step. Longer codewords are
/// found by a search.
const FAST_BITS: u32 = 10;
const FAST_SIZE: usize = 1 << FAST_BITS;

/// The longest codeword the format can state.
const MAX_LENGTH: u32 = 32;

/// The entries and vector values all the books of one stream may hold
/// between them: what the largest books libvorbis ever wrote take, a
/// few hundred times over, and the guard against a header that asks
/// for memory instead.
pub const SETUP_BUDGET: u64 = 1 << 24;

/// A codeword longer than the fast table: its bits left-aligned in 32
/// (the first bit read highest), so the list sorts in tree order.
#[derive(Clone, Copy)]
struct Long {
    aligned: u32,
    length: u8,
    entry: u32,
}

pub struct Codebook {
    /// The scalars in one vector.
    pub dimensions: usize,
    /// For the next `FAST_BITS` bits of the packet: the entry shifted
    /// left six over its codeword length, or zero when the codeword is
    /// longer (or the bits are no codeword at all).
    fast: Vec<u32>,
    long: Vec<Long>,
    /// Every entry's vector, one after another; empty for a book that
    /// has none (lookup type 0).
    vectors: Vec<f32>,
}

fn damaged(what: &str) -> AudioError {
    AudioError::malformed(format!("the Vorbis setup header is damaged: {what}"))
}

/// The value of a float as Vorbis packs it (`float32_unpack`): 21 bits
/// of mantissa, 10 of exponent biased by 788, and a sign.
fn unpack_float(packed: u32) -> f32 {
    let mantissa = f64::from(packed & 0x1F_FFFF);
    let exponent = ((packed & 0x7FE0_0000) >> 21) as i32;
    let signed = if packed & 0x8000_0000 != 0 {
        -mantissa
    } else {
        mantissa
    };
    (signed * 2f64.powi(exponent - 788)) as f32
}

/// The greatest integer whose `dimensions`-th power is at most
/// `entries` (`lookup1_values`).
fn lookup1_values(entries: u32, dimensions: usize) -> u32 {
    let fits = |root: u64| {
        let mut power = 1u64;
        for _ in 0..dimensions {
            power = power.saturating_mul(root);
            if power > u64::from(entries) {
                return false;
            }
            if power <= 1 {
                // Zero and one stay what they are.
                break;
            }
        }
        power <= u64::from(entries)
    };
    let guess = f64::from(entries).powf(1.0 / dimensions as f64).floor() as u64;
    let mut root = guess.saturating_sub(1);
    while fits(root + 1) {
        root += 1;
    }
    while root > 0 && !fits(root) {
        root -= 1;
    }
    root as u32
}

impl Codebook {
    /// Reads one book from the setup header. `budget` is what is left
    /// of `SETUP_BUDGET`.
    pub fn read(reader: &mut BitReader<'_>, budget: &mut u64) -> Result<Codebook, AudioError> {
        let cut = || damaged("it ends inside a codebook");
        if reader.field(24).ok_or_else(cut)? != 0x56_4342 {
            return Err(damaged("a codebook does not start with its mark"));
        }
        let dimensions = reader.field(16).ok_or_else(cut)? as usize;
        let entries = reader.field(24).ok_or_else(cut)?;
        if dimensions == 0 {
            return Err(damaged("a codebook of no dimensions"));
        }
        let mut take = |units: u64| {
            if units > *budget {
                return Err(AudioError::unsupported(
                    "the Vorbis stream's codebooks are larger than this decoder holds",
                ));
            }
            *budget -= units;
            Ok(())
        };
        take(u64::from(entries))?;
        let mut lengths = vec![0u8; entries as usize];
        let ordered = reader.mark().ok_or_else(cut)?;
        if ordered {
            let mut entry = 0u32;
            let mut length = reader.field(5).ok_or_else(cut)? + 1;
            while entry < entries {
                let count = reader.field(ilog(entries - entry)).ok_or_else(cut)?;
                if count > entries - entry || length > MAX_LENGTH {
                    return Err(damaged("a codebook's lengths run past its entries"));
                }
                let run = entry as usize..(entry + count) as usize;
                lengths[run].fill(length as u8);
                entry += count;
                length += 1;
            }
        } else {
            let sparse = reader.mark().ok_or_else(cut)?;
            for length in &mut lengths {
                let used = !sparse || reader.flag().ok_or_else(cut)?;
                if used {
                    *length = (reader.read(5).ok_or_else(cut)? + 1) as u8;
                }
            }
        }
        let lookup = reader.field(4).ok_or_else(cut)?;
        let mut vectors = Vec::new();
        if lookup == 1 || lookup == 2 {
            let minimum = unpack_float(reader.field(32).ok_or_else(cut)?);
            let delta = unpack_float(reader.field(32).ok_or_else(cut)?);
            let value_bits = reader.field(4).ok_or_else(cut)? + 1;
            let sequence = reader.mark().ok_or_else(cut)?;
            let total = u64::from(entries) * dimensions as u64;
            let values = if lookup == 1 {
                u64::from(lookup1_values(entries, dimensions))
            } else {
                total
            };
            if values * u64::from(value_bits) > reader.left() {
                return Err(cut());
            }
            take(total)?;
            let values = values as usize;
            let mut multiplicands = Vec::with_capacity(values);
            for _ in 0..values {
                multiplicands.push(reader.read(value_bits).ok_or_else(cut)? as f32);
            }
            vectors = vec![0f32; total as usize];
            for (entry, vector) in vectors.chunks_exact_mut(dimensions).enumerate() {
                if lengths[entry] == 0 {
                    continue;
                }
                let mut last = 0f32;
                let mut divisor = 1usize;
                for (place, scalar) in vector.iter_mut().enumerate() {
                    let offset = if lookup == 1 {
                        (entry / divisor) % values
                    } else {
                        entry * dimensions + place
                    };
                    let value = multiplicands[offset] * delta + minimum + last;
                    if sequence {
                        last = value;
                    }
                    *scalar = value;
                    // Once the divisor passes the entry the offset is
                    // zero for good, so saturating keeps the meaning.
                    divisor = divisor.saturating_mul(values);
                }
            }
        } else if lookup != 0 {
            return Err(damaged("a codebook of an unknown lookup type"));
        }
        let (fast, long) = assign_codewords(&lengths)?;
        Ok(Codebook {
            dimensions,
            fast,
            long,
            vectors,
        })
    }

    /// The entry the next codeword stands for; `None` at the end of the
    /// packet, or when the bits are no codeword of this book.
    #[inline]
    pub fn entry(&self, reader: &mut BitReader<'_>) -> Option<u32> {
        let bits = reader.peek();
        let found = self.fast[(bits as usize) & (FAST_SIZE - 1)];
        if found != 0 {
            reader.pass(found & 63)?;
            return Some(found >> 6);
        }
        self.entry_long(reader, bits)
    }

    #[inline(never)]
    fn entry_long(&self, reader: &mut BitReader<'_>, bits: u32) -> Option<u32> {
        let aligned = bits.reverse_bits();
        let after = self.long.partition_point(|code| code.aligned <= aligned);
        let code = self.long.get(after.checked_sub(1)?)?;
        let shift = MAX_LENGTH - u32::from(code.length);
        if (aligned ^ code.aligned) >> shift != 0 {
            return None;
        }
        reader.pass(u32::from(code.length))?;
        Some(code.entry)
    }

    /// The vector the next codeword stands for; `None` at the end of
    /// the packet, and for a book that has no vectors.
    #[inline]
    pub fn vector(&self, reader: &mut BitReader<'_>) -> Option<&[f32]> {
        let entry = self.entry(reader)? as usize;
        let start = entry * self.dimensions;
        self.vectors.get(start..start + self.dimensions)
    }
}

/// Gives every used entry its codeword: the lowest free one of its
/// length, in entry order (section 3.2.1), which is to say the leftmost
/// free leaf of the tree at that depth. A set of lengths that asks for
/// more codewords than the tree has is refused; one that leaves some
/// unused is taken (old encoders wrote books of a single entry), and
/// the bits of an unused codeword end the packet they are met in.
fn assign_codewords(lengths: &[u8]) -> Result<(Vec<u32>, Vec<Long>), AudioError> {
    let mut fast = vec![0u32; FAST_SIZE];
    let mut long: Vec<Long> = Vec::new();
    // For each length, the one free codeword of that length (the tree
    // never has two), left-aligned; `is_free` tells the codeword of all
    // zeros from none.
    let mut free = [0u32; MAX_LENGTH as usize + 1];
    let mut is_free = [false; MAX_LENGTH as usize + 1];
    let mut started = false;
    for (entry, length) in lengths.iter().enumerate() {
        let length = u32::from(*length);
        if length == 0 {
            continue;
        }
        if length > MAX_LENGTH {
            return Err(damaged("a codeword longer than 32 bits"));
        }
        let aligned = if started {
            let deepest = (1..=length)
                .rev()
                .find(|shorter| is_free[*shorter as usize]);
            let Some(from) = deepest else {
                return Err(damaged(
                    "a codebook with more codewords than its tree holds",
                ));
            };
            let aligned = free[from as usize];
            is_free[from as usize] = false;
            // Taking the left child at each step down leaves the right
            // one free at every depth passed.
            for deeper in from + 1..=length {
                free[deeper as usize] = aligned | 1 << (MAX_LENGTH - deeper);
                is_free[deeper as usize] = true;
            }
            aligned
        } else {
            started = true;
            for deeper in 1..=length {
                free[deeper as usize] = 1 << (MAX_LENGTH - deeper);
                is_free[deeper as usize] = true;
            }
            0
        };
        let entry = entry as u32;
        if length <= FAST_BITS {
            // The packet's bits come first-read lowest.
            let reversed = aligned.reverse_bits() as usize;
            let packed = entry << 6 | length;
            let mut index = reversed;
            while index < FAST_SIZE {
                fast[index] = packed;
                index += 1 << length;
            }
        } else {
            long.push(Long {
                aligned,
                length: length as u8,
                entry,
            });
        }
    }
    // In the order of the tree: sorted as words of codeword and place, the
    // sort every list of numbers shares.
    let mut order: Vec<u64> = long
        .iter()
        .enumerate()
        .map(|(place, code)| u64::from(code.aligned) << 32 | place as u64)
        .collect();
    order.sort_unstable();
    let long = order.iter().map(|word| long[*word as u32 as usize]);
    Ok((fast, long.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codewords_fill_the_tree_from_the_left() {
        // The example of section 3.2.1: lengths 2 4 4 4 4 2 3 3 give
        // 00 0100 0101 0110 0111 10 110 111.
        let lengths = [2u8, 4, 4, 4, 4, 2, 3, 3];
        let (fast, long) = assign_codewords(&lengths).unwrap();
        assert!(long.is_empty());
        let lookup = |first_read_bits: &[u32]| {
            let mut index = 0usize;
            for (place, bit) in first_read_bits.iter().enumerate() {
                index |= (*bit as usize) << place;
            }
            let found = fast[index];
            (found >> 6, found & 63)
        };
        assert_eq!(lookup(&[0, 0]), (0, 2));
        assert_eq!(lookup(&[0, 1, 0, 0]), (1, 4));
        assert_eq!(lookup(&[0, 1, 0, 1]), (2, 4));
        assert_eq!(lookup(&[0, 1, 1, 0]), (3, 4));
        assert_eq!(lookup(&[0, 1, 1, 1]), (4, 4));
        assert_eq!(lookup(&[1, 0]), (5, 2));
        assert_eq!(lookup(&[1, 1, 0]), (6, 3));
        assert_eq!(lookup(&[1, 1, 1]), (7, 3));
    }

    #[test]
    fn too_many_codewords_are_refused_and_too_few_taken() {
        assert!(assign_codewords(&[1, 1, 1]).is_err());
        assert!(assign_codewords(&[1, 2, 2, 5]).is_err());
        let (fast, _) = assign_codewords(&[0, 1]).unwrap();
        assert_eq!(fast[0], 1 << 6 | 1);
        assert_eq!(fast[1], 0);
    }

    #[test]
    fn long_codewords_are_found_by_search() {
        // A chain: lengths 1, 2, ... 14, 14.
        let mut lengths: Vec<u8> = (1..=14).collect();
        lengths.push(14);
        // Thirteen ones then a zero: entry 13; fourteen ones: entry 14;
        // four zeros to fill the byte.
        let bytes = [0xFF, 0xDF, 0xFF, 0x0F];
        let (fast, long) = assign_codewords(&lengths).unwrap();
        let book = Codebook {
            dimensions: 1,
            fast,
            long,
            vectors: Vec::new(),
        };
        let mut reader = BitReader::new(&bytes);
        assert_eq!(book.entry(&mut reader), Some(13));
        assert_eq!(book.entry(&mut reader), Some(14));
        assert_eq!(reader.left(), 4);
        assert_eq!(book.entry(&mut reader), Some(0));
        assert!(book.vector(&mut reader).is_none());
    }

    #[test]
    fn floats_unpack() {
        assert_eq!(unpack_float(788 << 21 | 1), 1.0);
        assert_eq!(unpack_float(0x8000_0000 | 787 << 21 | 3), -1.5);
    }

    #[test]
    fn lookup1_values_is_the_integer_root() {
        assert_eq!(lookup1_values(81, 4), 3);
        assert_eq!(lookup1_values(80, 4), 2);
        assert_eq!(lookup1_values(6561, 8), 3);
        assert_eq!(lookup1_values(1, 65535), 1);
        assert_eq!(lookup1_values(0, 3), 0);
        assert_eq!(lookup1_values(0xFF_FFFF, 1), 0xFF_FFFF);
    }
}
