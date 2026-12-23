//! CCITT fax coding (ITU-T T.4 and T.6): Group 3 in one and two
//! dimensions and Group 4, as PDF files embed it. Rows come out a bit a
//! pixel, black as 1.

/// How the data is coded.
#[derive(Debug, Clone, Copy)]
pub struct Coding {
    /// Below zero: Group 4. Zero: Group 3 in one dimension. Above: Group
    /// 3 in one or two, a bit before each row saying which.
    pub k: i32,
    pub columns: usize,
    /// How many rows there are; 0 when the data itself ends them.
    pub rows: usize,
    /// Whether each row starts on a whole byte.
    pub byte_aligned: bool,
}

/// The most rows read where the count is not given.
const MOST_ROWS: usize = 1 << 17;

/// White run codes: length, code, run. Then black. Longest first is not
/// needed: the codes are prefix-free.
#[rustfmt::skip]
const WHITE: [(u8, u16, u16); 91] = [
    (8, 0x35, 0), (6, 0x07, 1), (4, 0x07, 2), (4, 0x08, 3), (4, 0x0B, 4), (4, 0x0C, 5),
    (4, 0x0E, 6), (4, 0x0F, 7), (5, 0x13, 8), (5, 0x14, 9), (5, 0x07, 10), (5, 0x08, 11),
    (6, 0x08, 12), (6, 0x03, 13), (6, 0x34, 14), (6, 0x35, 15), (6, 0x2A, 16), (6, 0x2B, 17),
    (7, 0x27, 18), (7, 0x0C, 19), (7, 0x08, 20), (7, 0x17, 21), (7, 0x03, 22), (7, 0x04, 23),
    (7, 0x28, 24), (7, 0x2B, 25), (7, 0x13, 26), (7, 0x24, 27), (7, 0x18, 28), (8, 0x02, 29),
    (8, 0x03, 30), (8, 0x1A, 31), (8, 0x1B, 32), (8, 0x12, 33), (8, 0x13, 34), (8, 0x14, 35),
    (8, 0x15, 36), (8, 0x16, 37), (8, 0x17, 38), (8, 0x28, 39), (8, 0x29, 40), (8, 0x2A, 41),
    (8, 0x2B, 42), (8, 0x2C, 43), (8, 0x2D, 44), (8, 0x04, 45), (8, 0x05, 46), (8, 0x0A, 47),
    (8, 0x0B, 48), (8, 0x52, 49), (8, 0x53, 50), (8, 0x54, 51), (8, 0x55, 52), (8, 0x24, 53),
    (8, 0x25, 54), (8, 0x58, 55), (8, 0x59, 56), (8, 0x5A, 57), (8, 0x5B, 58), (8, 0x4A, 59),
    (8, 0x4B, 60), (8, 0x32, 61), (8, 0x33, 62), (8, 0x34, 63), (5, 0x1B, 64), (5, 0x12, 128),
    (6, 0x17, 192), (7, 0x37, 256), (8, 0x36, 320), (8, 0x37, 384), (8, 0x64, 448), (8, 0x65, 512),
    (8, 0x68, 576), (8, 0x67, 640), (9, 0xCC, 704), (9, 0xCD, 768), (9, 0xD2, 832), (9, 0xD3, 896),
    (9, 0xD4, 960), (9, 0xD5, 1024), (9, 0xD6, 1088), (9, 0xD7, 1152), (9, 0xD8, 1216),
    (9, 0xD9, 1280), (9, 0xDA, 1344), (9, 0xDB, 1408), (9, 0x98, 1472), (9, 0x99, 1536),
    (9, 0x9A, 1600), (6, 0x18, 1664), (9, 0x9B, 1728),
];
#[rustfmt::skip]
const BLACK: [(u8, u16, u16); 91] = [
    (10, 0x37, 0), (3, 0x02, 1), (2, 0x03, 2), (2, 0x02, 3), (3, 0x03, 4), (4, 0x03, 5),
    (4, 0x02, 6), (5, 0x03, 7), (6, 0x05, 8), (6, 0x04, 9), (7, 0x04, 10), (7, 0x05, 11),
    (7, 0x07, 12), (8, 0x04, 13), (8, 0x07, 14), (9, 0x18, 15), (10, 0x17, 16), (10, 0x18, 17),
    (10, 0x08, 18), (11, 0x67, 19), (11, 0x68, 20), (11, 0x6C, 21), (11, 0x37, 22), (11, 0x28, 23),
    (11, 0x17, 24), (11, 0x18, 25), (12, 0xCA, 26), (12, 0xCB, 27), (12, 0xCC, 28), (12, 0xCD, 29),
    (12, 0x68, 30), (12, 0x69, 31), (12, 0x6A, 32), (12, 0x6B, 33), (12, 0xD2, 34), (12, 0xD3, 35),
    (12, 0xD4, 36), (12, 0xD5, 37), (12, 0xD6, 38), (12, 0xD7, 39), (12, 0x6C, 40), (12, 0x6D, 41),
    (12, 0xDA, 42), (12, 0xDB, 43), (12, 0x54, 44), (12, 0x55, 45), (12, 0x56, 46), (12, 0x57, 47),
    (12, 0x64, 48), (12, 0x65, 49), (12, 0x52, 50), (12, 0x53, 51), (12, 0x24, 52), (12, 0x37, 53),
    (12, 0x38, 54), (12, 0x27, 55), (12, 0x28, 56), (12, 0x58, 57), (12, 0x59, 58), (12, 0x2B, 59),
    (12, 0x2C, 60), (12, 0x5A, 61), (12, 0x66, 62), (12, 0x67, 63), (10, 0x0F, 64), (12, 0xC8, 128),
    (12, 0xC9, 192), (12, 0x5B, 256), (12, 0x33, 320), (12, 0x34, 384), (12, 0x35, 448),
    (13, 0x6C, 512), (13, 0x6D, 576), (13, 0x4A, 640), (13, 0x4B, 704), (13, 0x4C, 768),
    (13, 0x4D, 832), (13, 0x72, 896), (13, 0x73, 960), (13, 0x74, 1024), (13, 0x75, 1088),
    (13, 0x76, 1152), (13, 0x77, 1216), (13, 0x52, 1280), (13, 0x53, 1344), (13, 0x54, 1408),
    (13, 0x55, 1472), (13, 0x5A, 1536), (13, 0x5B, 1600), (13, 0x64, 1664), (13, 0x65, 1728),
];
/// Runs of either colour past 1,728.
#[rustfmt::skip]
const LONG: [(u8, u16, u16); 13] = [
    (11, 0x08, 1792), (11, 0x0C, 1856), (11, 0x0D, 1920), (12, 0x12, 1984), (12, 0x13, 2048),
    (12, 0x14, 2112), (12, 0x15, 2176), (12, 0x16, 2240), (12, 0x17, 2304), (12, 0x1C, 2368),
    (12, 0x1D, 2432), (12, 0x1E, 2496), (12, 0x1F, 2560),
];

/// What the next 13 bits begin with: how long the code is (0 for none)
/// and the run it stands for.
type Table = Vec<(u8, u16)>;

fn table(codes: &[(u8, u16, u16)]) -> Table {
    let mut table = vec![(0, 0); 1 << 13];
    for (length, code, run) in codes.iter().chain(&LONG) {
        let shift = 13 - length;
        let first = usize::from(*code) << shift;
        table[first..first + (1 << shift)].fill((*length, *run));
    }
    table
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn peek(&self, count: usize) -> usize {
        let byte = self.at / 8;
        let word = (0..4).fold(0u32, |word, index| {
            word << 8 | u32::from(self.data.get(byte + index).copied().unwrap_or(0))
        });
        (word << (self.at % 8) >> (32 - count)) as usize
    }

    fn is_over(&self) -> bool {
        self.at >= self.data.len() * 8
    }

    fn run(&mut self, table: &Table) -> Option<usize> {
        let mut total = 0;
        loop {
            let (length, run) = table[self.peek(13)];
            if length == 0 {
                return None;
            }
            self.at += usize::from(length);
            total += usize::from(run);
            if run < 64 {
                return Some(total);
            }
        }
    }

    /// Steps over an end-of-line code and the fill before it, if one is next.
    fn end_of_line(&mut self) -> bool {
        let start = self.at;
        while !self.is_over() && self.peek(12) == 0 {
            self.at += 1;
        }
        if self.peek(12) == 1 {
            self.at += 12;
            return true;
        }
        self.at = start;
        false
    }
}

enum Mode {
    Pass,
    Horizontal,
    /// The change is this far from the one above.
    Vertical(isize),
}

fn mode(bits: &mut Bits<'_>) -> Option<Mode> {
    let (length, mode) = match bits.peek(7) {
        next if next >> 6 == 1 => (1, Mode::Vertical(0)),
        next if next >> 4 == 0b011 => (3, Mode::Vertical(1)),
        next if next >> 4 == 0b010 => (3, Mode::Vertical(-1)),
        next if next >> 4 == 0b001 => (3, Mode::Horizontal),
        next if next >> 3 == 0b0001 => (4, Mode::Pass),
        next if next >> 1 == 0b00_0011 => (6, Mode::Vertical(2)),
        next if next >> 1 == 0b00_0010 => (6, Mode::Vertical(-2)),
        0b000_0011 => (7, Mode::Vertical(3)),
        0b000_0010 => (7, Mode::Vertical(-3)),
        _ => return None,
    };
    bits.at += length;
    Some(mode)
}

/// Decodes `data` a row at a time into `each` (a bit a pixel, the first
/// the highest, 1 for black); how many rows came before the data ended or
/// broke, and how many of its bytes they took.
pub fn decode(data: &[u8], coding: &Coding, each: &mut dyn FnMut(&[u8])) -> (usize, usize) {
    let columns = coding.columns;
    let most = match coding.rows {
        0 => MOST_ROWS,
        rows => rows,
    };
    if columns == 0 || columns > 1 << 20 {
        return (0, 0);
    }
    let (white, black) = (table(&WHITE), table(&BLACK));
    let mut bits = Bits { data, at: 0 };
    // Where the colour changes in the row above, and in this one.
    let mut above: Vec<usize> = vec![columns];
    let mut changes: Vec<usize> = Vec::new();
    let mut packed = vec![0u8; columns.div_ceil(8)];
    let mut rows = 0;
    while rows < most && !bits.is_over() {
        let mut ends = 0;
        if coding.k >= 0 {
            while bits.end_of_line() {
                ends += 1;
                if coding.k > 0 && ends > 1 {
                    // The tag bit between the codes that end the page.
                    bits.at += 1;
                }
                if ends >= 6 {
                    return (rows, bits.at.div_ceil(8));
                }
            }
        } else if bits.peek(24) == 0x00_1001 {
            // The two codes that end a Group 4 image.
            bits.at += 24;
            break;
        }
        if coding.byte_aligned {
            // The padding before the row's end-of-line was stepped over.
            if ends == 0 {
                bits.at = bits.at.div_ceil(8) * 8;
            }
        }
        let is_flat = match coding.k {
            0 => true,
            k if k < 0 => false,
            _ => {
                let tag = bits.peek(1) == 1;
                bits.at += 1;
                if ends > 0 && tag && bits.peek(12) == 1 {
                    // Another end-of-line right after: the page's end.
                    break;
                }
                tag
            }
        };
        changes.clear();
        let is_whole = if is_flat {
            flat_row(&mut bits, columns, &white, &black, &mut changes)
        } else {
            row_below(&mut bits, columns, &white, &black, &above, &mut changes)
        };
        if !is_whole {
            if coding.k < 0 || bits.is_over() {
                break;
            }
            // A damaged row: on to the next end-of-line.
            while !bits.is_over() && bits.peek(12) != 1 {
                bits.at += 1;
            }
            if bits.is_over() {
                break;
            }
            changes.clone_from(&above);
        }
        paint(&changes, columns, &mut packed);
        each(&packed);
        rows += 1;
        std::mem::swap(&mut above, &mut changes);
    }
    if coding.k < 0 && rows == most && bits.peek(24) == 0x00_1001 {
        bits.at += 24;
    }
    (rows, bits.at.div_ceil(8).min(data.len()))
}

/// A row of runs, white first. The changes end with the row's width.
fn flat_row(
    bits: &mut Bits<'_>,
    columns: usize,
    white: &Table,
    black: &Table,
    changes: &mut Vec<usize>,
) -> bool {
    let (mut at, mut is_black) = (0, false);
    while at < columns {
        let Some(run) = bits.run(if is_black { black } else { white }) else {
            return false;
        };
        at = (at + run).min(columns);
        changes.push(at);
        is_black = !is_black;
    }
    if changes.last() != Some(&columns) {
        changes.push(columns);
    }
    true
}

/// A row coded by how it differs from the one above.
fn row_below(
    bits: &mut Bits<'_>,
    columns: usize,
    white: &Table,
    black: &Table,
    above: &[usize],
    changes: &mut Vec<usize>,
) -> bool {
    // `at` is where this row has got to; before the first pixel at first.
    let (mut at, mut is_first, mut is_black) = (0usize, true, false);
    let mut from = 0usize;
    while at < columns {
        // The first change above past here, to the other colour than ours:
        // changes to black have even places.
        while from > 0 && above.get(from - 1).is_some_and(|change| *change > at) {
            from -= 1;
        }
        while above
            .get(from)
            .is_some_and(|change| *change < at || (*change == at && !is_first))
        {
            from += 1;
        }
        let first = from + usize::from((from % 2 == 1) != is_black);
        let place = |index: usize| above.get(index).copied().unwrap_or(columns);
        let Some(mode) = mode(bits) else {
            return false;
        };
        match mode {
            Mode::Pass => at = place(first + 1),
            Mode::Horizontal => {
                for color in [is_black, !is_black] {
                    let Some(run) = bits.run(if color { black } else { white }) else {
                        return false;
                    };
                    at = (at + run).min(columns);
                    changes.push(at);
                }
            }
            Mode::Vertical(shift) => {
                let Some(place) = place(first).checked_add_signed(shift) else {
                    return false;
                };
                if place < at {
                    return false;
                }
                at = place.min(columns);
                changes.push(at);
                is_black = !is_black;
            }
        }
        is_first = false;
    }
    if changes.last() != Some(&columns) {
        changes.push(columns);
    }
    true
}

/// Sets the black runs of a row.
fn paint(changes: &[usize], columns: usize, packed: &mut [u8]) {
    packed.fill(0);
    for run in changes.chunks(2) {
        let [start, end] = match *run {
            [start, end] => [start, end],
            [start] => [start, columns],
            _ => continue,
        };
        let mut at = start;
        while at < end {
            if at % 8 == 0 && end - at >= 8 {
                packed[at / 8] = 0xFF;
                at += 8;
            } else {
                packed[at / 8] |= 0x80 >> (at % 8);
                at += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(data: &[u8], k: i32, columns: usize) -> Vec<Vec<u8>> {
        let mut rows = Vec::new();
        let coding = Coding {
            k,
            columns,
            rows: 0,
            byte_aligned: false,
        };
        decode(data, &coding, &mut |row| rows.push(row.to_vec()));
        rows
    }

    #[test]
    fn a_flat_row_is_runs_of_white_and_black() {
        // White 4 (1011), black 3 (10), white 1 (000111).
        assert_eq!(rows(&[0b1011_1000, 0b0111_0000], 0, 8)[0], [0b0000_1110]);
    }

    #[test]
    fn group_four_follows_the_row_above() {
        // Horizontal 001, white 4 1011, black 3 10, then V0 to the end; the
        // next row the same: V0 V0 V0; then the end of the image.
        let bits = "0011011101111000000000001000000000001";
        let data: Vec<u8> = bits
            .as_bytes()
            .chunks(8)
            .map(|byte| {
                let text: String = byte.iter().map(|bit| *bit as char).collect();
                u8::from_str_radix(&format!("{text:0<8}"), 2).unwrap()
            })
            .collect();
        assert_eq!(rows(&data, -1, 8), [[0b0000_1110], [0b0000_1110]]);
    }
}
