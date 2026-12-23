//! Inflate: stored, fixed-Huffman, and dynamic-Huffman blocks, decoded with
//! lookup tables whose entries hold all a symbol needs, or two symbols
//! where two fit, so most cost one table read, from a 64-bit bit buffer
//! refilled eight bytes at a time.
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
/// Output that is copied out is best asked for this much at a time: the
/// slab it is decoded in then stays in the second-level cache.
pub(crate) const PIECE: usize = 64 * 1024;
/// `inflate` asks for no more output than this at first.
const LARGE: usize = 1 << 20;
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

/// The literal/length table's first level covers this many input bits;
/// longer codes go through a second-level table. Twelve bits keeps the
/// table in L1 and leaves room for two short symbols in one entry.
const PRIMARY_BITS: u32 = 12;
const PRIMARY_SIZE: usize = 1 << PRIMARY_BITS;
/// The first level of the distance table.
const DISTANCE_BITS: u32 = 8;
const DISTANCE_SIZE: usize = 1 << DISTANCE_BITS;
/// The codes of the code lengths' own code are at most seven bits.
const PRECODE_BITS: u32 = 7;
/// Room for the second-level tables behind each first level. A table of
/// `k` bits is made for a prefix that at least `k + 1` codes share, but
/// for the last prefix of an incomplete code: so the 288 literal and
/// length codes need at most 72 tables of 8 entries, and the 30 distance
/// codes at most 4 of 128.
const BEHIND: usize = 640;
const DISTANCE_BEHIND: usize = 512;
/// Deflate codes are at most this long.
const MAX_CODE_BITS: u32 = 15;
/// A literal or match is at most this long: two codes of fifteen bits
/// with five and thirteen extra bits.
const MAX_SYMBOL_BITS: u32 = 48;
/// The most output and input one call of the fast loop takes: both are
/// arrays there, of these and of what a round may take past them.
const SPAN: usize = 16 * 1024;
const INPUT_SPAN: usize = 4096;
/// The most output the first call of the fast loop takes.
const FIRST_SPAN: usize = 512;
/// The output room one round of the fast loop may write into: a lookup of
/// literals and one before the match, the longest match as far as the
/// compiler can tell (nine bits of length and five extra bits), and what
/// its copy overruns.
const ROOM: usize = 8 + 511 + 31 + 64;
/// The input one round of the fast loop may read: three refills of at most
/// seven bytes, each reading eight from where the one before ended.
const WORDS: usize = 32;
type Input = [u8; INPUT_SPAN + WORDS];
/// A stream shorter than this decodes with one symbol an entry: joining
/// symbols costs more than it saves on so few.
const LONG_FROM: usize = 4096;
/// With less input than this and less than a window of output, the careful
/// path decodes: it is slower by the symbol, but needs no window of zeros.
const FAST_FROM: usize = 128;

/// Entry layout of the literal/length table. Bits 0 to 5: the bits to
/// consume, all of them, so one shift takes the symbol and the entry
/// needs no masking first: a shift reads only those bits of its count
/// (libdeflate's layout). `LITERALS`: the entry holds literals, as many
/// as bits 30 and 31 say, the bytes in bits 8 up. The code lengths' own
/// code has its symbols as literals.
///
/// Without `LITERALS`, a match length is in bits 23 up, its extra bits
/// already added: a first level sees them behind the code, so each value
/// they can have is an entry of its own. `JOINED` says a literal comes
/// before the length, the byte in bits 8 to 15, and both are counted.
///
/// `SPECIAL` marks everything else. `POINTER`: the code is longer than
/// the first level; bits 19 up are where its second-level table starts,
/// bits 8 to 11 that table's width, and the bits to consume are the
/// first level's, so the entries behind it count from there. No other
/// flag means anything beside it. `EXTRA`: a length whose extra bits do
/// not all fit the first level: its base in bits 23 up, the length of the
/// code alone in bits 8 to 11, and the extra bits are what is left of
/// the consumed bits above that. `END`: the end-of-block code. With none
/// of them, a code no symbol has (no bits to consume) or one the format
/// reserves (lengths 286 and 287).
const BITS_MASK: u32 = 63;
const LITERALS: u32 = 1 << 7;
const COUNT_SHIFT: u32 = 30;
const CODE_SHIFT: u32 = 8;
const SPECIAL: u32 = 1 << 16;
const JOINED_SHIFT: u32 = 17;
const JOINED: u32 = 1 << JOINED_SHIFT;
const POINTER: u32 = 1 << 17;
const EXTRA: u32 = 1 << 18;
const END: u32 = 1 << 19;
const START_SHIFT: u32 = 19;
const LENGTH_SHIFT: u32 = 23;

/// A distance table entry, by field and not packed: the fast loop reads
/// each from memory where it needs it, which costs a load where unpacking
/// costs a shift, and shifts are what the loop has too many of.
#[derive(Clone, Copy)]
struct Far {
    /// The bits to consume, extra bits included.
    bits: u8,
    /// The length of the code alone.
    code: u8,
    /// Where a window that ends at the match has the distance's base: the
    /// window's size less the base, so an extra bit's worth further back
    /// is that much less. Below zero for what is no distance:
    /// `FAR_POINTER`, the way to a second-level table (its start in
    /// `mask`, its width in `code`), or `FAR_NONE`, a code no symbol has
    /// (no bits to consume) or a reserved one (distances 30 and 31).
    place: i16,
    /// The mask of the extra bits.
    mask: u32,
}

const FAR_POINTER: i16 = i16::MIN;
const FAR_NONE: i16 = i16::MIN + 1;

/// The largest alphabet: the fixed literal/length code.
const MAX_SYMBOLS: usize = 288;

/// The tables of a block: canonical Huffman codes as two-level lookup
/// tables indexed by the next input bits (least significant first, as
/// deflate packs them), the first level at the front of each array and
/// the second-level tables behind it. Arrays, not vectors: the fast loop
/// needs one pointer for all of them and no bounds check. They are
/// refilled from block to block.
struct Tables {
    literals: [u32; PRIMARY_SIZE + BEHIND],
    distances: [Far; DISTANCE_SIZE + DISTANCE_BEHIND],
    /// The code length of each literal, for the careful path to take the
    /// first literal alone from an entry of two symbols.
    literal_lengths: [u8; 256],
    /// Where the fast loop left off. It is here because the loop has the
    /// tables' address in a register and no register to spare for another.
    run: Run,
}

impl Tables {
    #[inline(always)]
    fn new() -> Tables {
        Tables {
            literals: [0; PRIMARY_SIZE + BEHIND],
            distances: [Far::ZERO; DISTANCE_SIZE + DISTANCE_BEHIND],
            literal_lengths: [0; 256],
            run: Run {
                read: 0,
                written: 0,
                buffer: 0,
                count: 0,
                stop: Stop::Block,
            },
        }
    }
}

/// Why a code could not be read.
enum Fault {
    Truncated,
    NoSymbol,
}

/// What a table's entries hold.
trait Entry: Copy {
    /// The entry of a code no symbol has.
    fn unused() -> Self;
    /// The entry of a code `length` bits long, or of what is left of one
    /// behind a second-level table.
    fn new(symbol: usize, length: u32) -> Self;
    /// The first-level entry of codes longer than its `bits`: the
    /// second-level table's start and width.
    fn pointer(start: usize, width: u32, bits: u32) -> Self;
    /// Adds the entries of more than one code that are `width` bits
    /// together to a first level that is that wide at the moment.
    fn widen(_entries: &mut [Self], _order: &Order, _width: u32, _join: bool) {}
}

/// An entry of the literal/length table.
impl Entry for u32 {
    fn unused() -> u32 {
        SPECIAL
    }

    fn new(symbol: usize, length: u32) -> u32 {
        let index = match symbol {
            0..=255 => {
                return ((symbol as u32) << CODE_SHIFT) | LITERALS | (1 << COUNT_SHIFT) | length;
            }
            256 => return SPECIAL | END | length,
            _ => symbol - 257,
        };
        let Some(base) = LENGTH_BASE.get(index) else {
            return SPECIAL | length;
        };
        let extra = u32::from(LENGTH_EXTRA[index]);
        let entry = (u32::from(*base) << LENGTH_SHIFT) | (length + extra);
        if extra == 0 {
            entry
        } else {
            entry | SPECIAL | EXTRA | (length << CODE_SHIFT)
        }
    }

    fn pointer(start: usize, width: u32, bits: u32) -> u32 {
        SPECIAL | POINTER | ((start as u32) << START_SHIFT) | (width << CODE_SHIFT) | bits
    }

    fn widen(entries: &mut [u32], order: &Order, width: u32, join: bool) {
        widen(entries, order, width, join);
    }
}

/// An entry of the distance table.
impl Entry for Far {
    fn unused() -> Far {
        Far {
            bits: 0,
            code: 0,
            place: FAR_NONE,
            mask: 0,
        }
    }

    fn new(symbol: usize, length: u32) -> Far {
        let extra = DISTANCE_EXTRA.get(symbol).copied().unwrap_or(0);
        Far {
            bits: length as u8 + extra,
            code: length as u8,
            place: match DISTANCE_BASE.get(symbol) {
                Some(base) => (WINDOW - usize::from(*base)) as i16,
                None => FAR_NONE,
            },
            mask: (1 << extra) - 1,
        }
    }

    fn pointer(start: usize, width: u32, bits: u32) -> Far {
        Far {
            bits: bits as u8,
            code: width as u8,
            place: FAR_POINTER,
            mask: start as u32,
        }
    }
}

/// The extra bits of a length, from the bit buffer as it stood at its
/// code: the entry says how many bits code and extra bits are together
/// and how many the code alone.
#[inline(always)]
fn extra_bits(stood: u64, entry: u32) -> usize {
    let both = stood as u32 & ((1u32 << (entry & 31)) - 1);
    ((both >> ((entry >> CODE_SHIFT) & 15)) & 31) as usize
}

/// A code's symbols in code order (by length, then value) with each
/// one's code bit-reversed.
struct Order {
    symbols: [u16; MAX_SYMBOLS],
    codes: [u16; MAX_SYMBOLS],
    /// Where the codes of each length start, and where among them the
    /// literals end.
    starts: [u16; 17],
    literals_end: [u16; 17],
    /// The match lengths, as far as the table has them.
    matches: [MatchCode; 32],
    match_count: usize,
    /// Which of `matches` are how many bits long, extra bits included.
    of_bits: [u32; 32],
}

/// A match length's code, bit-reversed.
#[derive(Clone, Copy, Default)]
struct MatchCode {
    code: u32,
    length: u32,
    extra: u32,
    base: u32,
}

impl Order {
    fn new() -> Order {
        Order {
            symbols: [0; MAX_SYMBOLS],
            codes: [0; MAX_SYMBOLS],
            starts: [0; 17],
            literals_end: [0; 17],
            matches: [MatchCode::default(); 32],
            match_count: 0,
            of_bits: [0; 32],
        }
    }
}

/// Lays a code out with a first level of `bits` bits. Symbols are taken
/// in code order (by length, then value), so the codes come from a
/// running counter and the codes behind one second-level table are
/// neighbours. The first level grows with the code lengths: each code is
/// stored once, in a table as wide as the code is long, and the table is
/// copied onto its upper half each time it widens by a bit, which fills
/// every repeat of every entry with a few block copies.
///
/// With `join`, an entry whose first symbol is a literal and whose bits
/// hold all of the next symbol too becomes an entry of both, when that is
/// a literal or a match length: `widen` stores each such pair once, when
/// the table is as wide as the two together, and the doubling repeats it
/// (libdeflate 1.27's construction).
fn build<E: Entry>(
    entries: &mut [E],
    lengths: &[u8],
    bits: u32,
    join: bool,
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
    let mut used = 0u16;
    let mut next = [0u16; 16];
    for length in 0..16 {
        order.starts[length] = used;
        next[length] = used;
        used += counts[length];
    }
    order.starts[16] = used;
    // Symbols of one length come in order of value: the literals, then
    // the end-of-block code, then the match lengths.
    for (symbol, length) in lengths.iter().enumerate() {
        if symbol == 256 {
            order.literals_end[..16].copy_from_slice(&next);
        }
        let length = usize::from(*length & 15);
        if length != 0 {
            order.symbols[usize::from(next[length])] = symbol as u16;
            next[length] += 1;
        }
    }
    order.match_count = 0;
    order.of_bits = [0; 32];
    let used = usize::from(used);
    let primary = 1usize << bits;
    // The codes an incomplete code leaves out read as unused.
    let mut code = 0u32;
    let mut code_length = 0u32;
    // How many bits wide the first level is so far.
    let mut width = 0u32;
    entries[0] = E::unused();
    // The second-level table being filled, the first-level index it
    // hangs from, and where the next one goes.
    let mut prefix = usize::MAX;
    let mut sub_start = 0usize;
    let mut sub_size = 0usize;
    let mut sub_next = primary;
    for position in 0..used {
        let symbol = usize::from(order.symbols[position]);
        let length = u32::from(lengths[symbol] & 15);
        if length != code_length {
            code <<= length - code_length;
            code_length = length;
            while width < length.min(bits) {
                entries.copy_within(..1usize << width, 1usize << width);
                width += 1;
                E::widen(entries, order, width, join);
            }
        }
        // The code bit-reversed, for indexing by the input.
        let reversed = (code.reverse_bits() >> (32 - length)) as usize;
        order.codes[position] = reversed as u16;
        code += 1;
        if length <= bits {
            entries[reversed] = E::new(symbol, length);
            counts[length as usize] -= 1;
            order.note_match(symbol, reversed, length);
            continue;
        }
        // Behind a second-level table an entry counts the bits past the
        // first level, which the pointer to the table consumes.
        let entry = E::new(symbol, length - bits);
        if reversed & (primary - 1) != prefix {
            // A new second-level table, wide enough for the longest code
            // behind this prefix: widened until the codes still to come
            // at each length fill it (zlib's sizing).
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
            sub_start = sub_next;
            sub_size = 1usize << sub_bits;
            sub_next += sub_size;
            let Some(behind) = entries.get_mut(sub_start..sub_next) else {
                // Not reached: see `BEHIND`.
                return Err(InflateError::Corrupt {
                    offset,
                    what: "code with no symbol",
                });
            };
            behind.fill(E::unused());
            entries[prefix] = E::pointer(sub_start, sub_bits, bits);
        }
        let mut index = reversed >> bits;
        while index < sub_size {
            entries[sub_start + index] = entry;
            index += 1usize << (length - bits);
        }
        counts[length as usize] -= 1;
    }
    while width < bits {
        entries.copy_within(..1usize << width, 1usize << width);
        width += 1;
        E::widen(entries, order, width, join);
    }
    Ok(())
}

impl Order {
    /// Notes the code of a match length for `widen`.
    fn note_match(&mut self, symbol: usize, code: usize, length: u32) {
        let Some(index) = symbol.checked_sub(257) else {
            return;
        };
        let (Some(base), Some(slot)) = (
            LENGTH_BASE.get(index),
            self.matches.get_mut(self.match_count),
        ) else {
            return;
        };
        let extra = u32::from(LENGTH_EXTRA[index]);
        *slot = MatchCode {
            code: code as u32,
            length,
            extra,
            base: u32::from(*base),
        };
        self.of_bits[((length + extra) & 31) as usize] |= 1 << self.match_count;
        self.match_count += 1;
    }

    /// Calls `each` for every match length of `bits` bits, extra bits
    /// included: with its index, and with the length where an entry has it.
    #[inline(always)]
    fn for_matches(&self, bits: u32, mut each: impl FnMut(u32, u32)) {
        let mut of_bits = self.of_bits[(bits & 31) as usize];
        while of_bits != 0 {
            let found = &self.matches[(of_bits.trailing_zeros() & 31) as usize];
            of_bits &= of_bits - 1;
            for extra in 0..1u32 << found.extra {
                let index = found.code | (extra << found.length);
                each(index, (found.base + extra) << LENGTH_SHIFT);
            }
        }
    }
}

/// Stores the entries that take `total` bits and more than one code or a
/// code alone, in a first level that is that wide at the moment: every
/// value of a match length's extra bits, and with `join` every literal
/// followed by a literal or by a match length. The codes are shorter than
/// `total`, so `order` has them already.
fn widen(entries: &mut [u32], order: &Order, total: u32, join: bool) {
    order.for_matches(total, |index, length| {
        entries[index as usize] = length | total;
    });
    if !join {
        return;
    }
    for first_length in 1..total {
        let second_length = total - first_length;
        let from = usize::from(order.starts[first_length as usize]);
        let to = usize::from(order.literals_end[first_length as usize]);
        if from >= to {
            continue;
        }
        let mut store = |index: u32, base: u32| {
            let start = (index as usize) << first_length;
            let slots = &mut entries[start..start + (1 << first_length)];
            for (symbol, code) in order.symbols[from..to].iter().zip(&order.codes[from..to]) {
                slots[usize::from(*code)] = base | (u32::from(*symbol) << CODE_SHIFT);
            }
        };
        let second = second_length as usize;
        for position in order.starts[second]..order.literals_end[second] {
            let position = usize::from(position);
            let literal = u32::from(order.symbols[position]) << (CODE_SHIFT + 8);
            let base = literal | LITERALS | (2 << COUNT_SHIFT) | total;
            store(u32::from(order.codes[position]), base);
        }
        order.for_matches(second_length, |index, length| {
            store(index, JOINED | length | total);
        });
    }
}

impl Tables {
    /// The entry of the next literal/length code alone, its bits consumed
    /// (and a length's extra bits, unless it is marked `EXTRA`): from an
    /// entry of two symbols, that of the literal it starts with.
    #[inline(always)]
    fn literal(&self, reader: &mut BitReader<'_>) -> Result<u32, Fault> {
        let mut entry = self.literals[look_up(PRIMARY_BITS, reader)];
        let mut skipped = 0;
        let flags = entry & (LITERALS | SPECIAL | JOINED);
        if entry & LITERALS != 0 || flags == JOINED {
            let literal = entry >> CODE_SHIFT;
            let length = self.literal_lengths[usize::from(literal as u8)];
            entry =
                ((literal & 255) << CODE_SHIFT) | LITERALS | (1 << COUNT_SHIFT) | u32::from(length);
        } else if flags == SPECIAL | POINTER {
            skipped = PRIMARY_BITS;
            entry = behind_pointer(&self.literals, entry, reader.buffer >> skipped);
        }
        let code = if entry & LITERALS == 0 && entry & (SPECIAL | EXTRA) == SPECIAL | EXTRA {
            (entry >> CODE_SHIFT) & 15
        } else {
            entry & BITS_MASK
        };
        take_code(reader, skipped, code)?;
        Ok(entry)
    }

    /// The entry of the next distance code, the code's bits consumed.
    #[inline(always)]
    fn distance(&self, reader: &mut BitReader<'_>) -> Result<Far, Fault> {
        let mut far = self.distances[look_up(DISTANCE_BITS, reader)];
        let mut skipped = 0;
        if far.place == FAR_POINTER {
            skipped = DISTANCE_BITS;
            far = far_behind(&self.distances, far, reader.buffer >> skipped);
        }
        take_code(reader, skipped, u32::from(far.code))?;
        Ok(far)
    }

    /// The next symbol of the code lengths' own code, whose table stands
    /// where the literal/length table will: its symbols are literals there.
    fn code_length(&self, reader: &mut BitReader<'_>) -> Result<u8, Fault> {
        let entry = self.literals[look_up(PRECODE_BITS, reader)];
        take_code(reader, 0, entry & BITS_MASK)?;
        Ok((entry >> CODE_SHIFT) as u8)
    }
}

/// The first-level index of the next code.
#[inline(always)]
fn look_up(bits: u32, reader: &mut BitReader<'_>) -> usize {
    if reader.count < MAX_CODE_BITS {
        reader.refill();
    }
    (reader.buffer as usize) & ((1usize << bits) - 1)
}

/// Consumes a code of `code` bits after the `skipped` that led to its
/// second-level table; no bits at all mark a code no symbol has.
#[inline(always)]
fn take_code(reader: &mut BitReader<'_>, skipped: u32, code: u32) -> Result<(), Fault> {
    if code == 0 {
        return Err(Fault::NoSymbol);
    }
    let length = skipped + code;
    if reader.count < length {
        return Err(Fault::Truncated);
    }
    reader.buffer >>= length;
    reader.count -= length;
    Ok(())
}

/// The second-level entry a pointer and the bits after the first level's
/// lead to, in the literal/length table and in the distance table.
#[inline(always)]
fn behind_pointer(entries: &[u32], pointer: u32, bits: u64) -> u32 {
    let start = (pointer >> START_SHIFT) as usize;
    let index = (bits as usize) & ((1usize << ((pointer >> CODE_SHIFT) & 15)) - 1);
    entries.get(start + index).copied().unwrap_or(SPECIAL)
}

#[inline(always)]
fn far_behind(entries: &[Far], pointer: Far, bits: u64) -> Far {
    let index = (bits as usize) & ((1usize << (pointer.code & 15)) - 1);
    let place = pointer.mask as usize + index;
    entries.get(place).copied().unwrap_or(Far::unused())
}

/// Tops the bit buffer up from the eight bytes at `read`, without a
/// branch, and moves `read` past those that fit: the whole word is folded
/// in above `count`, which lands in 56 to 63. Bits of the next byte may
/// sit above `count`; every refill folds that byte in at the same place,
/// so they stay right. Only the low six bits of `count` are the count:
/// the fast loop subtracts whole entries from it, whose low six bits are
/// the bits they consume, and whatever that leaves above is never read
/// (libdeflate's bookkeeping).
#[inline(always)]
fn refill_word(input: &Input, read: &mut usize, buffer: &mut u64, count: &mut u32) {
    if let Some(word) = input.get(*read..*read + 8) {
        let mut held = [0u8; 8];
        held.copy_from_slice(word);
        *buffer |= u64::from_le_bytes(held) << (*count & BITS_MASK);
    }
    *read += ((!*count >> 3) & 7) as usize;
    *count |= 56;
}

/// Stores the literals of an entry at `written`, and moves that past them.
/// Four bytes are written whatever the entry holds.
#[inline(always)]
fn store_literals(view: &mut View, written: &mut usize, entry: u32) {
    let at = WINDOW + *written;
    if let Some(room) = view.get_mut(at..at + 4) {
        room.copy_from_slice(&(entry >> CODE_SHIFT).to_le_bytes());
    }
    *written += (entry >> COUNT_SHIFT) as usize;
}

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

/// Longer matches are copied out of line.
const INLINE: usize = 48;
/// What the fast loop sees of the output: the history a match may reach
/// into, and the room it may write into behind that. An array, so every
/// load and store below is at an offset the compiler can see is inside,
/// and none needs a check of its own.
const VIEW: usize = WINDOW + SPAN + ROOM;
type View = [u8; VIEW];

/// Copies `SIZE` bytes within the view.
#[inline(always)]
fn copy_block<const SIZE: usize>(view: &mut View, from: usize, to: usize) {
    if let Some(block) = view.get(from..from + SIZE) {
        let mut held = [0u8; SIZE];
        held.copy_from_slice(block);
        if let Some(target) = view.get_mut(to..to + SIZE) {
            target.copy_from_slice(&held);
        }
    }
}

/// For a match from under sixteen bytes back: the bits of its pattern in
/// a load of sixteen bytes, the factor that repeats them over all
/// sixteen, and how many of the sixteen are whole repeats.
struct Repeat {
    mask: u128,
    factor: u128,
    step: usize,
}

const REPEATS: [Repeat; 16] = repeats();

const fn repeats() -> [Repeat; 16] {
    let mut table = [const {
        Repeat {
            mask: 0,
            factor: 0,
            step: 16,
        }
    }; 16];
    let mut distance = 1;
    while distance < 16 {
        let mut factor = 0u128;
        let mut at = 0;
        while at < 16 {
            factor |= 1 << (8 * at);
            at += distance;
        }
        table[distance] = Repeat {
            mask: (1 << (8 * distance)) - 1,
            factor,
            step: 16 / distance * distance,
        };
        distance += 1;
    }
    table
}

/// Copies a match within the view; the bytes it writes past the match's
/// end are overwritten by what comes next.
#[inline(always)]
fn copy_match(view: &mut View, written: usize, place: usize, length: usize) {
    // The caller has checked the place; the mask tells the compiler.
    let from = (place & (WINDOW - 1)) + written;
    if place > WINDOW - 16 || length > INLINE {
        copy_seldom(view, from, written, length);
        return;
    }
    // In order, so a source that reaches into the match reads what the
    // copy before it wrote.
    let to = WINDOW + written;
    copy_block::<16>(view, from, to);
    copy_block::<16>(view, from + 16, to + 16);
    copy_block::<16>(view, from + 32, to + 32);
}

/// `copy_match` for a match from under sixteen bytes back or longer than
/// `INLINE`. A call, and marked as a seldom one: the values the loop
/// carries from round to round would otherwise live on the stack.
#[cold]
#[inline(never)]
fn copy_seldom(view: &mut View, from: usize, written: usize, length: usize) {
    let to = WINDOW + written;
    if length > INLINE {
        copy_match_at(view, to, to - from, length);
        return;
    }
    // The pattern repeated over sixteen bytes, by a multiplication where
    // a shuffle would do it in one instruction.
    let repeat = &REPEATS[(to - from) & 15];
    let mut held = [0u8; 16];
    if let Some(block) = view.get(from..from + 16) {
        held.copy_from_slice(block);
    }
    let pattern = u128::from_le_bytes(held) & repeat.mask;
    let pattern = pattern.wrapping_mul(repeat.factor).to_le_bytes();
    // At most sixteen, which the mask tells the compiler.
    let step = repeat.step & 31;
    // Each store runs into the next one's place. Two whatever the length:
    // how many it takes is hard to foresee.
    let mut room = view.get_mut(to..to + length + 48).unwrap_or(&mut []);
    if let Some(target) = room.first_chunk_mut::<48>() {
        target[..16].copy_from_slice(&pattern);
        target[step..step + 16].copy_from_slice(&pattern);
        room = &mut room[2 * step..];
    }
    while room.len() > 48 {
        room[..16].copy_from_slice(&pattern);
        room = &mut room[step..];
    }
}

impl Far {
    const ZERO: Far = Far {
        bits: 0,
        code: 0,
        place: 0,
        mask: 0,
    };

    /// Where the match starts in a window that ends at it: `buffer` is as
    /// it stood at the distance's code.
    #[inline(always)]
    fn place_with(&self, buffer: u64) -> isize {
        let extra = (buffer as u32 >> (self.code & 31)) & self.mask;
        isize::from(self.place) - extra as isize
    }
}

/// A distance whose code is longer than the first level, or one that
/// reaches further back than the output the loop started with.
struct SeldomFar {
    place: isize,
    /// The bits of the whole distance if its code was a longer one, none
    /// if the first level had it.
    skipped: u32,
}

/// Looks a distance up that is not below any the loop may take at once;
/// nothing for a code no distance has.
#[cold]
#[inline(never)]
fn seldom_far(tables: &Tables, buffer: u64) -> Option<SeldomFar> {
    let mut far = tables.distances[(buffer as usize) & (DISTANCE_SIZE - 1)];
    let mut buffer = buffer;
    let mut skipped = 0;
    if far.place == FAR_POINTER {
        buffer >>= DISTANCE_BITS;
        far = far_behind(&tables.distances, far, buffer);
        skipped = DISTANCE_BITS + u32::from(far.bits);
    }
    (far.place != FAR_NONE).then(|| SeldomFar {
        place: far.place_with(buffer),
        skipped,
    })
}

/// Where the fast loop left off.
struct Run {
    /// How far into the input and the output it got.
    read: usize,
    written: usize,
    buffer: u64,
    count: u32,
    stop: Stop,
}

/// The entry of the next literal/length code.
#[inline(always)]
fn literal_at(tables: &Tables, buffer: u64) -> u32 {
    tables.literals[(buffer as usize) & (PRIMARY_SIZE - 1)]
}

/// The rounds. A round is up to three lookups of literals, or one at most
/// and a match, and starts only while `read` and `written` are below
/// their limits: what a round adds to either is bounded by the entries'
/// layout, so the compiler sees that no load or store leaves the arrays.
/// The next entry is looked up before the refill and the match's copy, so
/// neither is on the chain from one symbol to the next.
#[inline(never)]
fn run_rounds(
    tables: &mut Tables,
    input: &Input,
    view: &mut View,
    (read_limit, written_limit): (usize, usize),
    (mut buffer, mut count): (u64, u32),
    history: usize,
) {
    let read_limit = read_limit.min(INPUT_SPAN);
    let written_limit = written_limit.min(SPAN);
    // The first place in the window that is output, when the loop starts:
    // the window's own first once that much output stands behind it.
    let oldest = |history: usize| WINDOW.saturating_sub(history) as isize;
    let oldest_yet = oldest(history);
    let mut read = 0usize;
    let mut written = 0usize;
    refill_word(input, &mut read, &mut buffer, &mut count);
    let mut entry = literal_at(tables, buffer);
    let stop = loop {
        if read >= read_limit || written >= written_limit {
            break Stop::Edge;
        }
        // The buffer as it stood at the entry in hand, for the extra
        // bits of a length.
        let mut stood = buffer;
        buffer >>= entry & BITS_MASK;
        count = count.wrapping_sub(entry);
        if entry & LITERALS != 0 {
            store_literals(view, &mut written, entry);
            entry = literal_at(tables, buffer);
            stood = buffer;
            buffer >>= entry & BITS_MASK;
            count = count.wrapping_sub(entry);
            if entry & LITERALS != 0 {
                store_literals(view, &mut written, entry);
                entry = literal_at(tables, buffer);
                if entry & LITERALS != 0 {
                    buffer >>= entry & BITS_MASK;
                    count = count.wrapping_sub(entry);
                    store_literals(view, &mut written, entry);
                    entry = literal_at(tables, buffer);
                }
                // A match here would want more bits than there are.
                refill_word(input, &mut read, &mut buffer, &mut count);
                continue;
            }
        }
        // A length, perhaps after a literal: the byte is stored either
        // way, and what comes next overwrites it when it is none.
        view[WINDOW + written] = (entry >> CODE_SHIFT) as u8;
        let mut length = (entry >> LENGTH_SHIFT) as usize;
        if entry & SPECIAL != 0 {
            if entry & POINTER != 0 {
                // A code longer than the first level: the pointer
                // consumed the first level's bits and the entry behind it
                // takes the rest.
                entry = behind_pointer(&tables.literals, entry, buffer);
                stood = buffer;
                buffer >>= entry & BITS_MASK;
                count = count.wrapping_sub(entry);
                if entry & LITERALS != 0 {
                    store_literals(view, &mut written, entry);
                    entry = literal_at(tables, buffer);
                    refill_word(input, &mut read, &mut buffer, &mut count);
                    continue;
                }
                length = (entry >> LENGTH_SHIFT) as usize;
            }
            if entry & (SPECIAL | EXTRA) == SPECIAL | EXTRA {
                length += extra_bits(stood, entry);
            } else if entry & SPECIAL != 0 {
                break if entry & END != 0 {
                    Stop::Block
                } else {
                    Stop::Refused
                };
            }
            refill_word(input, &mut read, &mut buffer, &mut count);
            // Always so; said for the compiler, which loses count of the
            // refills where paths join.
            read = read.min(INPUT_SPAN + 7);
        }
        written += ((entry >> JOINED_SHIFT) & 1) as usize;
        // At most 45 bits are gone: a lookup of literals, one of a length,
        // and this. The buffer holds one more than the 56 the count
        // vouches for, so the next round's lookup has its 12.
        let far = &tables.distances[(buffer as usize) & (DISTANCE_SIZE - 1)];
        let mut place = far.place_with(buffer);
        let at_distance = buffer;
        buffer >>= far.bits & 63;
        count = count.wrapping_sub(u32::from(far.bits));
        entry = literal_at(tables, buffer);
        if place < oldest_yet {
            let Some(found) = seldom_far(tables, at_distance) else {
                break Stop::Refused;
            };
            if found.place < oldest(history + written) {
                break Stop::Refused;
            }
            if found.skipped > 0 {
                place = found.place;
                buffer = at_distance >> found.skipped;
                count = count.wrapping_sub(found.skipped - DISTANCE_BITS);
                refill_word(input, &mut read, &mut buffer, &mut count);
                read = read.min(INPUT_SPAN + 14);
                entry = literal_at(tables, buffer);
            }
        }
        refill_word(input, &mut read, &mut buffer, &mut count);
        copy_match(view, written, place as usize, length);
        written += length;
    };
    tables.run = Run {
        read,
        written,
        buffer,
        count: count & BITS_MASK,
        stop,
    };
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
    /// The input or the output has too little left for a round.
    Edge,
    /// At a symbol the careful path is to report.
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
    tables: Box<Tables>,
    /// Output produced, the drained prefix kept as history. The vector
    /// is a slab reused across calls: `filled` bytes of it are valid,
    /// the rest is room already zeroed once.
    out: Vec<u8>,
    filled: usize,
    drained: usize,
    /// Bytes at the front of `out` that are no output: the fast loop wants
    /// a whole window behind it, and until there is that much output,
    /// `add_lead` puts this many zeros there.
    lead: usize,
    /// Output compacted away, so `total_out` is this plus `filled` less
    /// `lead`.
    compacted: usize,
    total_in: usize,
    /// Input a block header straddled: kept here and read before the
    /// next piece, so a caller never re-sends bytes.
    pending: Vec<u8>,
    /// The fast loop met something wrong with the stream: the careful
    /// path takes it from there to the error.
    careful: bool,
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
            tables: Box::new(Tables::new()),
            out: Vec::new(),
            filled: 0,
            drained: 0,
            lead: 0,
            compacted: 0,
            total_in: 0,
            pending: Vec::new(),
            careful: false,
        }
    }

    /// Output not yet taken.
    pub fn output(&self) -> &[u8] {
        self.out.get(self.drained..self.filled).unwrap_or(&[])
    }

    /// Marks `count` bytes of `output` as taken.
    pub fn drain(&mut self, count: usize) {
        self.drained += count;
        if self.drained >= COMPACT_AT {
            let keep_from = self.drained - WINDOW;
            self.out.copy_within(keep_from..self.filled, 0);
            self.filled -= keep_from;
            self.compacted += keep_from - self.lead;
            self.lead = 0;
            self.drained = WINDOW;
        }
    }

    /// Makes sure `room` more bytes fit behind `filled`. A larger slab is
    /// allocated zeroed and only the filled bytes are copied: `resize`
    /// wrote zeros over the whole doubled slab, so every page of it was
    /// resident (a 326 MB sheet held a 512 MB slab).
    fn reserve_room(&mut self, room: usize) {
        if self.out.len() < self.filled + room {
            self.regrow((self.filled + room).max(self.out.len() * 2));
        }
    }

    /// Moves the output to a slab of `size` bytes, without the lead once
    /// a window of output can take its place.
    fn regrow(&mut self, size: usize) {
        let skipped = if self.filled - self.lead >= WINDOW {
            self.lead
        } else {
            0
        };
        let mut larger = vec![0u8; size];
        let kept = self.out.get(skipped..self.filled).unwrap_or(&[]);
        larger[..kept.len()].copy_from_slice(kept);
        self.out = larger;
        self.filled -= skipped;
        self.drained -= skipped;
        self.lead -= skipped;
    }

    /// Puts a window of zeros before the output, and the room a call of the
    /// fast loop wants behind it.
    fn add_lead(&mut self) {
        let room = self.out.len().max(self.filled + SPAN + ROOM);
        let mut larger = vec![0u8; WINDOW + room];
        larger[WINDOW..WINDOW + self.filled].copy_from_slice(&self.out[..self.filled]);
        self.out = larger;
        self.lead = WINDOW;
        self.filled += WINDOW;
        self.drained += WINDOW;
    }

    /// The whole output, when nothing has been drained: the slab itself,
    /// cut to what was written.
    fn into_output(mut self) -> Vec<u8> {
        debug_assert_eq!(self.compacted, 0);
        if self.lead > 0 {
            let filled = self.filled.min(self.out.len());
            self.out.copy_within(self.lead.min(filled)..filled, 0);
        }
        self.out.truncate(self.filled - self.lead);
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
        self.compacted + self.filled - self.lead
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
    /// bytes to spare the fast loop does it; the rest, and a symbol there
    /// is something wrong with, go one at a time, under a checkpoint where
    /// the piece may end inside one.
    fn symbols(
        &mut self,
        reader: &mut BitReader<'_>,
        want: usize,
    ) -> Result<Option<Progress>, InflateError> {
        loop {
            if self.filled - self.drained >= want {
                return Ok(Some(Progress::OutputFull));
            }
            let left = reader.bytes.len() - reader.position;
            if left >= WORDS
                && !self.careful
                && reader.count < 64
                && (self.filled >= WINDOW || left >= FAST_FROM)
            {
                if let Some(block_over) = self.fast_symbols(reader, want) {
                    return Ok(if block_over {
                        None
                    } else {
                        Some(Progress::OutputFull)
                    });
                }
                continue;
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

    /// One call of the hot loop (`run_rounds`): while the piece has `WORDS`
    /// bytes to spare, up to `SPAN` of output. Returns `Some(true)` at the
    /// end of the block, `Some(false)` when the output is full, `None`
    /// when there is more to do.
    #[inline(never)]
    fn fast_symbols(&mut self, reader: &mut BitReader<'_>, want: usize) -> Option<bool> {
        if self.filled < WINDOW {
            self.add_lead();
        }
        self.reserve_room(SPAN + ROOM);
        let start = self.filled;
        // A match that reaches past the output the loop started with takes
        // its slow way, and at the start of a stream that is nearly every
        // one: so the first calls are short, each as long as all before it.
        let history = start - self.lead;
        let wanted = want
            .saturating_sub(start - self.drained)
            .min(history.max(FIRST_SPAN));
        let behind = self.out.get_mut(start - WINDOW..)?;
        let view = behind.first_chunk_mut::<VIEW>()?;
        let input = reader.bytes.get(reader.position..).unwrap_or(&[]);
        let mut tail;
        let whole = match input.first_chunk() {
            Some(whole) => whole,
            None => {
                tail = [0u8; INPUT_SPAN + WORDS];
                tail[..input.len()].copy_from_slice(input);
                &tail
            }
        };
        run_rounds(
            &mut self.tables,
            whole,
            view,
            ((input.len() + 1).saturating_sub(WORDS), wanted),
            (reader.buffer, reader.count),
            history,
        );
        let run = &self.tables.run;
        if matches!(run.stop, Stop::Refused) {
            // The careful path decodes this span again, up to what the
            // loop refused, and reports it.
            self.careful = true;
            return None;
        }
        self.filled += run.written;
        reader.position += run.read;
        // The refills leave bits of the byte at `position` above the
        // count; the careful path expects none.
        reader.buffer = run.buffer & ((1u64 << run.count) - 1);
        reader.count = run.count;
        match run.stop {
            Stop::Block => Some(true),
            // The span is used up, of the output or of the input: full
            // if that satisfies the caller.
            _ if self.filled - self.drained >= want => Some(false),
            _ => None,
        }
    }

    /// One literal or match; false at the end-of-block code.
    #[inline]
    fn symbol(&mut self, reader: &mut BitReader<'_>) -> Result<bool, InflateError> {
        let entry = match self.tables.literal(reader) {
            Ok(entry) => entry,
            Err(fault) => return Err(self.fault(fault, reader)),
        };
        if entry & LITERALS != 0 {
            self.push_byte((entry >> 8) as u8);
            return Ok(true);
        }
        let mut length = (entry >> LENGTH_SHIFT) as usize;
        if entry & (SPECIAL | EXTRA) == SPECIAL | EXTRA {
            let extra = (entry & BITS_MASK) - ((entry >> CODE_SHIFT) & 15);
            length += reader.bits(extra)? as usize;
        } else if entry & SPECIAL != 0 {
            if entry & END != 0 {
                return Ok(false);
            }
            return Err(InflateError::Corrupt {
                offset: self.offset(reader),
                what: "length code out of range",
            });
        }
        let far = match self.tables.distance(reader) {
            Ok(far) => far,
            Err(fault) => return Err(self.fault(fault, reader)),
        };
        if far.place == FAR_NONE {
            return Err(InflateError::Corrupt {
                offset: self.offset(reader),
                what: "distance code out of range",
            });
        }
        let extra = reader.bits(u32::from(far.bits - far.code))?;
        let distance = (WINDOW as i32 - i32::from(far.place) + extra as i32) as usize;
        if distance > self.filled - self.lead {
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
    /// table of joined symbols when the stream is long.
    fn build_tables(
        &mut self,
        literal_lengths: &[u8],
        distance_lengths: &[u8],
        long: bool,
        offset: usize,
    ) -> Result<(), InflateError> {
        let mut order = Order::new();
        build(
            &mut self.tables.literals,
            literal_lengths,
            PRIMARY_BITS,
            long,
            offset,
            &mut order,
        )?;
        for (slot, length) in self.tables.literal_lengths.iter_mut().zip(literal_lengths) {
            *slot = *length;
        }
        build(
            &mut self.tables.distances,
            distance_lengths,
            DISTANCE_BITS,
            false,
            offset,
            &mut order,
        )
    }

    /// The code of block type 2, read from the block's header. The table
    /// for the code lengths' own code stands where the literal/length
    /// table goes afterwards.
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
        build(
            &mut self.tables.literals,
            &code_lengths,
            PRECODE_BITS,
            false,
            offset,
            &mut Order::new(),
        )?;
        let total = literal_count + distance_count;
        let mut all_lengths = [0u8; 286 + 30];
        let lengths = &mut all_lengths[..total];
        let mut index = 0usize;
        while index < total {
            let symbol = match self.tables.code_length(reader) {
                Ok(symbol) => symbol,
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
                    lengths[index] = symbol;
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
    // Output is asked for a few times the input's size at a time,
    // doubling: sizing the slab for the worst ratio gave every PDF content
    // stream (whose limit is a loose 2 GB) megabytes, zeroed and freed,
    // and the fast loop's megabyte per call cost a fresh map, its faults,
    // and an unmap for every small stream.
    let mut want = input.len().saturating_mul(6).clamp(4096, LARGE);
    // When the caller knows the output's size (a ZIP entry's recorded
    // size: the limit binds before deflate's largest ratio does) and it
    // is more than a few windows, the first window's worth is moved to a
    // slab sized for all of it and a round, so that one never doubles (a
    // doubling held the old slab and a new one twice its size at once) and
    // is moved out, not copied. A smaller one has its slab at once.
    let bound = limit <= input.len().saturating_mul(1032);
    let known = bound && limit > 4 * WINDOW;
    if known {
        want = want.min(2 * WINDOW);
    } else if bound {
        want = limit.saturating_add(1);
    }
    if input.len() >= FAST_FROM {
        // The fast loop wants a span and a round behind whatever is there:
        // with less than that beyond `want` the slab would grow, zeroed
        // again, for the last of the output.
        inflater.out = vec![0u8; WINDOW + want + SPAN + ROOM];
        inflater.lead = WINDOW;
        inflater.filled = WINDOW;
        inflater.drained = WINDOW;
    } else {
        inflater.out = vec![0u8; want];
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
            Progress::OutputFull if known => {
                inflater.regrow(limit + SPAN + ROOM);
                want = usize::MAX;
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
        for literals in [0usize, 1, 5, 20, 300, 3000] {
            let mut symbols: Vec<Symbol> = (0..literals)
                .map(|index| Symbol::Literal(index as u8))
                .collect();
            symbols.push(Symbol::Match(4, literals + 1));
            // Enough behind it that the fast loop meets the match.
            symbols.extend((0..200u8).map(Symbol::Literal));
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
    /// has one symbol an entry and a long one joins them; both reach second-level tables.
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

    /// Every match length from near and far, after no, one, and several
    /// literals, in codes short enough that a table entry holds a literal
    /// and the length after it. In the second code a length's extra bits
    /// do not always fit the first level.
    #[test]
    fn every_length_decodes_alone_and_joined_to_a_literal() {
        for short in [
            &[(b'a', 2u8), (b'b', 2)][..],
            &[(b'a', 1), (b'b', 2), (b'c', 3)],
        ] {
            // The short codes leave a half or an eighth of the code space:
            // 32 codes of one length fill it.
            let long = if short.len() == 2 { 6 } else { 8 };
            let mut literal_lengths = vec![0u8; 286];
            literal_lengths[256..].fill(long);
            literal_lengths[usize::from(b'y')] = long;
            literal_lengths[usize::from(b'z')] = long;
            for (literal, length) in short {
                literal_lengths[usize::from(*literal)] = *length;
            }
            let mut distance_lengths = [5u8; 30];
            distance_lengths[..2].fill(4);
            let literal = |index: usize| match index % 7 {
                6 => Symbol::Literal(if index % 2 == 0 { b'y' } else { b'z' }),
                _ => Symbol::Literal(short[index % short.len()].0),
            };
            let mut symbols: Vec<Symbol> = (0..WINDOW).map(literal).collect();
            for length in 3..=258usize {
                let distances = [length % 20 + 1, length, 40 * length, WINDOW + 1 - length];
                for (literals, distance) in distances.into_iter().enumerate() {
                    symbols.extend((0..literals).map(|index| literal(index * length)));
                    symbols.push(Symbol::Match(length, distance));
                }
            }
            let (stream, expected) = dynamic_block(&literal_lengths, &distance_lengths, &symbols);
            assert!(stream.len() >= LONG_FROM);
            decodes_every_way(&stream, &expected);
        }
    }

    /// A reserved length code (286) and a distance code no symbol has
    /// (30, in the fixed code) are reported the same from both paths.
    #[test]
    fn reserved_and_unused_codes_are_refused_on_both_paths() {
        let filler: Vec<Symbol> = (0..200u8).map(Symbol::Literal).collect();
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
            for _ in 0..12 {
                writer.bits(0, 32);
            }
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
    /// decodes with one symbol an entry.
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
            out.capacity() < 2 * text.len() + LARGE / 4,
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
