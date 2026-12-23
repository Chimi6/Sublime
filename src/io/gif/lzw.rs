//! LZW as GIF uses it: codes least significant bit first, starting one bit
//! wider than the image's minimum code size and growing to 12 bits, each
//! width one code later than in TIFF; a full table that stays in use until
//! a clear code comes; and data in pieces of up to 255 bytes. `io::lzw` is
//! the TIFF and PDF variant (most significant bit first, bytes only, whole
//! strips), too different to share a loop with.

/// Codes in a full table.
const TABLE: usize = 4096;
/// A code that is not one.
const NONE: u16 = u16::MAX;

/// Decodes an image's indexes a piece of data at a time. A string in the
/// table is a place in the indexes already decoded: every string a GIF
/// encoder adds stands there, the last code's string and one index more.
pub(super) struct Decoder {
    clear: u16,
    next: u16,
    width: u32,
    least_width: u32,
    buffer: u64,
    count: u32,
    /// Where the last code's string starts and how long it is; length 0
    /// after a clear.
    last_start: usize,
    last_length: usize,
    starts: Vec<u32>,
    lengths: Vec<u16>,
    /// The end code came, or the image is full.
    pub(super) is_done: bool,
}

/// A code that names no string.
pub(super) struct BadCode;

impl Decoder {
    /// `code_size` is the image's minimum code size, 1 to 8.
    pub(super) fn new(code_size: u32) -> Decoder {
        let clear = 1u16 << code_size;
        Decoder {
            clear,
            next: clear + 2,
            width: code_size + 1,
            least_width: code_size + 1,
            buffer: 0,
            count: 0,
            last_start: 0,
            last_length: 0,
            starts: vec![0; TABLE],
            lengths: vec![0; TABLE],
            is_done: false,
        }
    }

    /// Decodes `data` into `out` from `filled` on; returns how much of
    /// `out` is filled. Stops when it is full.
    pub(super) fn feed(
        &mut self,
        data: &[u8],
        out: &mut [u8],
        mut filled: usize,
    ) -> Result<usize, BadCode> {
        let mut rest = data;
        while !self.is_done {
            while self.count < self.width {
                if let Some((word, after)) = rest.split_first_chunk::<4>() {
                    self.buffer |= u64::from(u32::from_le_bytes(*word)) << self.count;
                    self.count += 32;
                    rest = after;
                } else if let Some((byte, after)) = rest.split_first() {
                    self.buffer |= u64::from(*byte) << self.count;
                    self.count += 8;
                    rest = after;
                } else {
                    return Ok(filled);
                }
            }
            let code = (self.buffer & ((1 << self.width) - 1)) as u16;
            self.buffer >>= self.width;
            self.count -= self.width;
            if code < self.clear {
                self.add_string();
                self.last_start = filled;
                self.last_length = 1;
                out[filled] = code as u8;
                filled += 1;
            } else if code == self.clear {
                self.next = self.clear + 2;
                self.width = self.least_width;
                self.last_length = 0;
                continue;
            } else if code == self.clear + 1 {
                self.is_done = true;
                return Ok(filled);
            } else {
                // The string the last code began is added first, so that a
                // code for it (it starts with its own last index) is found.
                if self.last_length == 0 {
                    return Err(BadCode);
                }
                self.add_string();
                if code >= self.next {
                    return Err(BadCode);
                }
                let start = self.starts[usize::from(code)] as usize;
                let length = usize::from(self.lengths[usize::from(code)]);
                self.last_start = filled;
                self.last_length = length;
                filled = copy_within(out, start, filled, length);
            }
            self.is_done = filled == out.len();
        }
        Ok(filled)
    }

    /// Adds the last code's string and the index that follows it, which the
    /// caller is about to write.
    #[inline]
    fn add_string(&mut self) {
        if self.last_length == 0 || usize::from(self.next) >= TABLE {
            return;
        }
        let slot = usize::from(self.next);
        self.starts[slot] = self.last_start as u32;
        self.lengths[slot] = (self.last_length + 1) as u16;
        self.next += 1;
        if self.next >= 1 << self.width && self.width < 12 {
            self.width += 1;
        }
    }
}

/// Copies `length` indexes from `start` to `at`, one after another (the
/// two may overlap), as far as `out` goes; returns where the copy ends.
#[inline]
fn copy_within(out: &mut [u8], start: usize, at: usize, length: usize) -> usize {
    let end = (at + length).min(out.len());
    if at - start >= 16 && at + 16 <= out.len() && length <= 16 {
        // Most strings are short: sixteen are copied whatever the length,
        // and what is past it is written over by the next.
        let mut held = [0u8; 16];
        held.copy_from_slice(&out[start..start + 16]);
        out[at..at + 16].copy_from_slice(&held);
        return end;
    }
    if start + (end - at) <= at {
        let (before, after) = out.split_at_mut(at);
        after[..end - at].copy_from_slice(&before[start..start + end - at]);
        return end;
    }
    for to in at..end {
        out[to] = out[to - (at - start)];
    }
    end
}

/// Slots of the encoder's hash table: four for each code.
const SLOTS: usize = 1 << 14;
/// Encodes indexes, one image after another with the same tables.
pub(super) struct Encoder {
    /// A string by its first part's code and its last index: the key, 1
    /// more than it, so that 0 is an empty slot, and the code.
    keys: Vec<u32>,
    codes: Vec<u16>,
    bytes: Vec<u8>,
    buffer: u64,
    count: u32,
}

impl Encoder {
    pub(super) fn new() -> Encoder {
        Encoder {
            keys: vec![0; SLOTS],
            codes: vec![0; SLOTS],
            bytes: Vec::new(),
            buffer: 0,
            count: 0,
        }
    }

    #[inline]
    fn put(&mut self, code: u16, width: u32) {
        self.buffer |= u64::from(code) << self.count;
        self.count += width;
        while self.count >= 8 {
            self.bytes.push(self.buffer as u8);
            self.buffer >>= 8;
            self.count -= 8;
        }
    }

    /// The slot of the string `prefix` then `index`, or the empty one where
    /// it would go.
    #[inline]
    fn slot(&self, prefix: u16, index: u8) -> (usize, bool) {
        let key = ((u32::from(prefix) << 8) | u32::from(index)) + 1;
        let mut slot = (key.wrapping_mul(0x9e37_79b1) >> 18) as usize;
        loop {
            let found = self.keys[slot % SLOTS];
            if found == key {
                return (slot % SLOTS, true);
            }
            if found == 0 {
                return (slot % SLOTS, false);
            }
            slot += 1;
        }
    }

    /// The data of an image: its minimum code size and then the codes in
    /// blocks. Where `either` names another index than `indexes`, both show
    /// the same there and whichever lengthens a string is written.
    pub(super) fn encode(
        &mut self,
        indexes: &[u8],
        either: Option<&[u8]>,
        code_size: u32,
        out: &mut Vec<u8>,
    ) {
        let code_size = code_size.max(2);
        let clear = 1u16 << code_size;
        self.bytes.clear();
        self.buffer = 0;
        self.count = 0;
        let mut width = code_size + 1;
        let mut next = clear + 2;
        self.keys.fill(0);
        self.put(clear, width);
        let mut prefix = NONE;
        for (at, index) in indexes.iter().enumerate() {
            let other = either.map_or(*index, |either| either[at]);
            if prefix == NONE {
                prefix = u16::from(*index);
                continue;
            }
            let (slot, is_found) = self.slot(prefix, *index);
            if is_found {
                prefix = self.codes[slot];
                continue;
            }
            if other != *index {
                let (slot, is_found) = self.slot(prefix, other);
                if is_found {
                    prefix = self.codes[slot];
                    continue;
                }
            }
            self.put(prefix, width);
            let key = ((u32::from(prefix) << 8) | u32::from(*index)) + 1;
            prefix = u16::from(*index);
            self.keys[slot] = key;
            self.codes[slot] = next;
            if next == 1 << width && width < 12 {
                width += 1;
            }
            next += 1;
            if usize::from(next) == TABLE {
                // Keeping a full table for as long as it serves was tried:
                // it gained half a percent on some pictures and lost as
                // much on others.
                self.put(clear, width);
                width = code_size + 1;
                next = clear + 2;
                self.keys.fill(0);
            }
        }
        if prefix != NONE {
            self.put(prefix, width);
        }
        // The decoder adds a string for the last code too, which may widen
        // the end code.
        if next == 1 << width && width < 12 {
            width += 1;
        }
        self.put(clear + 1, width);
        if self.count > 0 {
            self.bytes.push(self.buffer as u8);
        }
        out.push(code_size as u8);
        for block in self.bytes.chunks(255) {
            out.push(block.len() as u8);
            out.extend_from_slice(block);
        }
        out.push(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes what `Encoder::encode` wrote.
    fn decoded(data: &[u8], length: usize) -> Vec<u8> {
        let mut out = vec![0; length];
        let mut decoder = Decoder::new(u32::from(data[0]));
        let mut filled = 0;
        let mut rest = &data[1..];
        while rest[0] != 0 {
            let (block, after) = rest[1..].split_at(usize::from(rest[0]));
            filled = decoder.feed(block, &mut out, filled).ok().unwrap();
            rest = after;
        }
        assert_eq!(filled, length);
        out
    }

    fn noise(length: usize, colors: u32) -> Vec<u8> {
        let mut state = 7u32;
        (0..length)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                ((state >> 16) % colors) as u8
            })
            .collect()
    }

    #[test]
    fn indexes_come_back_at_every_code_size_and_length() {
        let mut encoder = Encoder::new();
        for bits in 1..=8u32 {
            for length in [1, 2, 3, 5, 100, 5000, 200_000] {
                let runs = vec![1u8; length];
                for indexes in [noise(length, 1 << bits), runs] {
                    let mut data = Vec::new();
                    encoder.encode(&indexes, None, bits, &mut data);
                    assert_eq!(decoded(&data, length), indexes, "{bits} bits, {length}");
                }
            }
        }
    }

    #[test]
    fn a_change_of_picture_starts_the_table_again() {
        let mut indexes = noise(60_000, 4);
        indexes.extend(noise(60_000, 256));
        indexes.extend((0..60_000u32).map(|index| (index / 700) as u8));
        let mut data = Vec::new();
        Encoder::new().encode(&indexes, None, 8, &mut data);
        assert_eq!(decoded(&data, indexes.len()), indexes);
    }

    #[test]
    fn either_index_is_written_where_both_show_the_same() {
        let indexes = noise(20_000, 16);
        let either: Vec<u8> = indexes
            .iter()
            .enumerate()
            .map(|(at, index)| if at % 3 == 0 { 16 } else { *index })
            .collect();
        let mut data = Vec::new();
        let mut plain = Vec::new();
        Encoder::new().encode(&either, Some(&indexes), 5, &mut data);
        Encoder::new().encode(&indexes, None, 5, &mut plain);
        for (at, index) in decoded(&data, indexes.len()).iter().enumerate() {
            assert!(*index == indexes[at] || *index == either[at], "{at}");
        }
    }

    #[test]
    fn a_code_past_the_table_is_refused() {
        // Three bits a code: clear (4), then 6, which nothing has added.
        let mut out = [0; 8];
        assert!(Decoder::new(2).feed(&[0b0011_0100], &mut out, 0).is_err());
    }
}
