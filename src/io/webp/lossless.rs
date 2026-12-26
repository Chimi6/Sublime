//! The WebP lossless bitstream (VP8L, RFC 9649): prefix-coded ARGB pixels
//! with LZ77 back-references and a color cache, under up to four
//! transforms (predictor, cross-color, subtract-green, color-indexing).
//! Decodes to an ARGB buffer, one `u32` per pixel; the arithmetic of
//! every predictor and transform follows libwebp's exactly.

use super::WebpError;

fn fail<T>(message: &str) -> Result<T, WebpError> {
    Err(WebpError(message.to_string()))
}

// ------------------------------------------------------------- bit reader

/// Least-significant-bit-first reader. Past the end of its bytes it
/// reads zeros and counts them as taken (`position` runs on), so the
/// pixel loop reads without asking at every code and asks once a run
/// (`overrun`) whether it read more than there was.
pub(crate) struct BitReader<'a> {
    bytes: &'a [u8],
    position: usize,
    buffer: u64,
    count: u32,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> BitReader<'a> {
        BitReader {
            bytes,
            position: 0,
            buffer: 0,
            count: 0,
        }
    }

    /// Brings the buffer to 56 bits or more: eight bytes laid over it at
    /// once (the bits above `count` are the same bytes' and are laid
    /// again by the next fill), a byte at a time in the last eight.
    #[inline(always)]
    fn fill(&mut self) {
        let word = self
            .bytes
            .get(self.position..)
            .and_then(|rest| rest.first_chunk::<8>());
        match word {
            Some(word) => {
                self.buffer |= u64::from_le_bytes(*word) << self.count;
                let taken = (63 - self.count) >> 3;
                self.position += taken as usize;
                self.count += taken * 8;
            }
            None => self.fill_at_end(),
        }
    }

    #[cold]
    #[inline(never)]
    fn fill_at_end(&mut self) {
        while self.count <= 56 {
            let byte = self.bytes.get(self.position).copied().unwrap_or(0);
            self.buffer |= u64::from(byte) << self.count;
            self.position += 1;
            self.count += 8;
        }
    }

    /// The next `n` bits (32 at most), which the buffer must hold.
    #[inline(always)]
    fn take(&mut self, n: u32) -> u32 {
        let value = (self.buffer & ((1u64 << n) - 1)) as u32;
        self.buffer >>= n;
        self.count -= n;
        value
    }

    /// Whether more bits were taken than the input holds.
    #[inline(always)]
    fn overrun(&self) -> bool {
        let taken = (self.position as u64) * 8 - u64::from(self.count);
        taken > (self.bytes.len() as u64) * 8
    }

    #[inline]
    pub(crate) fn bits(&mut self, n: u32) -> Result<u32, WebpError> {
        if n == 0 {
            return Ok(0);
        }
        if self.count < n {
            self.fill();
        }
        let value = self.take(n);
        if self.overrun() {
            return fail("lossless data cut short");
        }
        Ok(value)
    }
}

// ------------------------------------------------------------ prefix codes

/// The most bits a code's first table is indexed by: eight for the
/// alphabets of 256 symbols and fewer, eleven for green's, which holds
/// the lengths and the color cache's slots as well (1,304 symbols with a
/// cache of 1,024: the slots' codes are ten bits and more, and half a
/// photograph's pixels are slots, each a second lookup behind eight).
const PRIMARY_BITS: u32 = 8;
const WIDE_PRIMARY_BITS: u32 = 11;
const POINTER: u32 = 1 << 31;

/// A canonical prefix code as a two-level lookup table indexed by the
/// next input bits: the first level's entries, then the second levels'.
/// An entry is `symbol << 4 | length`; a pointer entry holds its
/// second-level table's offset and width. A code with one symbol reads
/// no bits: its table is that symbol with no length.
struct Prefix {
    table: Vec<u32>,
    /// The bits the first level is indexed by, and their mask.
    bits: u32,
    mask: usize,
    /// The code's one symbol, when it has one: a reader that knows it
    /// does not wait on a lookup that takes no bits.
    only: Option<u32>,
}

impl Prefix {
    fn build(lengths: &[u8]) -> Result<Prefix, WebpError> {
        let mut used = 0;
        let mut only = 0usize;
        for (symbol, length) in lengths.iter().enumerate() {
            if *length > 0 {
                used += 1;
                only = symbol;
            }
        }
        if used == 0 {
            return fail("a prefix code with no symbols");
        }
        if used == 1 {
            return Ok(Prefix {
                table: vec![(only as u32) << 4],
                bits: 0,
                mask: 0,
                only: Some(only as u32),
            });
        }
        let mut counts = [0u32; 16];
        for length in lengths {
            counts[usize::from(*length)] += 1;
        }
        counts[0] = 0;
        let mut left = 1i32;
        for count in &counts[1..] {
            left = (left << 1) - *count as i32;
            if left < 0 {
                return fail("over-subscribed prefix code");
            }
        }
        if left != 0 {
            return fail("incomplete prefix code");
        }
        let mut next_code = [0u32; 16];
        let mut code = 0u32;
        for length in 1..16 {
            code = (code + counts[length - 1]) << 1;
            next_code[length] = code;
        }
        let mut reversed = vec![0u32; lengths.len()];
        for (symbol, length) in lengths.iter().enumerate() {
            let length = u32::from(*length);
            if length == 0 {
                continue;
            }
            let code = next_code[length as usize];
            next_code[length as usize] += 1;
            let mut value = 0u32;
            for bit in 0..length {
                value |= ((code >> bit) & 1) << (length - 1 - bit);
            }
            reversed[symbol] = value;
        }
        // The first level takes the longest code whole when it can.
        let longest = lengths.iter().copied().max().map_or(1, u32::from);
        let most = if lengths.len() > 256 {
            WIDE_PRIMARY_BITS
        } else {
            PRIMARY_BITS
        };
        let bits = longest.min(most);
        let size = 1usize << bits;
        let mut table = vec![0u32; size];
        let mut sub_bits = vec![0u32; size];
        for (symbol, length) in lengths.iter().enumerate() {
            let length = u32::from(*length);
            if length > bits {
                let prefix = (reversed[symbol] as usize) & (size - 1);
                sub_bits[prefix] = sub_bits[prefix].max(length - bits);
            }
        }
        for prefix in 0..size {
            if sub_bits[prefix] > 0 {
                let start = table.len() as u32;
                table.resize(table.len() + (1usize << sub_bits[prefix]), 0);
                table[prefix] = POINTER | (start << 4) | sub_bits[prefix];
            }
        }
        for (symbol, length) in lengths.iter().enumerate() {
            let length = u32::from(*length);
            if length == 0 {
                continue;
            }
            let code = reversed[symbol] as usize;
            let entry = ((symbol as u32) << 4) | length;
            if length <= bits {
                let mut index = code;
                while index < size {
                    table[index] = entry;
                    index += 1 << length;
                }
            } else {
                let pointer = table[code & (size - 1)];
                let start = ((pointer & !POINTER) >> 4) as usize;
                let width = pointer & 15;
                let mut index = code >> bits;
                while index < (1 << width) {
                    table[start + index] = entry;
                    index += 1 << (length - bits);
                }
            }
        }
        Ok(Prefix {
            table,
            bits,
            mask: size - 1,
            only: None,
        })
    }

    /// The next symbol. The buffer must hold fifteen bits (a `fill`
    /// gives 56). The code is complete, so every entry is a symbol's.
    #[inline(always)]
    fn read(&self, reader: &mut BitReader<'_>) -> u32 {
        let first = (reader.buffer as usize) & self.mask;
        let mut entry = self.table.get(first).copied().unwrap_or(0);
        if entry & POINTER != 0 {
            let start = ((entry & !POINTER) >> 4) as usize;
            let width = entry & 15;
            let index = ((reader.buffer >> self.bits) as usize) & ((1 << width) - 1);
            entry = self.table.get(start + index).copied().unwrap_or(0);
        }
        let length = entry & 15;
        reader.buffer >>= length;
        reader.count -= length;
        entry >> 4
    }
}

const CODE_LENGTH_ORDER: [usize; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

/// Reads one prefix code of `alphabet` symbols (a simple code of one or
/// two symbols, or a normal code whose lengths are themselves coded).
fn read_prefix(reader: &mut BitReader<'_>, alphabet: usize) -> Result<Prefix, WebpError> {
    let mut lengths = vec![0u8; alphabet];
    if reader.bits(1)? == 1 {
        let symbols = reader.bits(1)? + 1;
        let first_is_eight_bits = reader.bits(1)?;
        let first = reader.bits(1 + 7 * first_is_eight_bits)? as usize;
        if first >= alphabet {
            return fail("prefix code symbol out of range");
        }
        lengths[first] = 1;
        if symbols == 2 {
            let second = reader.bits(8)? as usize;
            if second >= alphabet {
                return fail("prefix code symbol out of range");
            }
            lengths[second] = 1;
        }
        return Prefix::build(&lengths);
    }
    let count = reader.bits(4)? as usize + 4;
    let mut code_length_lengths = [0u8; 19];
    for position in CODE_LENGTH_ORDER.iter().take(count) {
        code_length_lengths[*position] = reader.bits(3)? as u8;
    }
    let length_code = Prefix::build(&code_length_lengths)?;
    let mut max_symbol = alphabet;
    if reader.bits(1)? == 1 {
        let length_bits = 2 + 2 * reader.bits(3)?;
        max_symbol = 2 + reader.bits(length_bits)? as usize;
        if max_symbol > alphabet {
            return fail("prefix code length count out of range");
        }
    }
    let mut previous = 8u8;
    let mut symbol = 0usize;
    while symbol < alphabet {
        if max_symbol == 0 {
            break;
        }
        max_symbol -= 1;
        reader.fill();
        let code = length_code.read(reader);
        if reader.overrun() {
            return fail("lossless data cut short");
        }
        if code < 16 {
            lengths[symbol] = code as u8;
            symbol += 1;
            if code != 0 {
                previous = code as u8;
            }
            continue;
        }
        let (extra, offset, value) = match code {
            16 => (2, 3, previous),
            17 => (3, 3, 0),
            _ => (7, 11, 0),
        };
        let repeat = reader.bits(extra)? as usize + offset;
        if symbol + repeat > alphabet {
            return fail("prefix code lengths run past the alphabet");
        }
        for slot in &mut lengths[symbol..symbol + repeat] {
            *slot = value;
        }
        symbol += repeat;
    }
    Prefix::build(&lengths)
}

/// The five codes that decode one tile's pixels.
struct Group {
    green: Prefix,
    red: Prefix,
    blue: Prefix,
    alpha: Prefix,
    distance: Prefix,
}

// ----------------------------------------------------------- image data

pub(super) const DISTANCE_MAP: [(i8, i8); 120] = [
    (0, 1),
    (1, 0),
    (1, 1),
    (-1, 1),
    (0, 2),
    (2, 0),
    (1, 2),
    (-1, 2),
    (2, 1),
    (-2, 1),
    (2, 2),
    (-2, 2),
    (0, 3),
    (3, 0),
    (1, 3),
    (-1, 3),
    (3, 1),
    (-3, 1),
    (2, 3),
    (-2, 3),
    (3, 2),
    (-3, 2),
    (0, 4),
    (4, 0),
    (1, 4),
    (-1, 4),
    (4, 1),
    (-4, 1),
    (3, 3),
    (-3, 3),
    (2, 4),
    (-2, 4),
    (4, 2),
    (-4, 2),
    (0, 5),
    (3, 4),
    (-3, 4),
    (4, 3),
    (-4, 3),
    (5, 0),
    (1, 5),
    (-1, 5),
    (5, 1),
    (-5, 1),
    (2, 5),
    (-2, 5),
    (5, 2),
    (-5, 2),
    (4, 4),
    (-4, 4),
    (3, 5),
    (-3, 5),
    (5, 3),
    (-5, 3),
    (0, 6),
    (6, 0),
    (1, 6),
    (-1, 6),
    (6, 1),
    (-6, 1),
    (2, 6),
    (-2, 6),
    (6, 2),
    (-6, 2),
    (4, 5),
    (-4, 5),
    (5, 4),
    (-5, 4),
    (3, 6),
    (-3, 6),
    (6, 3),
    (-6, 3),
    (0, 7),
    (7, 0),
    (1, 7),
    (-1, 7),
    (5, 5),
    (-5, 5),
    (7, 1),
    (-7, 1),
    (4, 6),
    (-4, 6),
    (6, 4),
    (-6, 4),
    (2, 7),
    (-2, 7),
    (7, 2),
    (-7, 2),
    (3, 7),
    (-3, 7),
    (7, 3),
    (-7, 3),
    (5, 6),
    (-5, 6),
    (6, 5),
    (-6, 5),
    (8, 0),
    (4, 7),
    (-4, 7),
    (7, 4),
    (-7, 4),
    (8, 1),
    (8, 2),
    (6, 6),
    (-6, 6),
    (8, 3),
    (5, 7),
    (-5, 7),
    (7, 5),
    (-7, 5),
    (8, 4),
    (6, 7),
    (-6, 7),
    (7, 6),
    (-7, 6),
    (8, 5),
    (7, 7),
    (-7, 7),
    (8, 6),
    (8, 7),
];

/// An LZ77 length or distance from its prefix symbol and extra bits
/// (eighteen at most, which the buffer must hold).
#[inline(always)]
fn prefix_value(reader: &mut BitReader<'_>, symbol: u32) -> usize {
    if symbol < 4 {
        return symbol as usize + 1;
    }
    let extra = ((symbol - 2) >> 1).min(18);
    let offset = (2 + (symbol & 1)) << extra;
    (offset + reader.take(extra)) as usize + 1
}

#[inline]
fn cache_index(argb: u32, bits: u32) -> usize {
    (0x1e35_a7bd_u32.wrapping_mul(argb) >> (32 - bits)) as usize
}

fn div_round_up(value: usize, bits: u32) -> usize {
    (value + (1 << bits) - 1) >> bits
}

/// Decodes one entropy-coded image of `width` by `height` pixels. The
/// main image (`level0`) may carry meta prefix codes chosen per tile by
/// an entropy image; sub-images (transform data) may not.
fn decode_image(
    reader: &mut BitReader<'_>,
    width: usize,
    height: usize,
    level0: bool,
) -> Result<Vec<u32>, WebpError> {
    let cache_bits = if reader.bits(1)? == 1 {
        let bits = reader.bits(4)?;
        if !(1..=11).contains(&bits) {
            return fail("bad color cache size");
        }
        bits
    } else {
        0
    };
    let mut tile_bits = 0u32;
    let mut tiles_wide = 0usize;
    let mut meta: Vec<u32> = Vec::new();
    let mut group_count = 1usize;
    if level0 && reader.bits(1)? == 1 {
        tile_bits = reader.bits(3)? + 2;
        tiles_wide = div_round_up(width, tile_bits);
        let tiles_high = div_round_up(height, tile_bits);
        let entropy = decode_image(reader, tiles_wide, tiles_high, false)?;
        meta = entropy.iter().map(|argb| (argb >> 8) & 0xffff).collect();
        group_count = meta.iter().copied().max().unwrap_or(0) as usize + 1;
    }
    let cache_size = if cache_bits > 0 {
        1usize << cache_bits
    } else {
        0
    };
    let mut groups = Vec::with_capacity(group_count);
    for _ in 0..group_count {
        groups.push(Group {
            green: read_prefix(reader, 256 + 24 + cache_size)?,
            red: read_prefix(reader, 256)?,
            blue: read_prefix(reader, 256)?,
            alpha: read_prefix(reader, 256)?,
            distance: read_prefix(reader, 40)?,
        });
    }
    let total = width * height;
    let mut pixels = vec![0u32; total];
    // The cache holds the pixels before `cached`. A literal goes in as
    // it is written when the cache is up to date (a store; without a
    // cache the stores go to two slots nothing reads); the pixels of a
    // back-reference wait until a slot is next looked up, which in a
    // flat image is seldom or never.
    let slot_bits = cache_bits.max(1);
    let mut cache = vec![0u32; 1 << slot_bits];
    let mut cached = 0usize;
    let mut at = 0usize;
    while at < total {
        if reader.overrun() {
            return fail("lossless data cut short");
        }
        // The pixels from here to the end of the tile on this row are
        // coded with one group of codes (all of them, with no tiles):
        // the loop over them asks nothing about where it is.
        let (group, run_end) = if meta.is_empty() {
            (&groups[0], total)
        } else {
            let (x, y) = (at % width, at / width);
            let index = meta[(y >> tile_bits) * tiles_wide + (x >> tile_bits)] as usize;
            let tile_end = (((x >> tile_bits) + 1) << tile_bits).min(width);
            (&groups[index], at + (tile_end - x))
        };
        while at < run_end {
            // A fill leaves 56 bits: three codes of fifteen, or a code
            // and a length's or a distance's extra bits.
            reader.fill();
            let code = group.green.read(reader);
            if code < 256 {
                // Each code read waits for the one before it; a channel
                // with one value (alpha in an opaque image, red and
                // blue in a gray one) is not read at all.
                let red = match group.red.only {
                    Some(red) => red,
                    None => group.red.read(reader),
                };
                let blue = match group.blue.only {
                    Some(blue) => blue,
                    None => group.blue.read(reader),
                };
                let alpha = match group.alpha.only {
                    Some(alpha) => alpha,
                    None => {
                        reader.fill();
                        group.alpha.read(reader)
                    }
                };
                let argb = (alpha << 24) | (red << 16) | (code << 8) | blue;
                pixels[at] = argb;
                if cached == at {
                    cache[cache_index(argb, slot_bits)] = argb;
                    cached = at + 1;
                }
                at += 1;
            } else if code < 256 + 24 {
                let length = prefix_value(reader, code - 256);
                reader.fill();
                let distance_symbol = group.distance.read(reader);
                let distance_code = prefix_value(reader, distance_symbol);
                let distance = if distance_code > 120 {
                    distance_code - 120
                } else {
                    let (dx, dy) = DISTANCE_MAP[distance_code - 1];
                    let value = i64::from(dx) + i64::from(dy) * width as i64;
                    value.max(1) as usize
                };
                if distance > at || length > total - at {
                    return fail("back-reference outside the image");
                }
                if distance >= length {
                    pixels.copy_within(at - distance..at - distance + length, at);
                } else if distance == 1 {
                    let value = pixels[at - 1];
                    pixels[at..at + length].fill(value);
                } else {
                    for index in at..at + length {
                        pixels[index] = pixels[index - distance];
                    }
                }
                at += length;
            } else {
                let index = (code - 280) as usize;
                if index >= cache_size {
                    return fail("color cache index out of range");
                }
                for argb in &pixels[cached..at] {
                    cache[cache_index(*argb, slot_bits)] = *argb;
                }
                // The pixel goes back in like any other: a slot never
                // written holds a transparent black that belongs in
                // slot zero.
                let argb = cache[index];
                pixels[at] = argb;
                cache[cache_index(argb, slot_bits)] = argb;
                cached = at + 1;
                at += 1;
            }
        }
    }
    if reader.overrun() {
        return fail("lossless data cut short");
    }
    Ok(pixels)
}

// ------------------------------------------------------------- transforms

enum Transform {
    Predictor {
        bits: u32,
        data: Vec<u32>,
        width: usize,
    },
    CrossColor {
        bits: u32,
        data: Vec<u32>,
        width: usize,
    },
    SubtractGreen,
    ColorIndexing {
        table: Vec<u32>,
        width_bits: u32,
        width: usize,
    },
}

#[inline]
fn average(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xfefe_fefe) >> 1) + (a & b)
}

#[inline]
fn channel(value: u32, shift: u32) -> i32 {
    ((value >> shift) & 0xff) as i32
}

#[inline]
fn clamp_add_subtract_half(a: u32, b: u32) -> u32 {
    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
    let mut out = [0u8; 4];
    for (index, value) in out.iter_mut().enumerate() {
        let x = i32::from(a[index]);
        *value = (x + (x - i32::from(b[index])) / 2).clamp(0, 255) as u8;
    }
    u32::from_le_bytes(out)
}

#[inline]
fn select(top: u32, left: u32, top_left: u32) -> u32 {
    let mut difference = 0i32;
    for shift in [24, 16, 8, 0] {
        let from_left = (channel(left, shift) - channel(top_left, shift)).abs();
        let from_top = (channel(top, shift) - channel(top_left, shift)).abs();
        difference += from_left - from_top;
    }
    if difference <= 0 { top } else { left }
}

#[inline]
fn add_pixels(a: u32, b: u32) -> u32 {
    let alpha_green = (a & 0xff00_ff00).wrapping_add(b & 0xff00_ff00);
    let red_blue = (a & 0x00ff_00ff).wrapping_add(b & 0x00ff_00ff);
    (alpha_green & 0xff00_ff00) | (red_blue & 0x00ff_00ff)
}

/// Undoes prediction over `row[from..to]` under a predictor that does
/// not look left: each pixel from the row above alone, so the span is
/// one loop over four slices that the compiler turns into vector code.
/// The row's last pixel has nothing above and to its right; the row's
/// first pixel stands in (the format's rule).
#[inline(always)]
fn unpredict_from_above(
    row: &mut [u32],
    top: &[u32],
    from: usize,
    to: usize,
    predict: impl Fn(u32, u32, u32) -> u32,
) {
    let last = row.len() - 1;
    let inner = to.min(last);
    if from < inner {
        let spans = row[from..inner]
            .iter_mut()
            .zip(&top[from..inner])
            .zip(&top[from - 1..inner - 1])
            .zip(&top[from + 1..inner + 1]);
        for (((pixel, above), above_left), above_right) in spans {
            *pixel = add_pixels(*pixel, predict(*above, *above_left, *above_right));
        }
    }
    if to > last {
        let predicted = predict(top[last], top[last - 1], row[0]);
        row[last] = add_pixels(row[last], predicted);
    }
}

/// Undoes prediction over `row[from..to]` under a predictor that looks
/// left: each pixel waits for the one before it, which is carried in
/// hand.
#[inline(always)]
fn unpredict_from_left(
    row: &mut [u32],
    top: &[u32],
    from: usize,
    to: usize,
    predict: impl Fn(u32, u32, u32, u32) -> u32,
) {
    let last = row.len() - 1;
    let inner = to.min(last);
    let mut left = row[from - 1];
    if from < inner {
        let spans = row[from..inner]
            .iter_mut()
            .zip(&top[from..inner])
            .zip(&top[from - 1..inner - 1])
            .zip(&top[from + 1..inner + 1]);
        for (((pixel, above), above_left), above_right) in spans {
            left = add_pixels(*pixel, predict(left, *above, *above_left, *above_right));
            *pixel = left;
        }
    }
    if to > last {
        let predicted = predict(left, top[last], top[last - 1], row[0]);
        row[last] = add_pixels(row[last], predicted);
    }
}

/// Undoes prediction over `row[from..to]` under the gradient predictor
/// (left plus above less above-left, each channel held to a byte): the
/// one a photograph's tiles mostly choose, and the one predictor with a
/// loop of its own. Every pixel waits for the one before; what does
/// not (the slope above) is worked out beside that path, and the pixel
/// to the left is carried as its four channels, not packed and taken
/// apart again.
fn unpredict_gradient(row: &mut [u32], top: &[u32], from: usize, to: usize) {
    let mut left = row[from - 1].to_le_bytes().map(i16::from);
    let spans = row[from..to]
        .iter_mut()
        .zip(&top[from..to])
        .zip(&top[from - 1..to - 1]);
    for ((pixel, above), above_left) in spans {
        let residual = pixel.to_le_bytes();
        let above = above.to_le_bytes();
        let above_left = above_left.to_le_bytes();
        let mut out = [0u8; 4];
        for channel in 0..4 {
            let slope = i16::from(above[channel]) - i16::from(above_left[channel]);
            let predicted = (left[channel] + slope).clamp(0, 255) as u8;
            out[channel] = predicted.wrapping_add(residual[channel]);
            left[channel] = i16::from(out[channel]);
        }
        *pixel = u32::from_le_bytes(out);
    }
}

/// Undoes prediction over `row[from..to]` (one tile's pixels on the
/// row, `from` past the row's first) under the tile's predictor. The
/// predictor is chosen once a span, not once a pixel.
fn unpredict_span(mode: u32, row: &mut [u32], top: &[u32], from: usize, to: usize) {
    match mode {
        1 => unpredict_from_left(row, top, from, to, |left, _, _, _| left),
        2 => unpredict_from_above(row, top, from, to, |above, _, _| above),
        5 => unpredict_from_left(row, top, from, to, |left, above, _, above_right| {
            average(average(left, above_right), above)
        }),
        7 => unpredict_from_left(row, top, from, to, |left, above, _, _| average(left, above)),
        11 => unpredict_from_left(row, top, from, to, |left, above, above_left, _| {
            select(above, left, above_left)
        }),
        12 => unpredict_gradient(row, top, from, to),
        13 => unpredict_from_left(row, top, from, to, |left, above, above_left, _| {
            clamp_add_subtract_half(average(left, above), above_left)
        }),
        // The predictors encoders seldom choose share a loop.
        _ => unpredict_from_left(
            row,
            top,
            from,
            to,
            |left, above, above_left, above_right| {
                predict_seldom(mode, left, above, above_left, above_right)
            },
        ),
    }
}

/// The predictors without a loop of their own.
#[inline(never)]
fn predict_seldom(mode: u32, left: u32, above: u32, above_left: u32, above_right: u32) -> u32 {
    match mode {
        3 => above_right,
        4 => above_left,
        6 => average(left, above_left),
        8 => average(above_left, above),
        9 => average(above, above_right),
        10 => average(average(left, above_left), average(above, above_right)),
        // Black: mode 0 and the two the format leaves unused.
        _ => 0xff00_0000,
    }
}

/// Undoes prediction on row `y`, given the row above as prediction
/// left it (unused for the first row).
fn unpredict_row(
    row: &mut [u32],
    top: &[u32],
    y: usize,
    bits: u32,
    data: &[u32],
    tiles_wide: usize,
) {
    let width = row.len();
    if width == 0 {
        return;
    }
    if y == 0 {
        // Top-left is predicted from black, the rest of the top row from the left.
        let mut left = 0xff00_0000;
        for pixel in row.iter_mut() {
            left = add_pixels(*pixel, left);
            *pixel = left;
        }
        return;
    }
    // The left column from the pixel above.
    row[0] = add_pixels(row[0], top[0]);
    // The row's tiles and their predictors; neighbors under the same
    // one are undone as one span (an image may have a tile every four
    // pixels and one predictor throughout).
    let tile_row = (y >> bits) * tiles_wide;
    let tiles = &data[tile_row..tile_row + div_round_up(width, bits)];
    let mode_of = |tile: usize| (tiles[tile] >> 8) & 15;
    let mut x = 1usize;
    while x < width {
        let mode = mode_of(x >> bits);
        let mut next = (x >> bits) + 1;
        while next < tiles.len() && mode_of(next) == mode {
            next += 1;
        }
        let end = (next << bits).min(width);
        unpredict_span(mode, row, top, x, end);
        x = end;
    }
}

fn inverse_predictor(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    bits: u32,
    data: &[u32],
    tiles_wide: usize,
) {
    if width == 0 || height == 0 {
        return;
    }
    unpredict_row(&mut pixels[..width], &[], 0, bits, data, tiles_wide);
    for y in 1..height {
        let (before, rest) = pixels.split_at_mut(y * width);
        let top = &before[(y - 1) * width..];
        unpredict_row(&mut rest[..width], top, y, bits, data, tiles_wide);
    }
}

#[inline]
fn color_delta(multiplier: u8, value: u8) -> i32 {
    (i32::from(multiplier as i8) * i32::from(value as i8)) >> 5
}

/// Undoes the cross-color transform on row `y`. A tile's three
/// multipliers are read once for its pixels on the row.
fn uncross_row(row: &mut [u32], y: usize, bits: u32, data: &[u32], tiles_wide: usize) {
    let tile_row = (y >> bits) * tiles_wide;
    for (tile, span) in row.chunks_mut(1 << bits).enumerate() {
        let element = data[tile_row + tile];
        let green_to_red = element as u8;
        let green_to_blue = (element >> 8) as u8;
        let red_to_blue = (element >> 16) as u8;
        for pixel in span {
            let argb = *pixel;
            let green = (argb >> 8) as u8;
            let mut red = ((argb >> 16) & 0xff) as i32;
            let mut blue = (argb & 0xff) as i32;
            red += color_delta(green_to_red, green);
            red &= 0xff;
            blue += color_delta(green_to_blue, green);
            blue += color_delta(red_to_blue, red as u8);
            blue &= 0xff;
            *pixel = (argb & 0xff00_ff00) | ((red as u32) << 16) | blue as u32;
        }
    }
}

fn inverse_cross_color(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    bits: u32,
    data: &[u32],
    tiles_wide: usize,
) {
    if width == 0 {
        return;
    }
    for (y, row) in pixels.chunks_exact_mut(width).take(height).enumerate() {
        uncross_row(row, y, bits, data, tiles_wide);
    }
}

/// Adds green back to red and blue.
fn add_green(pixels: &mut [u32]) {
    for argb in pixels.iter_mut() {
        let green = (*argb >> 8) & 0xff;
        let red_blue = (*argb & 0x00ff_00ff).wrapping_add((green << 16) | green);
        *argb = (*argb & 0xff00_ff00) | (red_blue & 0x00ff_00ff);
    }
}

/// Undoes the transforms of an image without a palette a row at a
/// time, every transform on a row while the row is at hand (one after
/// another over the whole image, each pass read and wrote all of it).
/// Prediction reads the row above as prediction left it, before the
/// transforms after it: that row is kept apart.
fn undo_by_rows(pixels: &mut [u32], width: usize, transforms: &[Transform]) {
    if width == 0 {
        return;
    }
    let mut above = vec![0u32; width];
    for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
        for transform in transforms.iter().rev() {
            match transform {
                Transform::Predictor { bits, data, width } => {
                    let tiles_wide = div_round_up(*width, *bits);
                    unpredict_row(row, &above, y, *bits, data, tiles_wide);
                    above.copy_from_slice(row);
                }
                Transform::CrossColor { bits, data, width } => {
                    let tiles_wide = div_round_up(*width, *bits);
                    uncross_row(row, y, *bits, data, tiles_wide);
                }
                Transform::SubtractGreen => add_green(row),
                Transform::ColorIndexing { .. } => {}
            }
        }
    }
}

/// A palette image's colors, one for every index a pixel can hold (zero
/// past the table's end, so a lookup needs no check), and how its
/// indexes are packed: `1 << width_bits` to a pixel of the coded image,
/// in the green channel, the first in the low bits.
pub(crate) struct Palette {
    pub(crate) colors: [u32; 256],
    pub(crate) width_bits: u32,
}

impl Palette {
    fn new(table: &[u32], width_bits: u32) -> Palette {
        let mut colors = [0u32; 256];
        for (slot, color) in colors.iter_mut().zip(table) {
            *slot = *color;
        }
        Palette { colors, width_bits }
    }

    /// The bits of one index, and the mask that cuts one out.
    pub(crate) fn index_bits(&self) -> (u32, u32) {
        let bits = 8 >> self.width_bits;
        (bits, (1u32 << bits) - 1)
    }
}

/// Reads a VP8L image stream (after the header): the transforms, then
/// the main image, then applies the transforms in reverse.
pub(crate) fn decode_stream(
    reader: &mut BitReader<'_>,
    width: usize,
    height: usize,
) -> Result<Vec<u32>, WebpError> {
    let (pixels, _) = decode_packed(reader, width, height, false)?;
    Ok(pixels)
}

/// `decode_stream`, but with `keep_palette` a palette image whose
/// indexing is the last transform to undo comes back as its packed
/// indexes and its palette: the caller turns them straight into its own
/// pixels, where expanding them here wrote four bytes a pixel for the
/// caller to read back.
fn decode_packed(
    reader: &mut BitReader<'_>,
    width: usize,
    height: usize,
    keep_palette: bool,
) -> Result<(Vec<u32>, Option<Palette>), WebpError> {
    let mut transforms: Vec<Transform> = Vec::new();
    let mut coded_width = width;
    let mut seen = [false; 4];
    while reader.bits(1)? == 1 {
        let kind = reader.bits(2)? as usize;
        if seen[kind] {
            return fail("a transform appears twice");
        }
        seen[kind] = true;
        match kind {
            0 | 1 => {
                let bits = reader.bits(3)? + 2;
                let tiles_wide = div_round_up(coded_width, bits);
                let tiles_high = div_round_up(height, bits);
                let data = decode_image(reader, tiles_wide, tiles_high, false)?;
                if kind == 0 {
                    transforms.push(Transform::Predictor {
                        bits,
                        data,
                        width: coded_width,
                    });
                } else {
                    transforms.push(Transform::CrossColor {
                        bits,
                        data,
                        width: coded_width,
                    });
                }
            }
            2 => transforms.push(Transform::SubtractGreen),
            _ => {
                let size = reader.bits(8)? as usize + 1;
                let mut table = decode_image(reader, size, 1, false)?;
                for index in 1..size {
                    table[index] = add_pixels(table[index], table[index - 1]);
                }
                let width_bits = match size {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                transforms.push(Transform::ColorIndexing {
                    table,
                    width_bits,
                    width: coded_width,
                });
                coded_width = div_round_up(coded_width, width_bits);
            }
        }
    }
    let mut pixels = decode_image(reader, coded_width, height, true)?;
    let mut kept = None;
    let indexed = transforms
        .iter()
        .any(|transform| matches!(transform, Transform::ColorIndexing { .. }));
    if !indexed {
        undo_by_rows(&mut pixels, width, &transforms);
        return Ok((pixels, kept));
    }
    for (order, transform) in transforms.iter().enumerate().rev() {
        match transform {
            Transform::Predictor { bits, data, width } => {
                let tiles_wide = div_round_up(*width, *bits);
                inverse_predictor(&mut pixels, *width, height, *bits, data, tiles_wide);
            }
            Transform::CrossColor { bits, data, width } => {
                let tiles_wide = div_round_up(*width, *bits);
                inverse_cross_color(&mut pixels, *width, height, *bits, data, tiles_wide);
            }
            Transform::SubtractGreen => add_green(&mut pixels),
            Transform::ColorIndexing {
                table,
                width_bits,
                width,
            } => {
                let palette = Palette::new(table, *width_bits);
                // The transform read first is undone last: nothing
                // comes after it.
                if keep_palette && order == 0 {
                    kept = Some(palette);
                    continue;
                }
                let packed_width = div_round_up(*width, *width_bits);
                let (per_pixel, mask) = palette.index_bits();
                // The rows walked as rows, a packed pixel's indexes
                // shifted out one after another, so no pixel computes
                // where it is.
                let group = 1usize << width_bits;
                let mut expanded = vec![0u32; width * height];
                let rows = expanded
                    .chunks_exact_mut((*width).max(1))
                    .zip(pixels.chunks_exact(packed_width.max(1)));
                for (row, packed_row) in rows {
                    for (cells, packed) in row.chunks_mut(group).zip(packed_row) {
                        let mut indexes = *packed >> 8;
                        for cell in cells {
                            *cell = palette.colors[((indexes & mask) & 0xff) as usize];
                            indexes >>= per_pixel;
                        }
                    }
                }
                pixels = expanded;
            }
        }
    }
    Ok((pixels, kept))
}

/// A decoded VP8L chunk: its size, whether alpha is used, and its
/// pixels, as ARGB or, with a palette, as packed indexes into it.
pub(crate) struct Lossless {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) alpha: bool,
    pub(crate) pixels: Vec<u32>,
    pub(crate) palette: Option<Palette>,
}

/// A whole VP8L chunk: the header, then the image stream. A palette
/// image may come back as its packed indexes (see `decode_packed`).
pub(crate) fn decode_indexed(bytes: &[u8]) -> Result<Lossless, WebpError> {
    if bytes.first() != Some(&0x2f) {
        return fail("bad lossless signature");
    }
    let mut reader = BitReader::new(&bytes[1..]);
    let width = reader.bits(14)? + 1;
    let height = reader.bits(14)? + 1;
    let alpha = reader.bits(1)? == 1;
    if reader.bits(3)? != 0 {
        return fail("unknown lossless version");
    }
    let (pixels, palette) = decode_packed(&mut reader, width as usize, height as usize, true)?;
    Ok(Lossless {
        width,
        height,
        alpha,
        pixels,
        palette,
    })
}
