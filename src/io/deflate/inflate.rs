//! Inflate: stored, fixed-Huffman, and dynamic-Huffman blocks, decoded with
//! lookup tables whose entries hold all a symbol needs (a literal or
//! several, or a match's base and extra-bit count), so most symbols cost
//! one table read, from a 64-bit bit buffer refilled eight bytes at a
//! time.
//!
//! `Inflater` is resumable: it takes input in any pieces and produces
//! output up to a limit per call, so a reader can feed a file chunk by
//! chunk and take rows as they come without holding either whole. It
//! keeps the last 32 KiB of output for back-references. `inflate` is the
//! one-shot form over a complete buffer.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InflateError {
    /// The stream ended before the final block did.
    Truncated,
    /// A block type of 3, a bad stored-block length check, an over-subscribed
    /// or incomplete Huffman code, or a code with no symbol.
    Corrupt { offset: usize, what: &'static str },
    /// A back-reference before the start of the output.
    BadDistance { offset: usize },
    /// Output would exceed the caller's limit.
    TooLarge,
}

impl fmt::Display for InflateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InflateError::Truncated => write!(formatter, "deflate stream truncated"),
            InflateError::Corrupt { offset, what } => {
                write!(formatter, "deflate stream corrupt at byte {offset}: {what}")
            }
            InflateError::BadDistance { offset } => write!(
                formatter,
                "deflate back-reference at byte {offset} reaches before the output"
            ),
            InflateError::TooLarge => write!(formatter, "inflated output exceeds the limit"),
        }
    }
}

impl std::error::Error for InflateError {}

/// History kept behind the drained output for back-references.
const WINDOW: usize = 32 * 1024;
/// Drained bytes are compacted away once this many pile up.
const COMPACT_AT: usize = 4 * WINDOW;

/// A bit reader over one input piece; its buffer persists across pieces.
struct BitReader<'a> {
    bytes: &'a [u8],
    position: usize,
    buffer: u64,
    count: u32,
}

impl<'a> BitReader<'a> {
    /// Tops the buffer up: eight bytes at once while the input has them,
    /// then one at a time to the end.
    #[inline(always)]
    fn refill(&mut self) {
        if self.count <= 56 {
            if let Some(word) = self.bytes.get(self.position..self.position + 8) {
                let word = u64::from_le_bytes([
                    word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7],
                ]);
                // Only the bytes taken go in: bits above `count` stay
                // zero, as a stored block may consume the rest of the
                // word from the slice directly.
                let taken = (63 - self.count) / 8;
                let mask = (1u64 << (taken * 8)) - 1;
                self.buffer |= (word & mask) << self.count;
                self.position += taken as usize;
                self.count += taken * 8;
                return;
            }
        }
        while self.count <= 56 {
            match self.bytes.get(self.position) {
                Some(byte) => {
                    self.buffer |= u64::from(*byte) << self.count;
                    self.count += 8;
                    self.position += 1;
                }
                None => return,
            }
        }
    }

    #[inline]
    fn bits(&mut self, n: u32) -> Result<u32, InflateError> {
        if n == 0 {
            return Ok(0);
        }
        if self.count < n {
            self.refill();
            if self.count < n {
                return Err(InflateError::Truncated);
            }
        }
        let value = (self.buffer & ((1u64 << n) - 1)) as u32;
        self.buffer >>= n;
        self.count -= n;
        Ok(value)
    }

    fn align_to_byte(&mut self) {
        let drop = self.count % 8;
        self.buffer >>= drop;
        self.count -= drop;
    }

    /// Whole bytes taken into the buffer but not yet decoded; they may
    /// have come from an earlier piece.
    fn buffered_bytes(&self) -> usize {
        (self.count / 8) as usize
    }

    /// True when the piece cannot refill a whole word: the end is near.
    #[inline]
    fn near_end(&self) -> bool {
        self.position + 8 > self.bytes.len()
    }
}

/// The literal/length table's first level covers this many input bits
/// on a long stream; longer codes go through a second-level table.
/// Twelve bits keeps the table in L1 and holds up to three literals in
/// one entry when their codes are short, which cuts the lookups on
/// literal-heavy data.
const PRIMARY_BITS: u32 = 12;
const PRIMARY_SIZE: usize = 1 << PRIMARY_BITS;
/// On a short stream the first level is only as wide as the longest
/// code, up to this: a table of a thousand entries is filled in a
/// fraction of the time, and few symbols are left to pay a second
/// lookup.
const SHORT_BITS: u32 = 10;
/// The first level of the distance table, and of the table for the
/// code lengths' own code, whose codes are at most seven bits.
const DISTANCE_BITS: u32 = 9;
const PRECODE_BITS: u32 = 7;
/// Deflate codes are at most this long.
const MAX_CODE_BITS: u32 = 15;
/// A literal or match is at most this long: two codes of fifteen bits
/// with five and thirteen extra bits.
const MAX_SYMBOL_BITS: u32 = 48;
/// The longest match.
const MAX_MATCH: usize = 258;
/// The fast loop sizes its output this much at a time.
const SLAB: usize = 1 << 20;
/// The output room one round of the fast loop may write into: the
/// longest match, copied sixteen bytes at a time.
const ROOM: usize = MAX_MATCH + 16;
/// A stream shorter than this decodes from narrow tables with one
/// literal an entry: filling a wide table and folding literals together
/// cost more than they save on so few symbols.
const LONG_FROM: usize = 4096;

/// Entry layout, one for every table. Bits 0 to 5: the bits to consume,
/// all of them (a length's or distance's code and the extra bits after
/// it), so one shift takes the symbol and the entry needs no masking
/// first: a shift reads only those bits of its count (libdeflate's
/// layout). Zero marks an unused code. Bits 6 and 7: how many literals
/// the entry holds, with the literal bytes in bits 8 up; zero for
/// anything else, and only then do the flags mean anything. `POINTER`:
/// the code is longer than the first level; bits 16 up are where its
/// second-level table starts, bits 8 to 11 that table's width, and the
/// bits to consume are the first level's, so the entries behind it
/// count from there. `BASE`: a length or distance code, its base value
/// in bits 16 up and the length of its code alone in bits 8 to 11: the
/// extra bits are what is left of the consumed bits above the code.
/// `END`: the end-of-block code. An entry with bits to consume and none
/// of these is a code the format reserves (lengths 286 and 287,
/// distances 30 and 31). The code lengths' own code keeps its symbol in
/// bits 16 up.
const BITS_MASK: u32 = 63;
const COUNT_SHIFT: u32 = 6;
const COUNT_MASK: u32 = 3 << COUNT_SHIFT;
const CODE_SHIFT: u32 = 8;
const BASE: u32 = 1 << 12;
const POINTER: u32 = 1 << 13;
const END: u32 = 1 << 14;
const MAX_FOLDED: u32 = 3;
/// The largest alphabet: the fixed literal/length code.
const MAX_SYMBOLS: usize = 288;

/// A canonical Huffman code as a two-level lookup table indexed by the
/// next input bits (least significant first, as deflate packs them).
/// The first `1 << bits` entries are the first level; second-level
/// tables follow. The vector is reused from block to block.
#[derive(Default)]
struct Table {
    entries: Vec<u32>,
    bits: u32,
}

/// Why a code could not be read.
enum Fault {
    Truncated,
    NoSymbol,
}

/// Which alphabet a table decodes, which decides what its entries hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Alphabet {
    Precode,
    Literals,
    Distances,
}

/// The entry of a code `length` bits long, or of what is left of one
/// behind a second-level table.
fn entry_for(alphabet: Alphabet, symbol: usize, length: u32) -> u32 {
    let coded = |base: u16, extra: u8| {
        BASE | (u32::from(base) << 16) | (length << CODE_SHIFT) | (length + u32::from(extra))
    };
    match alphabet {
        Alphabet::Precode => ((symbol as u32) << 16) | length,
        Alphabet::Literals => match symbol {
            0..=255 => ((symbol as u32) << 8) | (1 << COUNT_SHIFT) | length,
            256 => END | length,
            _ => match LENGTH_BASE.get(symbol - 257) {
                Some(base) => coded(*base, LENGTH_EXTRA[symbol - 257]),
                None => length,
            },
        },
        Alphabet::Distances => match DISTANCE_BASE.get(symbol) {
            Some(base) => coded(*base, DISTANCE_EXTRA[symbol]),
            None => length,
        },
    }
}

/// How many extra bits follow a length's or distance's code.
fn extra_count(entry: u32) -> u32 {
    (entry & BITS_MASK) - ((entry >> CODE_SHIFT) & 15)
}

/// The extra bits of a length or distance: `taken` is the bit buffer as
/// it stood at the code, and the entry says how many bits code and
/// extra bits are together and how many the code alone.
#[inline(always)]
fn extra_bits(taken: u64, entry: u32) -> usize {
    let both = taken & ((1u64 << (entry & BITS_MASK)) - 1);
    (both >> ((entry >> CODE_SHIFT) & 15)) as usize
}

/// A code's symbols in code order (by length, then value) with each
/// one's code bit-reversed, as `Table::build` leaves them for
/// `fold_literals`.
struct Order {
    symbols: [u16; MAX_SYMBOLS],
    codes: [u16; MAX_SYMBOLS],
    used: usize,
}

impl Order {
    fn new() -> Order {
        Order {
            symbols: [0; MAX_SYMBOLS],
            codes: [0; MAX_SYMBOLS],
            used: 0,
        }
    }
}

impl Table {
    /// Lays the code out with a first level as wide as its longest
    /// code, kept between `least` and `most` bits. Symbols are taken in
    /// code order (by length, then value), so the codes come from a
    /// running counter and the codes behind one second-level table are
    /// neighbours. The first level grows with the code lengths: each
    /// code is stored once, in a table as wide as the code is long, and
    /// the table is copied onto its upper half each time it widens by a
    /// bit, which fills every repeat of every entry with a few block
    /// copies.
    fn build(
        &mut self,
        lengths: &[u8],
        alphabet: Alphabet,
        (least, most): (u32, u32),
        offset: usize,
        order: &mut Order,
    ) -> Result<(), InflateError> {
        let lengths = &lengths[..lengths.len().min(MAX_SYMBOLS)];
        let mut counts = [0u16; 16];
        for length in lengths {
            counts[usize::from(*length & 15)] += 1;
        }
        counts[0] = 0;
        let mut left = 1i32;
        let mut max_length = 0u32;
        for (length, count) in counts.iter().enumerate().skip(1) {
            left = (left << 1) - i32::from(*count);
            if left < 0 {
                return Err(InflateError::Corrupt {
                    offset,
                    what: "over-subscribed Huffman code",
                });
            }
            if *count != 0 {
                max_length = length as u32;
            }
        }
        let mut starts = [0u16; 16];
        let mut used = 0u16;
        for (start, count) in starts.iter_mut().zip(&counts) {
            *start = used;
            used += *count;
        }
        for (symbol, length) in lengths.iter().enumerate() {
            let length = usize::from(*length & 15);
            if length != 0 {
                order.symbols[usize::from(starts[length])] = symbol as u16;
                starts[length] += 1;
            }
        }
        order.used = usize::from(used);
        let bits = max_length.clamp(least, most);
        let primary = 1usize << bits;
        self.bits = bits;
        // Zeroed, so the codes an incomplete code leaves out read as
        // unused.
        self.entries.clear();
        self.entries.resize(primary, 0);
        let mut code = 0u32;
        let mut code_length = 0u32;
        // How many bits wide the first level is so far.
        let mut width = 0u32;
        // The second-level table being filled, and the first-level
        // index it hangs from.
        let mut prefix = usize::MAX;
        let mut sub_start = 0usize;
        let mut sub_size = 0usize;
        for position in 0..order.used {
            let symbol = usize::from(order.symbols[position]);
            let length = u32::from(lengths[symbol] & 15);
            if length != code_length {
                code <<= length - code_length;
                code_length = length;
                while width < length.min(bits) {
                    self.entries.copy_within(..1usize << width, 1usize << width);
                    width += 1;
                }
            }
            // The code bit-reversed, for indexing by the input.
            let reversed = (code.reverse_bits() >> (32 - length)) as usize;
            order.codes[position] = reversed as u16;
            code += 1;
            if length <= bits {
                self.entries[reversed] = entry_for(alphabet, symbol, length);
                counts[length as usize] -= 1;
                continue;
            }
            // Behind a second-level table an entry counts the bits past
            // the first level, which the pointer to the table consumes.
            let entry = entry_for(alphabet, symbol, length - bits);
            if reversed & (primary - 1) != prefix {
                // A new second-level table, wide enough for the longest
                // code behind this prefix: widened until the codes still
                // to come at each length fill it (zlib's sizing).
                prefix = reversed & (primary - 1);
                let mut sub_bits = length - bits;
                let mut room = 1i32 << sub_bits;
                while bits + sub_bits < max_length {
                    room -= i32::from(counts[(bits + sub_bits) as usize]);
                    if room <= 0 {
                        break;
                    }
                    sub_bits += 1;
                    room <<= 1;
                }
                sub_start = self.entries.len();
                sub_size = 1usize << sub_bits;
                self.entries.resize(sub_start + sub_size, 0);
                self.entries[prefix] =
                    POINTER | ((sub_start as u32) << 16) | (sub_bits << CODE_SHIFT) | bits;
            }
            let mut index = reversed >> bits;
            while index < sub_size {
                self.entries[sub_start + index] = entry;
                index += 1usize << (length - bits);
            }
            counts[length as usize] -= 1;
        }
        while width < bits {
            self.entries.copy_within(..1usize << width, 1usize << width);
            width += 1;
        }
        Ok(())
    }

    /// The entry of the next code, the code's bits consumed (a length's
    /// or distance's extra bits are the caller's to read).
    #[inline(always)]
    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u32, Fault> {
        if reader.count < MAX_CODE_BITS {
            reader.refill();
        }
        let first = (reader.buffer as usize) & ((1usize << self.bits) - 1);
        let mut entry = self.entries.get(first).copied().unwrap_or(0);
        let mut skipped = 0;
        if entry & (COUNT_MASK | POINTER) == POINTER {
            skipped = entry & BITS_MASK;
            let start = (entry >> 16) as usize;
            let width = (entry >> CODE_SHIFT) & 15;
            let index = ((reader.buffer >> skipped) as usize) & ((1usize << width) - 1);
            entry = self.entries.get(start + index).copied().unwrap_or(0);
        }
        let code = if entry & (COUNT_MASK | BASE) == BASE {
            (entry >> CODE_SHIFT) & 15
        } else {
            entry & BITS_MASK
        };
        if code == 0 {
            return Err(Fault::NoSymbol);
        }
        let length = skipped + code;
        if reader.count < length {
            return Err(Fault::Truncated);
        }
        reader.buffer >>= length;
        reader.count -= length;
        Ok(entry)
    }
}

/// Folds literals: where a literal's code leaves room in the first
/// level's bits for whole further literal codes, the folded entry holds
/// up to three and the fast loop consumes them in one step. `table` is
/// a literal/length table whose first level is `PRIMARY_BITS` wide and
/// `order` what its build left; `folded` is left empty when no two
/// literal codes fit together. Only the entries of literals short
/// enough to take another are visited: on a photograph, whose literal
/// codes are mostly long, that is a small part of the table.
fn fold_literals(table: &[u32], lengths: &[u8], order: &Order, folded: &mut Vec<u32>) {
    folded.clear();
    let Some(primary) = table.get(..PRIMARY_SIZE) else {
        return;
    };
    let literals = || (0..order.used).filter(|position| order.symbols[*position] < 256);
    let length_at = |position: usize| u32::from(lengths[usize::from(order.symbols[position])]);
    // Code order is by length, so the first literal has the shortest
    // code and the literals that can take another come first.
    let Some(shortest) = literals().next().map(length_at) else {
        return;
    };
    if 2 * shortest > PRIMARY_BITS {
        return;
    }
    folded.extend_from_slice(primary);
    for position in literals() {
        let length = length_at(position);
        if length + shortest > PRIMARY_BITS {
            break;
        }
        let mut index = usize::from(order.codes[position]);
        while let Some(slot) = folded.get_mut(index) {
            let mut total = length;
            let mut count = 1u32;
            let mut bytes = u32::from(order.symbols[position]) << 8;
            while count < MAX_FOLDED {
                let next = primary[index >> total];
                let next_length = next & BITS_MASK;
                if next & COUNT_MASK == 0 || total + next_length > PRIMARY_BITS {
                    break;
                }
                bytes |= (next & 0xFF00) << (8 * count);
                total += next_length;
                count += 1;
            }
            *slot = bytes | (count << COUNT_SHIFT) | total;
            index += 1usize << length;
        }
    }
}

/// Tops the bit buffer up from the eight bytes at the front of `rest`,
/// which the caller has checked are there, without a branch: the whole
/// word is folded in above `count`, `rest` moves past the bytes that
/// fit, and `count` lands in 56 to 63. Bits of the next byte may sit
/// above `count`; every refill folds that byte in at the same place, so
/// they stay right, and the fast path clears them before handing the
/// reader back. Only the low six bits of `count` are the count: the
/// fast loop subtracts whole entries from it, whose low six bits are
/// the bits they consume, and whatever that leaves above is never read
/// (libdeflate's bookkeeping).
#[inline(always)]
fn refill_word(rest: &mut &[u8], buffer: &mut u64, count: &mut u32) {
    let word = &rest[..8];
    let word = u64::from_le_bytes([
        word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7],
    ]);
    *buffer |= word << (*count & BITS_MASK);
    // At most seven bytes; the mask says so to the compiler, which then
    // needs no second check against the eight just read.
    let taken = ((!*count >> 3) & 7) as usize;
    *rest = &rest[taken..];
    *count |= 56;
}

/// Marks the path it is called on as one seldom taken.
#[cold]
#[inline(never)]
fn seldom() {}

/// Writes `length` bytes at `at` repeating the `distance` bytes before
/// it; `out` must have the room. A short distance doubles the copy each
/// step: after `copied` bytes (a multiple of the distance) the pattern
/// is that much longer.
#[inline(always)]
fn copy_match_at(out: &mut [u8], at: usize, distance: usize, length: usize) {
    let from = at - distance;
    if distance >= length {
        out.copy_within(from..from + length, at);
    } else if distance == 1 {
        let byte = out[from];
        out[at..at + length].fill(byte);
    } else {
        let mut copied = 0;
        while copied < length {
            let piece = (distance + copied).min(length - copied);
            out.copy_within(from..from + piece, at + copied);
            copied += piece;
        }
    }
}

/// `copy_match_at` for the fast loop's long matches, as a call.
#[inline(never)]
fn copy_long(out: &mut [u8], at: usize, distance: usize, length: usize) {
    copy_match_at(out, at, distance, length);
}

/// A match from under sixteen bytes back and no longer than this is
/// copied a word at a time in line; a longer one is worth the call.
const NEAR_MATCH: usize = 32;

/// Writes a short match from under sixteen bytes back, a word at a
/// time with no call: `out` must hold eight bytes past the match's end
/// (the words overrun it, into bytes that what comes next overwrites).
/// From eight or more back the words are whole; from one back a word of
/// the byte repeats; from two to seven back each word is written where
/// the pattern's next repeat starts, so every store leaves that many
/// good bytes for the next load (libdeflate's stride copy).
#[inline(always)]
fn copy_near(out: &mut [u8], at: usize, distance: usize, length: usize) {
    let from = at - distance;
    if distance == 1 {
        let word = [out[from]; 8];
        let mut done = 0;
        while done < length {
            out[at + done..at + done + 8].copy_from_slice(&word);
            done += 8;
        }
        return;
    }
    let stride = distance.min(8);
    let mut done = 0;
    while done < length {
        out.copy_within(from + done..from + done + 8, at + done);
        done += stride;
    }
}

pub(super) const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
pub(super) const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
pub(super) const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
pub(super) const DISTANCE_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
pub(super) const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Where the decoder stands between pieces of input.
enum State {
    /// Before a block header.
    Header,
    /// Inside a stored block with this many bytes to copy.
    Stored(usize),
    /// Inside a Huffman block with the current tables.
    Huffman,
    Done,
}

/// Why the fast loop stopped.
enum Stop {
    /// At the end-of-block code.
    Block,
    /// The slab is full.
    Slab,
    /// The piece ran low, or the careful path has a symbol to report.
    Refused,
}

/// Why `push` returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The input piece is used up; feed the rest.
    NeedInput,
    /// The output limit is reached; drain and call again.
    OutputFull,
    /// The final block has ended.
    Done,
}

pub struct Inflater {
    buffer: u64,
    count: u32,
    state: State,
    final_block: bool,
    literals: Table,
    /// The literal table's first level with short literal codes folded
    /// together, for the fast loop; empty when the block has none.
    folded: Vec<u32>,
    distances: Table,
    /// Output produced, the drained prefix kept as history. The vector
    /// is a slab reused across calls: `filled` bytes of it are valid,
    /// the rest is room already zeroed once.
    out: Vec<u8>,
    filled: usize,
    drained: usize,
    /// Output compacted away, so `total_out` is this plus `filled`.
    compacted: usize,
    total_in: usize,
    /// Input a block header straddled: kept here and read before the
    /// next piece, so a caller never re-sends bytes.
    pending: Vec<u8>,
}

impl Default for Inflater {
    fn default() -> Self {
        Inflater::new()
    }
}

impl Inflater {
    pub fn new() -> Inflater {
        Inflater {
            buffer: 0,
            count: 0,
            state: State::Header,
            final_block: false,
            literals: Table::default(),
            folded: Vec::new(),
            distances: Table::default(),
            out: Vec::new(),
            filled: 0,
            drained: 0,
            compacted: 0,
            total_in: 0,
            pending: Vec::new(),
        }
    }

    /// Output not yet taken.
    pub fn output(&self) -> &[u8] {
        &self.out[self.drained..self.filled]
    }

    /// Marks `count` bytes of `output` as taken.
    pub fn drain(&mut self, count: usize) {
        self.drained += count;
        if self.drained >= COMPACT_AT {
            let keep_from = self.drained - WINDOW;
            self.out.copy_within(keep_from..self.filled, 0);
            self.filled -= keep_from;
            self.compacted += keep_from;
            self.drained = WINDOW;
        }
    }

    /// Makes sure `room` more bytes fit behind `filled`. A larger slab is
    /// allocated zeroed and only the filled bytes are copied: `resize`
    /// wrote zeros over the whole doubled slab, so every page of it was
    /// resident (a 326 MB sheet held a 512 MB slab).
    fn reserve_room(&mut self, room: usize) {
        let needed = self.filled + room;
        if self.out.len() < needed {
            let grown = needed.max(self.out.len() * 2);
            let mut larger = vec![0u8; grown];
            larger[..self.filled].copy_from_slice(&self.out[..self.filled]);
            self.out = larger;
        }
    }

    /// The whole output, when nothing has been drained: the slab itself,
    /// cut to what was written.
    fn into_output(mut self) -> Vec<u8> {
        debug_assert_eq!(self.compacted, 0);
        self.out.truncate(self.filled);
        self.out
    }

    fn push_byte(&mut self, byte: u8) {
        self.reserve_room(1);
        self.out[self.filled] = byte;
        self.filled += 1;
    }

    pub fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// Bytes of input consumed over the stream's life, including any
    /// read ahead of the stream's end (see `leftover()`).
    pub fn total_in(&self) -> usize {
        self.total_in
    }

    pub fn total_out(&self) -> usize {
        self.compacted + self.filled
    }

    /// Decodes from `input` until it is used up, `output()` holds at
    /// least `want` bytes, or the stream ends. Returns how many bytes of
    /// `input` were consumed and why it stopped. On `NeedInput` the whole
    /// piece is consumed (a straddling header is kept inside); on
    /// `OutputFull` the caller drains and pushes the rest of the piece.
    pub fn push(&mut self, input: &[u8], want: usize) -> Result<(usize, Progress), InflateError> {
        if self.pending.is_empty() {
            let (outcome, position) = self.run_piece(input, want);
            let progress = outcome?;
            let consumed = match progress {
                Progress::NeedInput => {
                    self.pending.extend_from_slice(&input[position..]);
                    input.len()
                }
                Progress::OutputFull | Progress::Done => position,
            };
            self.total_in += consumed;
            return Ok((consumed, progress));
        }
        let mut pending = std::mem::take(&mut self.pending);
        pending.extend_from_slice(input);
        let (outcome, position) = self.run_piece(&pending, want);
        pending.drain(..position);
        self.pending = pending;
        self.total_in += input.len();
        Ok((input.len(), outcome?))
    }

    #[cold]
    fn fault(&self, fault: Fault, reader: &BitReader<'_>) -> InflateError {
        match fault {
            Fault::Truncated => InflateError::Truncated,
            Fault::NoSymbol => InflateError::Corrupt {
                offset: self.offset(reader),
                what: "code with no symbol",
            },
        }
    }

    /// Where the decoder stands in the stream, for error messages.
    fn offset(&self, reader: &BitReader<'_>) -> usize {
        (self.total_in + reader.position).saturating_sub(reader.buffered_bytes())
    }

    /// Runs the decoder over one slice; returns where it stopped.
    fn run_piece(&mut self, input: &[u8], want: usize) -> (Result<Progress, InflateError>, usize) {
        let mut reader = BitReader {
            bytes: input,
            position: 0,
            buffer: self.buffer,
            count: self.count,
        };
        let outcome = self.run(&mut reader, want);
        self.buffer = reader.buffer;
        self.count = reader.count;
        (outcome, reader.position)
    }

    /// Bytes taken past the end of a finished stream (the reader looks
    /// ahead), in stream order. Empty until `is_done()`.
    pub fn leftover(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(8 + self.pending.len());
        let buffered = (self.count / 8) as usize;
        for index in 0..buffered {
            bytes.push((self.buffer >> (index * 8)) as u8);
        }
        bytes.extend_from_slice(&self.pending);
        bytes
    }

    fn run(&mut self, reader: &mut BitReader<'_>, want: usize) -> Result<Progress, InflateError> {
        loop {
            if self.filled - self.drained >= want {
                return Ok(Progress::OutputFull);
            }
            match self.state {
                State::Done => return Ok(Progress::Done),
                State::Header => {
                    // A header is decoded whole or not at all: on a short
                    // read the reader is put back to where it started.
                    let checkpoint = (reader.position, reader.buffer, reader.count);
                    match self.header(reader) {
                        Ok(()) => {}
                        Err(InflateError::Truncated) => {
                            // Back to the start of the header; the bytes
                            // the attempt took are re-buffered as far as
                            // the buffer holds, and `push` keeps the rest.
                            (reader.position, reader.buffer, reader.count) = checkpoint;
                            reader.refill();
                            return Ok(Progress::NeedInput);
                        }
                        Err(error) => return Err(error),
                    }
                }
                State::Stored(remaining) => {
                    let taken = self.stored(reader, remaining);
                    if taken < remaining {
                        self.state = State::Stored(remaining - taken);
                        return Ok(Progress::NeedInput);
                    }
                    self.end_block(reader);
                }
                State::Huffman => match self.symbols(reader, want)? {
                    Some(progress) => return Ok(progress),
                    None => self.end_block(reader),
                },
            }
        }
    }

    fn end_block(&mut self, reader: &mut BitReader<'_>) {
        if self.final_block {
            // The stream ends at the last code; the rest of that byte is
            // padding, and whatever follows (a zlib trailer) is whole
            // bytes the caller reads back through `leftover()`.
            reader.align_to_byte();
            self.state = State::Done;
        } else {
            self.state = State::Header;
        }
    }

    fn header(&mut self, reader: &mut BitReader<'_>) -> Result<(), InflateError> {
        let offset = self.offset(reader);
        // Long once the stream has shown this much input: what earlier
        // pieces brought and what this one holds.
        let long = self.total_in + reader.bytes.len() >= LONG_FROM;
        self.final_block = reader.bits(1)? == 1;
        match reader.bits(2)? {
            0 => {
                reader.align_to_byte();
                let length = reader.bits(16)? as usize;
                let check = reader.bits(16)? as usize;
                if length != (!check & 0xFFFF) {
                    return Err(InflateError::Corrupt {
                        offset: self.offset(reader),
                        what: "stored block length check",
                    });
                }
                self.state = State::Stored(length);
            }
            1 => {
                self.fixed_tables(long)?;
                self.state = State::Huffman;
            }
            2 => {
                self.dynamic_tables(reader, offset, long)?;
                self.state = State::Huffman;
            }
            _ => {
                return Err(InflateError::Corrupt {
                    offset: self.offset(reader),
                    what: "block type 3",
                });
            }
        }
        Ok(())
    }

    /// Copies up to `remaining` stored bytes; returns how many it could.
    fn stored(&mut self, reader: &mut BitReader<'_>, remaining: usize) -> usize {
        let mut taken = 0;
        while taken < remaining && reader.count >= 8 {
            self.push_byte((reader.buffer & 0xff) as u8);
            reader.buffer >>= 8;
            reader.count -= 8;
            taken += 1;
        }
        let available = reader.bytes.len() - reader.position;
        let direct = (remaining - taken).min(available);
        self.reserve_room(direct);
        self.out[self.filled..self.filled + direct]
            .copy_from_slice(&reader.bytes[reader.position..reader.position + direct]);
        self.filled += direct;
        reader.position += direct;
        taken += direct;
        taken
    }

    /// Decodes symbols until the block ends (`None`), the output is full,
    /// or the input runs out at a symbol boundary. While the piece has
    /// bytes to spare, one refill guarantees a whole symbol (at most 48
    /// bits) and no checkpoint is needed; only near the end of the piece
    /// is each symbol attempted under a checkpoint.
    fn symbols(
        &mut self,
        reader: &mut BitReader<'_>,
        want: usize,
    ) -> Result<Option<Progress>, InflateError> {
        loop {
            if self.filled - self.drained >= want {
                return Ok(Some(Progress::OutputFull));
            }
            if !reader.near_end() {
                // A refused symbol (`None`) falls through to the careful
                // path below, which decodes it once and reports whatever
                // is wrong with it.
                if let Some(block_over) = self.fast_symbols(reader, want)? {
                    return Ok(if block_over {
                        None
                    } else {
                        Some(Progress::OutputFull)
                    });
                }
            }
            if reader.count < MAX_SYMBOL_BITS {
                if reader.near_end() {
                    // On a short read the reader goes back to where the
                    // symbol started, with the bytes the attempt took
                    // re-buffered (one refill covers a symbol).
                    let checkpoint = (reader.position, reader.buffer, reader.count);
                    match self.symbol(reader) {
                        Ok(true) => continue,
                        Ok(false) => return Ok(None),
                        Err(InflateError::Truncated) => {
                            (reader.position, reader.buffer, reader.count) = checkpoint;
                            reader.refill();
                            return Ok(Some(Progress::NeedInput));
                        }
                        Err(error) => return Err(error),
                    }
                }
                reader.refill();
            }
            if !self.symbol(reader)? {
                return Ok(None);
            }
        }
    }

    /// The hot loop: while the piece has a word to spare and the output
    /// has room, symbols decode from register copies of the reader. A
    /// refill covers a whole symbol, and a match is worked out on a copy
    /// of the bit buffer and only then taken, so nothing is put back
    /// when a symbol is refused. The next entry is looked up before the
    /// refill and the literal store, so the refill stays off the chain
    /// from one symbol to the next. Output goes into a slab sized ahead
    /// of time: each round takes `ROOM` bytes of it, checked once, where
    /// a folded entry stores its bytes without a branch and a match
    /// copies sixteen bytes at a time. Returns `Some(true)` at the end
    /// of the block, `Some(false)` when the output is full, `None` when
    /// the piece runs low or a symbol is refused.
    #[inline(never)]
    fn fast_symbols(
        &mut self,
        reader: &mut BitReader<'_>,
        want: usize,
    ) -> Result<Option<bool>, InflateError> {
        // The input still to read, as a slice that shrinks: its first
        // eight bytes are the next word, and one length check a symbol
        // covers that word's read.
        let mut rest = reader.bytes.get(reader.position..).unwrap_or(&[]);
        let mut buffer = reader.buffer;
        let mut count = reader.count;
        if rest.len() < 8 {
            return Ok(None);
        }
        // The slab: what the caller wants, taken a megabyte at a time,
        // with `ROOM` behind it. A round starts only while the slab is
        // not full, which is while `ROOM` bytes are left of the slice.
        let held = self.filled - self.drained;
        let slab = want.saturating_sub(held).min(SLAB);
        let start = self.filled;
        let mut at = start;
        self.reserve_room(slab + ROOM);
        let Some(out) = self.out.get_mut(..start + slab + ROOM - 1) else {
            return Ok(None);
        };
        // Locals, not fields: the compiler keeps a local slice's pointer
        // and length in registers across the loop, where fields behind
        // `self` are reloaded at every symbol. Each first level is a
        // slice indexed through a mask of its own length less one, which
        // needs no bounds check once the slice is known not to be empty.
        let literal_bits = self.literals.bits;
        let subtables: &[u32] = self.literals.entries.as_slice();
        let literals: &[u32] = if self.folded.is_empty() {
            subtables.get(..1usize << literal_bits).unwrap_or(&[])
        } else {
            self.folded.as_slice()
        };
        let distance_bits = self.distances.bits;
        let far_distances: &[u32] = self.distances.entries.as_slice();
        let distances: &[u32] = far_distances.get(..1usize << distance_bits).unwrap_or(&[]);
        if literals.is_empty() || distances.is_empty() {
            return Ok(None);
        }
        let literal_mask = literals.len() - 1;
        let distance_mask = distances.len() - 1;
        refill_word(&mut rest, &mut buffer, &mut count);
        let mut entry = literals[(buffer as usize) & literal_mask];
        let stop = 'rounds: loop {
            // Literals are a loop of their own inside the rounds: it
            // holds few values, so the compiler keeps them all in
            // registers, where one loop for literals and matches kept
            // the bit buffer on the stack between rounds.
            while entry & COUNT_MASK != 0 {
                let Some(room) = out
                    .get_mut(at..)
                    .and_then(|ahead| ahead.first_chunk_mut::<ROOM>())
                else {
                    break 'rounds Stop::Slab;
                };
                if rest.len() < 8 {
                    break 'rounds Stop::Refused;
                }
                // Up to three entries decode from the buffer as it stands,
                // each from a copy shifted by the one before: an entry's
                // low bits are its shift, so from one lookup to the next
                // is a shift, a mask, and the load. The buffer holds at
                // least 56 bits, enough for three entries (36 bits at
                // most) and the lookup of a fourth, which the next round
                // starts from; one refill covers the group, after the
                // lookups so that it waits for none of them. (The shape of
                // fdeflate's loop, with three literals an entry rather
                // than two.)
                let past_1 = buffer >> (entry & BITS_MASK);
                let entry_2 = literals[(past_1 as usize) & literal_mask];
                // Four-byte stores of one to three literals each: the
                // offsets are sums of counts of at most three, so the
                // stores need no checks of their own.
                room[..4].copy_from_slice(&(entry >> 8).to_le_bytes());
                let mut stored = ((entry >> COUNT_SHIFT) & 3) as usize;
                if entry_2 & COUNT_MASK == 0 {
                    at += stored;
                    buffer = past_1;
                    count = count.wrapping_sub(entry);
                    refill_word(&mut rest, &mut buffer, &mut count);
                    entry = entry_2;
                    continue;
                }
                let past_2 = past_1 >> (entry_2 & BITS_MASK);
                let entry_3 = literals[(past_2 as usize) & literal_mask];
                room[stored..stored + 4].copy_from_slice(&(entry_2 >> 8).to_le_bytes());
                stored += ((entry_2 >> COUNT_SHIFT) & 3) as usize;
                if entry_3 & COUNT_MASK == 0 {
                    at += stored;
                    buffer = past_2;
                    count = count.wrapping_sub(entry.wrapping_add(entry_2));
                    refill_word(&mut rest, &mut buffer, &mut count);
                    entry = entry_3;
                    continue;
                }
                let past_3 = past_2 >> (entry_3 & BITS_MASK);
                let entry_4 = literals[(past_3 as usize) & literal_mask];
                room[stored..stored + 4].copy_from_slice(&(entry_3 >> 8).to_le_bytes());
                at += stored + ((entry_3 >> COUNT_SHIFT) & 3) as usize;
                buffer = past_3;
                let taken = entry.wrapping_add(entry_2).wrapping_add(entry_3);
                count = count.wrapping_sub(taken);
                refill_word(&mut rest, &mut buffer, &mut count);
                entry = entry_4;
            }
            let (before, ahead) = out.split_at_mut(at);
            let Some(room) = ahead.first_chunk_mut::<ROOM>() else {
                break Stop::Slab;
            };
            if rest.len() < 8 {
                break Stop::Refused;
            }
            // Not a literal from the first level. Whatever it is, it is
            // read from a copy of the buffer, which is taken once the
            // symbol is known good: nothing is put back when one is
            // refused.
            let mut past = buffer;
            let mut used = 0u32;
            if entry & BASE == 0 {
                if entry & POINTER != 0 {
                    // A code longer than the first level: the pointer
                    // consumes the first level's bits and the entry
                    // behind it the rest.
                    used = entry;
                    past >>= entry & BITS_MASK;
                    let start = (entry >> 16) as usize;
                    let width = (entry >> CODE_SHIFT) & 15;
                    let index = (past as usize) & ((1usize << width) - 1);
                    entry = subtables.get(start + index).copied().unwrap_or(0);
                    if entry & COUNT_MASK != 0 {
                        // A long literal code: one literal.
                        buffer = past >> (entry & BITS_MASK);
                        count = count.wrapping_sub(used.wrapping_add(entry));
                        room[0] = (entry >> 8) as u8;
                        at += 1;
                        refill_word(&mut rest, &mut buffer, &mut count);
                        entry = literals[(buffer as usize) & literal_mask];
                        continue;
                    }
                }
                if entry & BASE == 0 {
                    // The end of the block, or a code the careful path
                    // reports.
                    if entry & END == 0 {
                        break Stop::Refused;
                    }
                    buffer = past >> (entry & BITS_MASK);
                    count = count.wrapping_sub(used.wrapping_add(entry));
                    break Stop::Block;
                }
            }
            // A match: one shift takes the length's code and its extra
            // bits, and the distance's entry is looked up at once; the
            // extra bits are worked out beside that from the buffer as
            // it stood.
            let at_length = past;
            past >>= entry & BITS_MASK;
            used = used.wrapping_add(entry);
            let mut distance_entry = distances[(past as usize) & distance_mask];
            let length = (entry >> 16) as usize + extra_bits(at_length, entry);
            if distance_entry & BASE == 0 {
                if distance_entry & POINTER != 0 {
                    past >>= distance_entry & BITS_MASK;
                    used = used.wrapping_add(distance_entry);
                    let start = (distance_entry >> 16) as usize;
                    let width = (distance_entry >> CODE_SHIFT) & 15;
                    let index = (past as usize) & ((1usize << width) - 1);
                    distance_entry = far_distances.get(start + index).copied().unwrap_or(0);
                }
                if distance_entry & BASE == 0 {
                    break Stop::Refused;
                }
            }
            let at_distance = past;
            past >>= distance_entry & BITS_MASK;
            used = used.wrapping_add(distance_entry);
            let distance =
                (distance_entry >> 16) as usize + extra_bits(at_distance, distance_entry);
            let Some(from) = before.len().checked_sub(distance) else {
                break Stop::Refused;
            };
            buffer = past;
            count = count.wrapping_sub(used);
            // The next round's entry is looked up before the refill and
            // the copy, which then wait for neither. A match takes at
            // most 48 of the 56 bits a round starts with; the few that
            // leave fewer than the first level reads refill first. The
            // call there does nothing but keep this a branch: without it
            // the compiler made the two orders a select, and every
            // match's lookup waited for the refill and the count.
            let next;
            if count & BITS_MASK < PRIMARY_BITS {
                seldom();
                refill_word(&mut rest, &mut buffer, &mut count);
                next = literals[(buffer as usize) & literal_mask];
            } else {
                next = literals[(buffer as usize) & literal_mask];
                refill_word(&mut rest, &mut buffer, &mut count);
            }
            let long = if distance >= 16 {
                // One load and one store where a copy of the match's own
                // length is a call. Most matches end inside it; the bytes
                // past the length are overwritten by what comes next and
                // never read.
                room[..16].copy_from_slice(&before[from..from + 16]);
                length > 16
            } else if length <= NEAR_MATCH {
                copy_near(out, at, distance, length);
                false
            } else {
                true
            };
            if long {
                // The one call of the loop, and out of line: with the
                // copies it makes in the loop itself, the values the loop
                // carries from round to round were kept on the stack.
                copy_long(out, at, distance, length);
            }
            at += length;
            entry = next;
        };
        self.filled = at;
        reader.position = reader.bytes.len() - rest.len();
        // The word refill leaves bits of the byte at `position` above
        // `count`, and the loop leaves whatever it likes above the
        // count's own six bits; the careful path expects neither.
        let count = count & BITS_MASK;
        reader.buffer = buffer & ((1u64 << count) - 1);
        reader.count = count;
        // Anything the loop refused (a bad code, a bad distance, a short
        // piece) is decoded again by the careful path, which reports it.
        Ok(match stop {
            Stop::Block => Some(true),
            // The slab is used up: full if that satisfies the caller,
            // otherwise the next round sizes another.
            Stop::Slab if held + (at - start) >= want => Some(false),
            Stop::Slab | Stop::Refused => None,
        })
    }

    /// One literal or match; false at the end-of-block code.
    #[inline]
    fn symbol(&mut self, reader: &mut BitReader<'_>) -> Result<bool, InflateError> {
        let entry = match self.literals.decode(reader) {
            Ok(entry) => entry,
            Err(fault) => return Err(self.fault(fault, reader)),
        };
        if entry & COUNT_MASK != 0 {
            self.push_byte((entry >> 8) as u8);
            return Ok(true);
        }
        if entry & BASE == 0 {
            if entry & END != 0 {
                return Ok(false);
            }
            return Err(InflateError::Corrupt {
                offset: self.offset(reader),
                what: "length code out of range",
            });
        }
        let length = (entry >> 16) as usize + reader.bits(extra_count(entry))? as usize;
        let distance_entry = match self.distances.decode(reader) {
            Ok(entry) => entry,
            Err(fault) => return Err(self.fault(fault, reader)),
        };
        if distance_entry & BASE == 0 {
            return Err(InflateError::Corrupt {
                offset: self.offset(reader),
                what: "distance code out of range",
            });
        }
        let distance =
            (distance_entry >> 16) as usize + reader.bits(extra_count(distance_entry))? as usize;
        if distance > self.filled {
            return Err(InflateError::BadDistance {
                offset: self.offset(reader),
            });
        }
        self.reserve_room(length);
        copy_match_at(&mut self.out, self.filled, distance, length);
        self.filled += length;
        Ok(true)
    }

    /// The fixed code of block type 1.
    fn fixed_tables(&mut self, long: bool) -> Result<(), InflateError> {
        let mut lengths = [8u8; MAX_SYMBOLS];
        lengths[144..256].fill(9);
        lengths[256..280].fill(7);
        self.build_tables(&lengths, &[5u8; 30], long, 0)
    }

    /// The literal/length and distance tables of a block, the literal
    /// table folded when the stream is long.
    fn build_tables(
        &mut self,
        literal_lengths: &[u8],
        distance_lengths: &[u8],
        long: bool,
        offset: usize,
    ) -> Result<(), InflateError> {
        let width = if long {
            (PRIMARY_BITS, PRIMARY_BITS)
        } else {
            (0, SHORT_BITS)
        };
        let mut order = Order::new();
        self.literals.build(
            literal_lengths,
            Alphabet::Literals,
            width,
            offset,
            &mut order,
        )?;
        self.folded.clear();
        if long {
            fold_literals(
                &self.literals.entries,
                literal_lengths,
                &order,
                &mut self.folded,
            );
        }
        self.distances.build(
            distance_lengths,
            Alphabet::Distances,
            (0, DISTANCE_BITS),
            offset,
            &mut order,
        )
    }

    /// The code of block type 2, read from the block's header. The table
    /// for the code lengths' own code borrows the distance table's
    /// vector, which is built last.
    fn dynamic_tables(
        &mut self,
        reader: &mut BitReader<'_>,
        offset: usize,
        long: bool,
    ) -> Result<(), InflateError> {
        let literal_count = reader.bits(5)? as usize + 257;
        let distance_count = reader.bits(5)? as usize + 1;
        let code_length_count = reader.bits(4)? as usize + 4;
        if literal_count > 286 || distance_count > 30 {
            return Err(InflateError::Corrupt {
                offset,
                what: "too many codes",
            });
        }
        let mut code_lengths = [0u8; 19];
        for index in CODE_LENGTH_ORDER.iter().take(code_length_count) {
            code_lengths[*index] = reader.bits(3)? as u8;
        }
        self.distances.build(
            &code_lengths,
            Alphabet::Precode,
            (0, PRECODE_BITS),
            offset,
            &mut Order::new(),
        )?;
        let total = literal_count + distance_count;
        let mut all_lengths = [0u8; 286 + 30];
        let lengths = &mut all_lengths[..total];
        let mut index = 0usize;
        while index < total {
            let symbol = match self.distances.decode(reader) {
                Ok(entry) => entry >> 16,
                Err(Fault::Truncated) => return Err(InflateError::Truncated),
                Err(Fault::NoSymbol) => {
                    return Err(InflateError::Corrupt {
                        offset,
                        what: "code with no symbol",
                    });
                }
            };
            match symbol {
                0..=15 => {
                    lengths[index] = symbol as u8;
                    index += 1;
                }
                16 => {
                    if index == 0 {
                        return Err(InflateError::Corrupt {
                            offset,
                            what: "repeat with no previous length",
                        });
                    }
                    let previous = lengths[index - 1];
                    let repeat = 3 + reader.bits(2)? as usize;
                    fill(lengths, &mut index, previous, repeat, offset)?;
                }
                17 => {
                    let repeat = 3 + reader.bits(3)? as usize;
                    fill(lengths, &mut index, 0, repeat, offset)?;
                }
                _ => {
                    let repeat = 11 + reader.bits(7)? as usize;
                    fill(lengths, &mut index, 0, repeat, offset)?;
                }
            }
        }
        if lengths[256] == 0 {
            return Err(InflateError::Corrupt {
                offset,
                what: "no end-of-block code",
            });
        }
        let (literal_lengths, distance_lengths) = lengths.split_at(literal_count);
        self.build_tables(literal_lengths, distance_lengths, long, offset)
    }
}

/// Inflates a complete raw deflate stream (no zlib or gzip header) from
/// `input`, appending to `out`. Returns the number of input bytes the
/// stream used. `limit` caps the output.
pub fn inflate(input: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<usize, InflateError> {
    let mut inflater = Inflater::new();
    // When the caller knows the output's size (a ZIP entry's recorded
    // size: the limit binds before deflate's largest ratio does), the
    // slab is sized for it plus the fast loop's headroom of a megabyte
    // and a match, so it never doubles (a doubling held the old slab and
    // a new one twice its size at once) and is moved out, not copied.
    let expected = limit.min(input.len().saturating_mul(1032));
    let known = limit <= input.len().saturating_mul(1032);
    // Otherwise (a small input, or a loose limit such as a PDF stream's
    // 2 GB) the slab starts a few times the input's size and output is
    // asked for that much at a time, doubling: sizing for the worst
    // ratio gave every PDF content stream megabytes, zeroed and freed,
    // and the fast loop's megabyte per call cost a fresh map, its
    // faults, and an unmap for every small stream.
    let mut want = usize::MAX;
    if expected > SLAB && known {
        inflater.out = vec![0u8; expected + SLAB + ROOM];
    } else {
        want = input.len().saturating_mul(6).clamp(4096, SLAB);
        inflater.out = vec![0u8; want + ROOM];
    }
    let mut at = 0usize;
    loop {
        // Never asks past the limit, so a bomb stops there.
        let (consumed, progress) =
            inflater.push(&input[at..], want.min(limit.saturating_add(1)))?;
        at += consumed;
        if inflater.output().len() > limit {
            return Err(InflateError::TooLarge);
        }
        match progress {
            Progress::Done => break,
            Progress::NeedInput => {
                if at >= input.len() || consumed == 0 {
                    return Err(InflateError::Truncated);
                }
            }
            Progress::OutputFull => want = want.saturating_mul(2),
        }
    }
    let consumed = inflater.total_in() - inflater.leftover().len();
    if out.is_empty() {
        *out = inflater.into_output();
    } else {
        out.extend_from_slice(inflater.output());
    }
    Ok(consumed)
}

fn fill(
    lengths: &mut [u8],
    index: &mut usize,
    value: u8,
    repeat: usize,
    offset: usize,
) -> Result<(), InflateError> {
    if *index + repeat > lengths.len() {
        return Err(InflateError::Corrupt {
            offset,
            what: "code lengths overflow",
        });
    }
    for slot in &mut lengths[*index..*index + repeat] {
        *slot = value;
    }
    *index += repeat;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &[u8]) -> Result<Vec<u8>, InflateError> {
        let mut out = Vec::new();
        inflate(input, &mut out, 1 << 20)?;
        Ok(out)
    }

    /// One symbol of a hand-built block.
    #[derive(Clone, Copy)]
    enum Symbol {
        Literal(u8),
        Match(usize, usize),
    }

    /// Deflate's bit order: values least significant bit first, Huffman
    /// codes most significant bit first.
    #[derive(Default)]
    struct BitWriter {
        bytes: Vec<u8>,
        used: u32,
    }

    impl BitWriter {
        fn bits(&mut self, value: u32, count: u32) {
            for bit in 0..count {
                if self.used == 0 {
                    self.bytes.push(0);
                }
                let last = self.bytes.len() - 1;
                self.bytes[last] |= (((value >> bit) & 1) as u8) << self.used;
                self.used = (self.used + 1) % 8;
            }
        }

        fn code(&mut self, code: u32, length: u32) {
            for bit in (0..length).rev() {
                self.bits((code >> bit) & 1, 1);
            }
        }
    }

    /// The canonical codes of `lengths`, as the format assigns them.
    fn canonical_codes(lengths: &[u8]) -> Vec<u32> {
        let mut counts = [0u32; 16];
        for length in lengths {
            counts[usize::from(*length)] += 1;
        }
        counts[0] = 0;
        let mut next = [0u32; 16];
        let mut code = 0u32;
        for length in 1..16 {
            code = (code + counts[length - 1]) << 1;
            next[length] = code;
        }
        let mut codes = vec![0u32; lengths.len()];
        for (symbol, length) in lengths.iter().enumerate() {
            if *length != 0 {
                codes[symbol] = next[usize::from(*length)];
                next[usize::from(*length)] += 1;
            }
        }
        codes
    }

    /// Writes `symbols` and the end-of-block code with the given code
    /// lengths, and appends what they decode to.
    fn write_symbols(
        writer: &mut BitWriter,
        literal_lengths: &[u8],
        distance_lengths: &[u8],
        symbols: &[Symbol],
        decoded: &mut Vec<u8>,
    ) {
        let literal_codes = canonical_codes(literal_lengths);
        let distance_codes = canonical_codes(distance_lengths);
        for symbol in symbols {
            match *symbol {
                Symbol::Literal(byte) => {
                    let index = usize::from(byte);
                    writer.code(literal_codes[index], u32::from(literal_lengths[index]));
                    decoded.push(byte);
                }
                Symbol::Match(length, distance) => {
                    let index = LENGTH_BASE
                        .iter()
                        .rposition(|base| usize::from(*base) <= length)
                        .unwrap();
                    let symbol = 257 + index;
                    writer.code(literal_codes[symbol], u32::from(literal_lengths[symbol]));
                    let extra = length - usize::from(LENGTH_BASE[index]);
                    writer.bits(extra as u32, u32::from(LENGTH_EXTRA[index]));
                    let index = DISTANCE_BASE
                        .iter()
                        .rposition(|base| usize::from(*base) <= distance)
                        .unwrap();
                    writer.code(distance_codes[index], u32::from(distance_lengths[index]));
                    let extra = distance - usize::from(DISTANCE_BASE[index]);
                    writer.bits(extra as u32, u32::from(DISTANCE_EXTRA[index]));
                    for _ in 0..length {
                        // A distance past the start stands for a stream the
                        // inflater must refuse; nothing is expected of it.
                        let byte = match decoded.len().checked_sub(distance) {
                            Some(from) => decoded[from],
                            None => 0,
                        };
                        decoded.push(byte);
                    }
                }
            }
        }
        writer.code(literal_codes[256], u32::from(literal_lengths[256]));
    }

    /// One final block in the fixed code.
    fn fixed_block(symbols: &[Symbol]) -> (Vec<u8>, Vec<u8>) {
        let mut lengths = [8u8; 288];
        lengths[144..256].fill(9);
        lengths[256..280].fill(7);
        let mut writer = BitWriter::default();
        writer.bits(1, 1);
        writer.bits(1, 2);
        let mut decoded = Vec::new();
        write_symbols(&mut writer, &lengths, &[5u8; 30], symbols, &mut decoded);
        (writer.bytes, decoded)
    }

    /// One final block with its own code. The code lengths are written
    /// one by one (no repeats) in a four-bit code of their own.
    fn dynamic_block(
        literal_lengths: &[u8],
        distance_lengths: &[u8],
        symbols: &[Symbol],
    ) -> (Vec<u8>, Vec<u8>) {
        let mut writer = BitWriter::default();
        writer.bits(1, 1);
        writer.bits(2, 2);
        writer.bits(literal_lengths.len() as u32 - 257, 5);
        writer.bits(distance_lengths.len() as u32 - 1, 5);
        writer.bits(19 - 4, 4);
        for symbol in CODE_LENGTH_ORDER {
            writer.bits(if symbol < 16 { 4 } else { 0 }, 3);
        }
        for length in literal_lengths.iter().chain(distance_lengths) {
            writer.code(u32::from(*length), 4);
        }
        let mut decoded = Vec::new();
        write_symbols(
            &mut writer,
            literal_lengths,
            distance_lengths,
            symbols,
            &mut decoded,
        );
        (writer.bytes, decoded)
    }

    /// The stream whole (the fast loop takes all but its last bytes),
    /// with bytes after it, and fed in pieces down to one byte (the
    /// careful path decodes every symbol) with output asked for in
    /// small steps.
    fn decodes_every_way(stream: &[u8], expected: &[u8]) {
        let mut out = Vec::new();
        let consumed = inflate(stream, &mut out, usize::MAX).expect("inflates");
        assert_eq!(consumed, stream.len());
        assert!(out == expected, "whole stream");
        let mut followed = stream.to_vec();
        followed.extend_from_slice(&[0xA5; 40]);
        let mut out = Vec::new();
        let consumed = inflate(&followed, &mut out, expected.len()).expect("inflates");
        assert_eq!(consumed, stream.len());
        assert!(out == expected, "stream with bytes after it");
        for (piece_size, want) in [(1usize, 1usize), (1, 100_000), (7, 3), (9, 259), (4096, 17)] {
            let mut inflater = Inflater::new();
            let mut back = Vec::new();
            'pieces: for piece in followed.chunks(piece_size) {
                let mut piece = piece;
                loop {
                    let (consumed, progress) = inflater.push(piece, want).expect("inflates");
                    piece = &piece[consumed..];
                    let produced = inflater.output().len();
                    back.extend_from_slice(inflater.output());
                    inflater.drain(produced);
                    match progress {
                        Progress::Done => break 'pieces,
                        Progress::NeedInput => break,
                        Progress::OutputFull => {}
                    }
                }
            }
            assert!(inflater.is_done(), "pieces of {piece_size} never finished");
            assert!(back == expected, "pieces of {piece_size}, {want} at a time");
            let stream_length = inflater.total_in() - inflater.leftover().len();
            assert_eq!(stream_length, stream.len(), "pieces of {piece_size}");
        }
    }

    /// Streams of a few bytes to a few hundred reach the fast loop and
    /// leave it for their last bytes, in every block type.
    #[test]
    fn short_streams_decode_in_every_block_type() {
        let text = b"A short stream: short streams, shorter streams, the shortest of streams.";
        for length in 0..text.len() {
            let symbols: Vec<Symbol> = text[..length]
                .iter()
                .map(|byte| Symbol::Literal(*byte))
                .collect();
            let (stream, expected) = fixed_block(&symbols);
            decodes_every_way(&stream, &expected);
        }
        for size in [0usize, 1, 2, 9, 60, 300, 2000, 9000] {
            let data: Vec<u8> = (0..size)
                .map(|index| b"abcabcdabcde <w:t>"[(index * index / 7) % 18])
                .collect();
            for level in [
                crate::io::deflate::Level::Fast,
                crate::io::deflate::Level::Default,
            ] {
                let mut stream = Vec::new();
                crate::io::deflate::compress::deflate_with(&data, &mut stream, level);
                decodes_every_way(&stream, &data);
            }
        }
    }

    /// Matches at the edges of what a match can be: the first byte of
    /// the output, every distance around the sixteen-byte copy, the
    /// longest and shortest lengths, sources that overlap their target,
    /// and the far end of the window.
    #[test]
    fn matches_at_the_edges_copy_exactly() {
        let mut symbols: Vec<Symbol> = (0..40u8)
            .map(|index| Symbol::Literal(index.wrapping_mul(37)))
            .collect();
        for distance in [1usize, 2, 3, 7, 8, 15, 16, 17, 31, 32, 33, 40] {
            for length in [3usize, 4, 15, 16, 17, 31, 32, 33, 64, 257, 258] {
                symbols.push(Symbol::Match(length, distance));
                symbols.push(Symbol::Literal((distance * 16 + length) as u8));
            }
        }
        let (stream, expected) = fixed_block(&symbols);
        decodes_every_way(&stream, &expected);
        // A match as the second symbol, reaching back to the first byte.
        let (stream, expected) = fixed_block(&[Symbol::Literal(b'x'), Symbol::Match(258, 1)]);
        decodes_every_way(&stream, &expected);
        // The whole window: a match from 32,768 bytes back, and one that
        // starts on the output's first byte from as far.
        let mut symbols: Vec<Symbol> = (0..WINDOW)
            .map(|index| Symbol::Literal((index % 251) as u8))
            .collect();
        symbols.push(Symbol::Match(258, WINDOW));
        symbols.push(Symbol::Match(3, WINDOW));
        symbols.push(Symbol::Match(258, WINDOW - 1));
        let (stream, expected) = fixed_block(&symbols);
        decodes_every_way(&stream, &expected);
    }

    /// A distance one past the start of the output is refused, from the
    /// fast loop (the stream whole) and the careful path (byte by byte),
    /// with the same error.
    #[test]
    fn a_distance_before_the_output_is_refused_on_both_paths() {
        for literals in [0usize, 1, 5, 20, 300] {
            let mut symbols: Vec<Symbol> = (0..literals)
                .map(|index| Symbol::Literal(index as u8))
                .collect();
            symbols.push(Symbol::Match(4, literals + 1));
            symbols.extend((0..30u8).map(Symbol::Literal));
            let (stream, _) = fixed_block(&symbols);
            let whole = run(&stream).unwrap_err();
            assert!(
                matches!(whole, InflateError::BadDistance { .. }),
                "{whole:?}"
            );
            let mut inflater = Inflater::new();
            let mut failure = None;
            for byte in &stream {
                if let Err(error) = inflater.push(std::slice::from_ref(byte), usize::MAX) {
                    failure = Some(error);
                    break;
                }
            }
            assert!(
                matches!(failure, Some(InflateError::BadDistance { .. })),
                "{failure:?} after {literals} literals"
            );
        }
    }

    /// Codes longer than the tables' first levels, in both alphabets: a
    /// code whose lengths run from one bit to fifteen. A short stream
    /// takes the narrow literal table and a long one the wide, folded
    /// one; both reach second-level tables.
    #[test]
    fn codes_longer_than_the_first_level_decode() {
        // Lengths 1, 2, ... 14, 15, 15 fill the code space exactly.
        let ladder: Vec<u8> = (1..=15u8).chain([15]).collect();
        let mut literal_lengths = vec![0u8; 286];
        // Literals on the short codes and the long ones, the end code
        // and a length code in the first level, and the longest length
        // code behind a second-level table.
        let coded: [usize; 16] = [
            101, 116, 97, 0, 255, 111, 256, 257, 110, 115, 104, 114, 100, 108, 117, 285,
        ];
        for (symbol, length) in coded.iter().zip(&ladder) {
            literal_lengths[*symbol] = *length;
        }
        let literals: Vec<u8> = coded
            .iter()
            .filter(|symbol| **symbol < 256)
            .map(|symbol| *symbol as u8)
            .collect();
        // Sixteen distance codes on the same ladder, the far ones short.
        let mut distance_lengths = ladder.clone();
        distance_lengths.reverse();
        for count in [30usize, 6000] {
            let mut symbols = Vec::new();
            let mut state = 0x9E37_79B9u32;
            let mut produced = 0usize;
            for _ in 0..count {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let pick = (state >> 8) as usize;
                let distance = usize::from(DISTANCE_BASE[pick % 16]);
                if pick % 5 == 0 && distance <= produced {
                    let length = if pick % 2 == 0 { 3 } else { 258 };
                    symbols.push(Symbol::Match(length, distance));
                    produced += length;
                } else {
                    symbols.push(Symbol::Literal(literals[pick % literals.len()]));
                    produced += 1;
                }
            }
            let (stream, expected) = dynamic_block(&literal_lengths, &distance_lengths, &symbols);
            assert_eq!(stream.len() >= LONG_FROM, count > 1000, "{}", stream.len());
            decodes_every_way(&stream, &expected);
        }
    }

    /// A reserved length code (286) and a distance code no symbol has
    /// (30, in the fixed code) are reported the same from both paths.
    #[test]
    fn reserved_and_unused_codes_are_refused_on_both_paths() {
        let filler: Vec<Symbol> = (0..40u8).map(Symbol::Literal).collect();
        let mut lengths = [8u8; 288];
        lengths[144..256].fill(9);
        lengths[256..280].fill(7);
        let literal_codes = canonical_codes(&lengths);
        let cases = [
            (286usize, false, "length code out of range"),
            (257, true, "code with no symbol"),
        ];
        for (symbol, then_distance_30, what) in cases {
            let mut writer = BitWriter::default();
            writer.bits(1, 1);
            writer.bits(1, 2);
            let mut decoded = Vec::new();
            write_symbols(&mut writer, &lengths, &[5u8; 30], &filler, &mut decoded);
            let mut writer = without_end_code(writer, &lengths);
            writer.code(literal_codes[symbol], u32::from(lengths[symbol]));
            if then_distance_30 {
                writer.code(30, 5);
            }
            // Enough bytes behind it that the fast loop meets the code.
            writer.bits(0, 32);
            writer.bits(0, 32);
            writer.bits(0, 32);
            let stream = writer.bytes;
            let whole = run(&stream).unwrap_err();
            assert!(
                matches!(whole, InflateError::Corrupt { what: found, .. } if found == what),
                "{whole:?}, expected {what}"
            );
            let mut inflater = Inflater::new();
            let mut failure = None;
            for byte in &stream {
                if let Err(error) = inflater.push(std::slice::from_ref(byte), usize::MAX) {
                    failure = Some(error);
                    break;
                }
            }
            assert_eq!(failure, Some(whole));
        }
    }

    /// Takes back the end-of-block code `write_symbols` ended with.
    fn without_end_code(mut writer: BitWriter, lengths: &[u8]) -> BitWriter {
        let mut remove = u32::from(lengths[256]);
        while remove > 0 {
            if writer.used == 0 {
                writer.used = 8;
            }
            writer.used -= 1;
            let last = writer.bytes.len() - 1;
            writer.bytes[last] &= !(1u8 << writer.used);
            if writer.used == 0 {
                writer.bytes.pop();
            }
            remove -= 1;
        }
        writer
    }

    #[test]
    fn stored_block_round_trips() {
        let input = [0x01, 0x05, 0x00, 0xFA, 0xFF, b'h', b'e', b'l', b'l', b'o'];
        assert_eq!(run(&input).unwrap(), b"hello");
    }

    /// A small input that inflates far past its first slab (6x the input,
    /// at least 4 KB) grows by doubling, and a small dynamic-block input
    /// decodes from the narrow literal table.
    #[test]
    fn small_inputs_grow_and_decode_unfolded() {
        let mut expanded = Vec::new();
        for index in 0..300_000u32 {
            expanded.push(if index % 1000 < 900 {
                b'a'
            } else {
                (index % 251) as u8
            });
        }
        let mut compressed = Vec::new();
        crate::io::deflate::deflate(&expanded, &mut compressed);
        assert!(
            compressed.len() < LONG_FROM,
            "the input is small: {}",
            compressed.len()
        );
        let mut out = Vec::new();
        inflate(&compressed, &mut out, usize::MAX).expect("inflates");
        assert!(out == expanded);
        let text = b"The quick brown fox jumps over the lazy dog, twice: the quick brown fox.";
        let mut compressed = Vec::new();
        crate::io::deflate::deflate(text, &mut compressed);
        let mut out = Vec::new();
        inflate(&compressed, &mut out, usize::MAX).expect("inflates");
        assert_eq!(out, text);
    }

    /// A loose limit (a PDF stream's 2 GB) does not size the slab for
    /// deflate's worst ratio: a 5 KB page of text took an 8 MB slab. A
    /// limit that binds (a ZIP entry's size) still takes one slab.
    #[test]
    fn loose_limit_starts_small() {
        let text: Vec<u8> = (0..20_000u32)
            .flat_map(|index| format!("word{} ", index % 97).into_bytes())
            .collect();
        let mut compressed = Vec::new();
        crate::io::deflate::deflate(&text, &mut compressed);
        let mut out = Vec::new();
        inflate(&compressed, &mut out, 2 << 30).expect("inflates");
        assert!(out == text);
        assert!(
            out.capacity() < 2 * text.len() + SLAB / 4,
            "slab {} for {} bytes",
            out.capacity(),
            text.len()
        );
        let mut out = Vec::new();
        inflate(&compressed, &mut out, text.len()).expect("inflates");
        assert!(out == text);
    }

    #[test]
    fn fixed_huffman_block() {
        let input = [75, 76, 74, 78, 68, 66, 0];
        assert_eq!(run(&input).unwrap(), b"abcabcabcabcabc");
    }

    #[test]
    fn dynamic_huffman_block() {
        let input = [
            203, 72, 205, 201, 201, 87, 200, 64, 39, 117, 20, 138, 19, 51, 83, 20, 74, 50, 82, 21,
            82, 82, 211, 114, 18, 75, 82, 21, 74, 82, 139, 75, 244, 48, 85, 82, 89, 61, 0,
        ];
        let expected = b"hello hello hello hello, said the deflate test. ".repeat(3);
        assert_eq!(run(&input).unwrap(), expected);
    }

    #[test]
    fn a_large_stream_inflates_into_an_empty_or_a_filled_vector() {
        // Past the slab, so the expected-size path moves its output out
        // (empty vector) or appends it (filled vector).
        let text: Vec<u8> = (0..3_000_000u32)
            .map(|n| ((n % 251) ^ (n / 7)) as u8)
            .collect();
        let mut compressed = Vec::new();
        super::super::compress::deflate(&text, &mut compressed);
        let mut empty = Vec::new();
        inflate(&compressed, &mut empty, text.len()).unwrap();
        assert_eq!(empty, text);
        let mut filled = b"head".to_vec();
        inflate(&compressed, &mut filled, text.len()).unwrap();
        assert_eq!(&filled[..4], b"head");
        assert_eq!(&filled[4..], &text[..]);
    }

    #[test]
    fn pieces_of_any_size_decode_like_the_whole() {
        let text = b"pieces of a stream, fed a few bytes at a time. ".repeat(4000);
        let mut compressed = Vec::new();
        super::super::compress::deflate(&text, &mut compressed);
        compressed.extend_from_slice(b"tail");
        let whole = run(&compressed[..compressed.len() - 4]).unwrap();
        assert_eq!(whole, text);
        for piece_size in [1usize, 3, 7, 8, 9, 100, 4093] {
            let mut inflater = Inflater::new();
            let mut back = Vec::new();
            let mut fed = 0usize;
            let mut done = false;
            for piece in compressed.chunks(piece_size) {
                let mut piece = piece;
                while !piece.is_empty() && !done {
                    let (consumed, progress) = inflater.push(piece, 1000).unwrap();
                    fed += consumed;
                    piece = &piece[consumed..];
                    let produced = inflater.output().len();
                    back.extend_from_slice(inflater.output());
                    inflater.drain(produced);
                    done = matches!(progress, Progress::Done);
                }
                if done {
                    break;
                }
            }
            assert!(done, "piece size {piece_size} never finished");
            assert_eq!(back, text, "piece size {piece_size}");
            assert_eq!(inflater.total_out(), text.len());
            let leftover = inflater.leftover();
            let stream_len = fed - leftover.len();
            assert_eq!(stream_len, compressed.len() - 4, "piece size {piece_size}");
            assert!(
                leftover.len() <= 4,
                "piece size {piece_size} over-read {leftover:?}"
            );
            assert_eq!(leftover, b"tail"[..leftover.len()].to_vec());
        }
    }

    #[test]
    fn errors_do_not_panic() {
        assert_eq!(
            run(&[0x01, 0x05, 0x00, 0x00, 0x00]),
            Err(InflateError::Corrupt {
                offset: 5,
                what: "stored block length check"
            })
        );
        assert_eq!(
            run(&[0x07]),
            Err(InflateError::Corrupt {
                offset: 1,
                what: "block type 3"
            })
        );
        assert_eq!(run(&[]), Err(InflateError::Truncated));
        let mut out = Vec::new();
        assert_eq!(
            inflate(&[75, 76, 74, 78, 68, 66, 0], &mut out, 4),
            Err(InflateError::TooLarge)
        );
    }
}
