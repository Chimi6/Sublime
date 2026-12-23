//! Huffman codes for JBIG2's integers: the fifteen standard tables
//! (annex B) and those a file brings.

use super::{Result, fail};

pub struct Bits<'a> {
    pub data: &'a [u8],
    /// In bits.
    pub at: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, at: 0 }
    }

    pub fn bit(&mut self) -> Result<u32> {
        let Some(byte) = self.data.get(self.at / 8) else {
            return fail("JBIG2 data is cut short");
        };
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Ok(u32::from(bit))
    }

    pub fn bits(&mut self, count: u32) -> Result<u32> {
        (0..count).try_fold(0u32, |value, _| Ok(value << 1 | self.bit()?))
    }

    pub fn align(&mut self) {
        self.at = self.at.div_ceil(8) * 8;
    }

    pub fn rest(&self) -> &'a [u8] {
        &self.data[(self.at / 8).min(self.data.len())..]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    /// Counts down from its value.
    Low,
    OutOfBand,
}

#[derive(Debug, Clone, Copy)]
struct Line {
    /// The code's length, and once assigned the code.
    length: u32,
    code: u32,
    /// Bits read after the code and added to the value.
    range: u32,
    value: i32,
    kind: Kind,
}

#[derive(Debug, Clone)]
pub struct Table(Vec<Line>);

impl Table {
    /// Gives each line its code from the lengths (B.3).
    fn assigned(mut lines: Vec<Line>) -> Table {
        let longest = lines.iter().map(|line| line.length).max().unwrap_or(0);
        let mut code = 0u32;
        for length in 1..=longest {
            code = code.wrapping_shl(1);
            for line in lines.iter_mut().filter(|line| line.length == length) {
                line.code = code;
                code = code.wrapping_add(1);
            }
        }
        lines.retain(|line| line.length > 0);
        Table(lines)
    }

    /// Codes for the numbers from 0, by their lengths.
    pub fn of_lengths(lengths: &[u32]) -> Table {
        let lines = lengths.iter().enumerate().map(|(value, length)| Line {
            length: *length,
            code: 0,
            range: 0,
            value: value as i32,
            kind: Kind::Plain,
        });
        Table::assigned(lines.collect())
    }

    /// The next integer; `None` for the out-of-band mark.
    pub fn next(&self, bits: &mut Bits<'_>) -> Result<Option<i32>> {
        let (mut code, mut length) = (0u32, 0u32);
        while length < 32 {
            code = code << 1 | bits.bit()?;
            length += 1;
            let found = self
                .0
                .iter()
                .find(|line| line.length == length && line.code == code);
            if let Some(line) = found {
                if line.kind == Kind::OutOfBand {
                    return Ok(None);
                }
                let more = bits.bits(line.range)? as i32;
                return Ok(Some(match line.kind {
                    Kind::Low => line.value.wrapping_sub(more),
                    _ => line.value.wrapping_add(more),
                }));
            }
        }
        fail("a JBIG2 Huffman code that is not in its table")
    }
}

/// The standard tables by number, 1 to 15: length, range bits, value; a
/// range of 32 at the end but one counts down, at the end up; and the
/// length of the out-of-band mark, or 0.
type Standard = (&'static [(u32, u32, i32)], u32);

#[rustfmt::skip]
const STANDARD: [Standard; 15] = [
    (&[(1, 4, 0), (2, 8, 16), (3, 16, 272), (3, 32, 65808)], 0),
    (&[(1, 0, 0), (2, 0, 1), (3, 0, 2), (4, 3, 3), (5, 6, 11), (6, 32, 75)], 6),
    (&[(8, 8, -256), (1, 0, 0), (2, 0, 1), (3, 0, 2), (4, 3, 3), (5, 6, 11), (8, 32, -257), (7, 32, 75)], 6),
    (&[(1, 0, 1), (2, 0, 2), (3, 0, 3), (4, 3, 4), (5, 6, 12), (5, 32, 76)], 0),
    (&[(7, 8, -255), (1, 0, 1), (2, 0, 2), (3, 0, 3), (4, 3, 4), (5, 6, 12), (7, 32, -256), (6, 32, 76)], 0),
    (&[(5, 10, -2048), (4, 9, -1024), (4, 8, -512), (4, 7, -256), (5, 6, -128), (5, 5, -64), (4, 5, -32),
       (2, 7, 0), (3, 7, 128), (3, 8, 256), (4, 9, 512), (4, 10, 1024), (6, 32, -2049), (6, 32, 2048)], 0),
    (&[(4, 9, -1024), (3, 8, -512), (4, 7, -256), (5, 6, -128), (5, 5, -64), (4, 5, -32), (4, 5, 0),
       (5, 5, 32), (5, 6, 64), (4, 7, 128), (3, 8, 256), (3, 9, 512), (3, 10, 1024), (5, 32, -1025), (5, 32, 2048)], 0),
    (&[(8, 3, -15), (9, 1, -7), (8, 1, -5), (9, 0, -3), (7, 0, -2), (4, 0, -1), (2, 1, 0), (5, 0, 2), (6, 0, 3),
       (3, 4, 4), (6, 1, 20), (4, 4, 22), (4, 5, 38), (5, 6, 70), (5, 7, 134), (6, 7, 262), (7, 8, 390), (6, 10, 646),
       (9, 32, -16), (9, 32, 1670)], 2),
    (&[(8, 4, -31), (9, 2, -15), (8, 2, -11), (9, 1, -7), (7, 1, -5), (4, 1, -3), (3, 1, -1), (3, 1, 1), (5, 1, 3),
       (6, 1, 5), (3, 5, 7), (6, 2, 39), (4, 5, 43), (4, 6, 75), (5, 7, 139), (5, 8, 267), (6, 8, 523), (7, 9, 779),
       (6, 11, 1291), (9, 32, -32), (9, 32, 3339)], 2),
    (&[(7, 4, -21), (8, 0, -5), (7, 0, -4), (5, 0, -3), (2, 2, -2), (5, 0, 2), (6, 0, 3), (7, 0, 4), (8, 0, 5),
       (2, 6, 6), (5, 5, 70), (6, 5, 102), (6, 6, 134), (6, 7, 198), (6, 8, 326), (6, 9, 582), (6, 10, 1094),
       (7, 11, 2118), (8, 32, -22), (8, 32, 4166)], 2),
    (&[(1, 0, 1), (2, 1, 2), (4, 0, 4), (4, 1, 5), (5, 1, 7), (5, 2, 9), (6, 2, 13), (7, 2, 17), (7, 3, 21),
       (7, 4, 29), (7, 5, 45), (7, 6, 77), (7, 32, 141)], 0),
    (&[(1, 0, 1), (2, 0, 2), (3, 1, 3), (5, 0, 5), (5, 1, 6), (6, 1, 8), (7, 0, 10), (7, 1, 11), (7, 2, 13),
       (7, 3, 17), (7, 4, 25), (8, 5, 41), (8, 32, 73)], 0),
    (&[(1, 0, 1), (3, 0, 2), (4, 0, 3), (5, 0, 4), (4, 1, 5), (3, 3, 7), (6, 1, 15), (6, 2, 17), (6, 3, 21),
       (6, 4, 29), (6, 5, 45), (7, 6, 77), (7, 32, 141)], 0),
    (&[(3, 0, -2), (3, 0, -1), (1, 0, 0), (3, 0, 1), (3, 0, 2)], 0),
    (&[(7, 4, -24), (6, 2, -8), (5, 1, -4), (4, 0, -2), (3, 0, -1), (1, 0, 0), (3, 0, 1), (4, 0, 2), (5, 1, 3),
       (6, 2, 5), (7, 4, 9), (7, 32, -25), (7, 32, 25)], 0),
];

pub fn standard(number: usize) -> Table {
    let (lines, out_of_band) = STANDARD[number.clamp(1, 15) - 1];
    // Of two lines of 32 bits, the first counts down.
    let open = lines.iter().filter(|(_, range, _)| *range == 32).count();
    let mut out: Vec<Line> = lines
        .iter()
        .enumerate()
        .map(|(index, (length, range, value))| {
            let is_low = open == 2 && index + 2 == lines.len();
            Line {
                length: *length,
                code: 0,
                range: *range,
                value: *value,
                kind: if is_low { Kind::Low } else { Kind::Plain },
            }
        })
        .collect();
    if out_of_band > 0 {
        out.push(Line {
            length: out_of_band,
            code: 0,
            range: 0,
            value: 0,
            kind: Kind::OutOfBand,
        });
    }
    Table::assigned(out)
}

/// A table a segment brings (B.2).
pub fn custom(data: &[u8]) -> Result<Table> {
    let mut bits = Bits::new(data);
    let flags = bits.bits(8)?;
    let low = bits.bits(32)? as i32;
    let high = bits.bits(32)? as i32;
    let length_bits = (flags >> 1 & 7) + 1;
    let range_bits = (flags >> 4 & 7) + 1;
    let mut lines = Vec::new();
    let mut value = i64::from(low);
    while value < i64::from(high) {
        if lines.len() > 1 << 16 {
            return fail("a JBIG2 Huffman table is too long");
        }
        let length = bits.bits(length_bits)?;
        let range = bits.bits(range_bits)?;
        lines.push(Line {
            length,
            code: 0,
            range: range.min(32),
            value: value as i32,
            kind: Kind::Plain,
        });
        value += 1i64 << range.min(40);
    }
    for (kind, value) in [
        (Kind::Low, low.wrapping_sub(1)),
        (Kind::Plain, value as i32),
    ] {
        lines.push(Line {
            length: bits.bits(length_bits)?,
            code: 0,
            range: 32,
            value,
            kind,
        });
    }
    if flags & 1 != 0 {
        lines.push(Line {
            length: bits.bits(length_bits)?,
            code: 0,
            range: 0,
            value: 0,
            kind: Kind::OutOfBand,
        });
    }
    Ok(Table::assigned(lines))
}
