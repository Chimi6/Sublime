//! DEFLATE compression: LZ77 over a 32 KiB window with hash chains, then
//! dynamic Huffman blocks, falling back to stored blocks when they would
//! be smaller. The default level is zlib's lazy evaluation with a price
//! check on short matches and a chain walk as long as the matches it
//! finds allow. On filtered PNG rows it is 0 to 7% behind zlib-ng's
//! level 6 (2.3.3) in bytes for a sixth fewer instructions, and 5%
//! ahead on noise; `DOCS/STATE.md` has what closing the rest costs.

use super::inflate::{CODE_LENGTH_ORDER, DISTANCE_BASE, DISTANCE_EXTRA, LENGTH_BASE, LENGTH_EXTRA};

const WINDOW: usize = 32 * 1024;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const HASH_BITS: u32 = 15;
const HASH_SIZE: usize = 1 << HASH_BITS;
/// Symbols per block before its Huffman codes are rebuilt.
const BLOCK_SYMBOLS: usize = 32 * 1024;
const LITERALS: usize = 286;
const DISTANCES: usize = 30;
const END_OF_BLOCK: u16 = 256;

/// How hard the matcher looks: `Default` is lazy matching over chains of
/// 32 to 64 positions; `Fast` is greedy on the first candidate, for
/// output nobody keeps compressed long (a Word body a reader re-saves);
/// `Max` searches far longer (`--effort max`); `Quick` looks at one
/// earlier place a position and steps over what does not repeat, for
/// image rows written to be shown at once (`--effort fast`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Quick,
    Fast,
    Default,
    Max,
}

impl Level {
    /// The level for a writer's `--effort`, from the one it uses by
    /// default (balanced): max takes the longest search; fast is
    /// balanced (a shorter walk of the same matcher saved under a tenth
    /// of a conversion's time for 1 to 4% more bytes). The writers of
    /// filtered image rows (PNG, a PDF's image pages) take `Quick` for
    /// fast themselves; text in a ZIP and TIFF strips do not.
    pub fn for_effort(balanced: Level, effort: crate::format::Effort) -> Level {
        match effort {
            crate::format::Effort::Max => Level::Max,
            crate::format::Effort::Fast | crate::format::Effort::Balanced => balanced,
        }
    }
}

/// The limits of the lazy matcher's search.
#[derive(Clone, Copy)]
struct Search {
    lazy_length: usize,
    /// The accepted-length average (times 16) from which a held match
    /// of four or more is kept, whatever `lazy_length` says.
    long_at: u32,
    nice_length: usize,
    /// A walk is `chain_per_byte` positions for each byte of the
    /// average accepted match, within these two.
    least_chain: usize,
    most_chain: usize,
    chain_per_byte: usize,
    /// A search past a held match walks a chain this many halvings
    /// shorter.
    held_shift: u32,
    noise_stride: usize,
}

impl Search {
    const DEFAULT: Search = Search {
        lazy_length: LAZY_LENGTH,
        long_at: LONG,
        nice_length: NICE_LENGTH,
        least_chain: LEAST_CHAIN,
        most_chain: MOST_CHAIN,
        chain_per_byte: 4,
        held_shift: 2,
        noise_stride: NOISE_STRIDE,
    };

    /// Measured on PNG rows: 3 to 9% smaller than `DEFAULT` on
    /// screenshots, graphics, and a stock photograph, in 2 to 8 times the
    /// time; past these, 2048-long chains bought 1 to 2% more for twice
    /// that again.
    const MAX: Search = Search {
        lazy_length: 32,
        long_at: u32::MAX,
        nice_length: MAX_MATCH,
        least_chain: 64,
        most_chain: 512,
        chain_per_byte: 64,
        held_shift: 0,
        noise_stride: NOISE_STRIDE,
    };
}

/// `deflate` at `level`.
pub fn deflate_with(input: &[u8], out: &mut Vec<u8>, level: Level) {
    if input.is_empty() {
        return deflate(input, out);
    }
    deflate_part(input, out, level, true);
}

/// Compresses `input` as a raw deflate stream, appending to `out`.
pub fn deflate(input: &[u8], out: &mut Vec<u8>) {
    if input.is_empty() {
        let mut writer = BitWriter::new(out);
        // One empty fixed block: final, type 1, end-of-block (7 zero bits).
        writer.bits(1, 1);
        writer.bits(1, 2);
        writer.bits(0, 7);
        writer.finish();
        return;
    }
    deflate_part(input, out, Level::Default, true);
}

/// Compresses one part of a stream that arrives in pieces. Matches never
/// reach into an earlier part, and a part that is not final ends on a
/// byte boundary with an empty stored block (a sync flush), so parts can
/// be concatenated; the final part ends the stream. An empty non-final
/// part writes nothing.
pub fn deflate_part(input: &[u8], out: &mut Vec<u8>, level: Level, is_final: bool) {
    if input.is_empty() {
        if is_final {
            deflate(input, out);
        }
        return;
    }
    match level {
        Level::Default if input.len() > BOTH_UNDER => {
            return deflate_lazy(input, out, is_final, Search::DEFAULT);
        }
        Level::Default => {
            let mut lazy = Vec::new();
            deflate_lazy(input, &mut lazy, is_final, Search::DEFAULT);
            let mut greedy = Vec::new();
            deflate_part(input, &mut greedy, Level::Fast, is_final);
            let smaller = if greedy.len() < lazy.len() {
                greedy
            } else {
                lazy
            };
            out.extend_from_slice(&smaller);
            return;
        }
        Level::Max => {
            // No one search wins everywhere: the long one on smooth
            // images and text in XML, the default where it does not,
            // and greedy matching on screenshots and some photographs,
            // where the lazy matcher's price check refuses matches that
            // would have paid (greedy is 2 to 9% smaller there). All
            // three run and the smallest part is kept, so max is never
            // larger than fast or balanced.
            let mut best = Vec::new();
            deflate_lazy(input, &mut best, is_final, Search::MAX);
            for other in [Level::Default, Level::Fast] {
                let mut candidate = Vec::new();
                deflate_part(input, &mut candidate, other, is_final);
                if candidate.len() < best.len() {
                    best = candidate;
                }
            }
            out.extend_from_slice(&best);
            return;
        }
        Level::Quick => return deflate_quick(input, out, is_final),
        Level::Fast => {}
    }
    let mut writer = BitWriter::new(out);
    let mut matcher = Matcher::new();
    let mut sequences: Vec<Sequence> = Vec::with_capacity(BLOCK_SYMBOLS / 8);
    let mut position = 0usize;
    let mut block_start = 0usize;
    // The position less the block's symbols so far (see `deflate_lazy`).
    let mut symbol_base = 0usize;
    while position < input.len() {
        let (length, distance) = matcher.find(input, position);
        if length >= MIN_MATCH {
            sequences.push(Sequence {
                start: (position - block_start) as u32,
                length: length as u16,
                distance: distance as u16,
            });
            symbol_base += length - 1;
            // The inside of a long match is not indexed past eight bytes,
            // as zlib's fast strategy does.
            if length <= 8 {
                matcher.insert_range(input, position + 1, position + length);
            }
            position += length;
        } else {
            position += 1;
        }
        if position - symbol_base >= BLOCK_SYMBOLS {
            let ends_stream = is_final && position >= input.len();
            write_block(
                &mut writer,
                &input[block_start..position],
                &mut sequences,
                ends_stream,
            );
            sequences.clear();
            block_start = position;
            symbol_base = position;
        }
    }
    if block_start < input.len() {
        write_block(&mut writer, &input[block_start..], &mut sequences, is_final);
    }
    if !is_final {
        write_stored(&mut writer, &[], false);
    }
    writer.finish();
}

/// An input up to this long is parsed both ways at the default level,
/// lazily and greedily, and the smaller kept: the greedy parse chains
/// three-byte matches, which the lazy one's four-byte chains never
/// find and a short text lives on. In 1 KiB pieces greedy is 1 to 23%
/// smaller on XML, prose, CSV, source code, and a binary; in 16 KiB
/// pieces lazy is a fifth to a quarter smaller on three of those and
/// greedy 3 to 5% smaller on the other two; on filtered image rows
/// lazy wins at any size. The second parse costs a short input about
/// half as much again.
const BOTH_UNDER: usize = 16 * 1024;
/// A held match shorter than this is searched past (lazy evaluation),
/// over a quarter of the chain (zlib's rule for a good match, applied
/// to every held one). On 24 filtered images zlib's 16 bought 0.2% for
/// 7% more instructions, and 4 (the level through 1.1.2, where a held
/// match was all but never searched past) was 1.1% larger.
const LAZY_LENGTH: usize = 8;
/// The accepted-length average (times 16) from which a held match of
/// four or more is not searched past: a worksheet's XML (rows of
/// thirty bytes that differ in a digit, 27 bits a row) was 9.7% larger
/// searched past, a literal a row; at 24 it still was, and at 12 the
/// images gave back 0.04%.
const LONG: u32 = 16 * 16;
/// A match this long ends a search.
const NICE_LENGTH: usize = 128;
/// The chain positions walked per search: four for each byte of the
/// average accepted match, between these. Where matches are long there
/// are few searches a byte and each affords a longer walk (an icon of
/// flat areas and gradients is 10% smaller for it); where they are
/// short the walk stays at the least. Measured on 24 filtered images
/// (screenshots, graphics, icons, photographs) against a walk of 2
/// where matches average under eight bytes and 32 elsewhere, the level
/// through 1.1.2: 4.8% smaller for 40% more instructions. Each tenth
/// more instructions past here buys about 0.4%: zlib's 128 everywhere
/// is 1.5% smaller again at three times the instructions.
const LEAST_CHAIN: usize = 32;
const MOST_CHAIN: usize = 64;
/// A three-byte match farther than this costs more than its literals.
const TOO_FAR: usize = 4096;
/// Of a maximal match (a run or a long repeat), only this many final
/// positions are indexed: enough that the next search finds a near
/// copy, where indexing all of a flat image's runs cost 10 times the
/// time and indexing none tripled its size.
const MAXIMAL_TAIL: usize = 8;
/// The accepted-length average (times 16) under which searches stop at
/// the first candidate: under a byte means noise, where walking on found
/// nothing worth its bits.
const NOISE: u32 = 16;
/// On noise, one position in this many is searched and the rest written
/// as literals: a filtered noise photograph deflates in 40% of the time
/// and a little smaller (literals are what pays there); 16 began to lose
/// ratio on a real photograph.
const NOISE_STRIDE: usize = 8;

/// What each symbol cost in the last block written, in bits: the price
/// list for deciding whether a short match is cheaper than its literals.
/// On filtered photographs most three- to five-byte matches are not
/// (literals alone beat zlib's level 6 there by 5%).
struct Costs {
    literal: [u8; LITERALS],
    distance: [u8; DISTANCES],
}

impl Costs {
    /// Matches this long are always taken.
    const SURE: usize = 16;

    fn new() -> Costs {
        let mut literal = [8u8; LITERALS];
        for cost in &mut literal[257..] {
            *cost = 7;
        }
        Costs {
            literal,
            distance: [5; DISTANCES],
        }
    }

    fn learn(&mut self, literal_lengths: &[u8], distance_lengths: &[u8]) {
        // An unseen symbol is priced as a rare one would be.
        for (cost, length) in self.literal.iter_mut().zip(literal_lengths) {
            *cost = if *length == 0 { 14 } else { *length };
        }
        for (cost, length) in self.distance.iter_mut().zip(distance_lengths) {
            *cost = if *length == 0 { 10 } else { *length };
        }
    }

    fn worth(&self, length: usize, distance: usize, bytes: &[u8]) -> bool {
        if length >= Self::SURE {
            return true;
        }
        let (length_code, length_extra, _) = length_symbol(length as u16);
        let (distance_code, distance_extra, _) = distance_symbol(distance as u16);
        let match_bits = u32::from(self.literal[usize::from(length_code)])
            + u32::from(length_extra)
            + u32::from(self.distance[usize::from(distance_code)])
            + u32::from(distance_extra);
        let literal_bits: u32 = bytes
            .iter()
            .map(|byte| u32::from(self.literal[usize::from(*byte)]))
            .sum();
        match_bits < literal_bits
    }
}

/// The default level: zlib's lazy evaluation (`deflate_slow`). Every
/// position is indexed; each match found is held while the next position
/// is searched for a longer one.
fn deflate_lazy(input: &[u8], out: &mut Vec<u8>, is_final: bool, search: Search) {
    let mut accepted = NOISE;
    let mut costs = Costs::new();
    let mut writer = BitWriter::new(out);
    let mut matcher = Matcher::new();
    let mut sequences: Vec<Sequence> = Vec::with_capacity(BLOCK_SYMBOLS / 8);
    let mut block_start = 0usize;
    let mut position = 0usize;
    // A block ends by its count of symbols, which nothing counts one by
    // one: every byte before the one still owed is a literal or inside
    // a match, so the count is the position less this, which starts at
    // the block's start and moves up by the bytes each match spans past
    // its first.
    let mut symbol_base = 0usize;
    // The match found at the previous position; that position's byte is
    // owed (as a literal or the match's start) until this one decides.
    let mut previous_length = 0usize;
    let mut previous_distance = 0usize;
    let total = input.len();
    // Positions with the four bytes a chain hashes.
    let hashable = total.saturating_sub(3);
    while position < total {
        // On noise (nothing accepted lately) most positions are written
        // as literals without a search: a search every `NOISE_STRIDE`
        // positions keeps the average current, so matching resumes when
        // the data turns compressible.
        if accepted < NOISE && previous_length < MIN_MATCH && position % search.noise_stride != 0 {
            position += 1;
            previous_length = 0;
            let symbols = position - symbol_base;
            if symbols < BLOCK_SYMBOLS {
                // The literals up to the next search, in one step (a
                // block still ends on its last symbol).
                let to_search = position.next_multiple_of(search.noise_stride) - position;
                let room = BLOCK_SYMBOLS - symbols;
                position += to_search.min(total - position).min(room);
            }
            if position - symbol_base >= BLOCK_SYMBOLS {
                let (literal_lengths, distance_lengths) = write_block(
                    &mut writer,
                    &input[block_start..position],
                    &mut sequences,
                    false,
                );
                costs.learn(&literal_lengths, &distance_lengths);
                sequences.clear();
                block_start = position;
                symbol_base = position;
            }
            continue;
        }
        // Chains hash four bytes, as libdeflate's do: a three-byte hash
        // chained every short repeat of a photograph, walked for matches
        // the price check then refused (4% larger and slower).
        let first = if position < hashable {
            let hash = Matcher::hash4(input, position);
            matcher.link(hash, position)
        } else {
            WINDOW
        };
        let mut length = 0;
        let mut distance = 0;
        // Where matches run long a byte inside one costs a fraction of a
        // bit, and the literal a later match leaves behind costs more
        // than the match gains: a held match of four or more is kept.
        let lazy_length = if accepted < search.long_at {
            search.lazy_length
        } else {
            search.lazy_length.min(4)
        };
        if previous_length < lazy_length {
            let chain = if accepted < NOISE {
                1
            } else {
                let afforded = accepted as usize * search.chain_per_byte / 16;
                let chain = afforded.clamp(search.least_chain, search.most_chain);
                if previous_length >= MIN_MATCH {
                    (chain >> search.held_shift).max(1)
                } else {
                    chain
                }
            };
            // Most searches on a photograph end here, with no call:
            // nothing in the window shares the hash.
            if first < WINDOW {
                (length, distance) = matcher.longest(
                    input,
                    position,
                    first,
                    previous_length,
                    chain,
                    search.nice_length,
                );
            }
            if length == MIN_MATCH && distance > TOO_FAR {
                length = 0;
            }
            if length >= MIN_MATCH
                && !costs.worth(length, distance, &input[position..position + length])
            {
                length = 0;
            }
            // A running average of accepted match lengths (times 16): on
            // noise, where nothing past the first candidate pays, the walk
            // stops there. A search past a held match is not counted: it
            // finds nothing longer most times, which says nothing of the
            // data (counted, a longer lazy length dragged the average
            // into the noise).
            if previous_length < MIN_MATCH {
                accepted = accepted - accepted / 16 + length as u32;
            }
        }
        let owed;
        if previous_length >= MIN_MATCH && length <= previous_length {
            // The held match wins: it starts at the previous position.
            sequences.push(Sequence {
                start: (position - 1 - block_start) as u32,
                length: previous_length as u16,
                distance: previous_distance as u16,
            });
            symbol_base += previous_length - 1;
            let end = position - 1 + previous_length;
            let index_from = if previous_length == MAX_MATCH {
                (end - MAXIMAL_TAIL).max(position + 1)
            } else {
                position + 1
            };
            let index_to = end.min(hashable);
            if index_from < index_to {
                matcher.link_range(input, index_from, index_to);
            }
            position = end;
            previous_length = 0;
            owed = 0;
        } else {
            previous_length = length;
            previous_distance = distance;
            position += 1;
            owed = 1;
        }
        // The block ends before any byte still owed.
        let block_end = position - owed;
        if block_end - symbol_base >= BLOCK_SYMBOLS {
            let (literal_lengths, distance_lengths) = write_block(
                &mut writer,
                &input[block_start..block_end],
                &mut sequences,
                false,
            );
            costs.learn(&literal_lengths, &distance_lengths);
            sequences.clear();
            block_start = block_end;
            symbol_base = block_end;
        }
    }
    write_block(&mut writer, &input[block_start..], &mut sequences, is_final);
    if !is_final {
        write_stored(&mut writer, &[], false);
    }
    writer.finish();
}

/// The quick level's table: the last position seen with each hash of
/// four bytes, and nothing behind it.
const QUICK_BITS: u32 = 15;
/// Positions without a match before the step between searches grows by
/// one (a search every position, then every second, ...): rows that do
/// not repeat (a photograph's) are stepped over, as LZ4 steps. A
/// filtered photograph then deflates at four times the speed for 1%
/// more bytes.
const QUICK_PATIENCE: u32 = 32;
/// The longest step between searches.
const QUICK_STRIDE: usize = 16;
/// A match this long is taken unpriced and brings the search back to
/// every position; a shorter one is taken when its literals would cost
/// more, and says nothing of what follows.
const QUICK_SURE: usize = 8;
/// The least and the most a literal is priced at, in quarter bits (an
/// unseen byte the most).
const QUICK_LEAST: u32 = 8;
const QUICK_MOST: u32 = 48;

/// What each byte would cost as a literal, in quarter bits, by how
/// often it comes in the bytes `ahead` (a quarter of the next 32 KiB).
/// A photograph's filtered rows are small differences that cost two to
/// four bits each: a match of four or five of them saves nothing. The
/// codes the last block was written with are no guide: they price the
/// literals left over once such matches were taken.
fn quick_prices(ahead: &[u8]) -> [u8; 256] {
    let sample = &ahead[..ahead.len().min(BLOCK_SYMBOLS)];
    let mut counts = [0u32; 256];
    let mut total = 0u32;
    for byte in sample.iter().step_by(4) {
        counts[usize::from(*byte)] += 1;
        total += 1;
    }
    let mut prices = [QUICK_MOST as u8; 256];
    for (price, count) in prices.iter_mut().zip(counts) {
        if count > 0 {
            // The base-two logarithm of total over count, to a quarter:
            // the whole part and the two bits after the leading one.
            let ratio = (u64::from(total) << 16) / u64::from(count);
            let whole = ratio.ilog2();
            let fraction = ((ratio << 2) >> whole) & 3;
            let quarters = whole.saturating_sub(16) * 4 + fraction as u32;
            *price = quarters.clamp(QUICK_LEAST, QUICK_MOST) as u8;
        }
    }
    prices
}

/// The quick level's hash of the four bytes `word`.
#[inline(always)]
fn quick_hash(word: u32) -> usize {
    (word.wrapping_mul(0x9E37_79B1) >> (32 - QUICK_BITS)) as usize
}

/// The quick level: greedy matching against the one earlier position
/// that shares a hash of four bytes (zlib's level 1 walks four), with
/// no index of a match's inside but its last positions. Blocks are
/// written as every level's are, so the codes still fit the data.
fn deflate_quick(input: &[u8], out: &mut Vec<u8>, is_final: bool) {
    let mut writer = BitWriter::new(out);
    // The last position with each hash, a window ahead of itself (see
    // `Matcher`): an empty slot is a window or more behind.
    let mut head: Box<[u32; 1 << QUICK_BITS]> = boxed(0);
    let mut sequences: Vec<Sequence> = Vec::with_capacity(BLOCK_SYMBOLS / 8);
    let total = input.len();
    // Positions with the four bytes a search hashes.
    let hashable = total.saturating_sub(3);
    let mut position = 0usize;
    let mut block_start = 0usize;
    let mut symbol_base = 0usize;
    let mut misses = 0u32;
    let mut prices = quick_prices(input);
    while position < hashable {
        let here = word(input, position);
        let hash = quick_hash(here);
        let ahead = (position as u32).wrapping_add(WINDOW as u32);
        let distance = ahead.wrapping_sub(head[hash]) as usize;
        head[hash] = ahead;
        let mut length = 0usize;
        if distance < WINDOW && distance <= position && word(input, position - distance) == here {
            let limit = (total - position).min(MAX_MATCH);
            length = 4 + common_prefix(input, position - distance + 4, position + 4, limit - 4);
            if length < QUICK_SURE {
                // A length code is about six bits and a distance code
                // five, with the distance's extra bits.
                let match_bits = 11 + distance.ilog2().saturating_sub(1);
                let literal_quarters: u32 = input[position..position + length]
                    .iter()
                    .map(|byte| u32::from(prices[usize::from(*byte)]))
                    .sum();
                if literal_quarters <= match_bits * 4 {
                    length = 0;
                }
            }
        }
        if length == 0 {
            position += 1 + ((misses / QUICK_PATIENCE) as usize).min(QUICK_STRIDE - 1);
            misses += 1;
        } else {
            sequences.push(Sequence {
                start: (position - block_start) as u32,
                length: length as u16,
                distance: distance as u16,
            });
            symbol_base += length - 1;
            position += length;
            if length >= QUICK_SURE {
                misses = 0;
            }
            // The match's last two positions are indexed: a run or a
            // repeat that goes on is found from where this one ended.
            for back in [2usize, 1] {
                let at = position - back;
                if at < hashable {
                    head[quick_hash(word(input, at))] = (at as u32).wrapping_add(WINDOW as u32);
                }
            }
        }
        if position - symbol_base >= BLOCK_SYMBOLS {
            let end = position.min(total);
            write_block(&mut writer, &input[block_start..end], &mut sequences, false);
            sequences.clear();
            block_start = end;
            symbol_base = end;
            prices = quick_prices(&input[end..]);
        }
    }
    write_block(&mut writer, &input[block_start..], &mut sequences, is_final);
    if !is_final {
        write_stored(&mut writer, &[], false);
    }
    writer.finish();
}

/// A match, by where it starts in its block. A block is its bytes and
/// these: the bytes between matches are literals, read from the input
/// when the block is written, so a photograph (nearly all literals)
/// stores next to nothing per byte where a symbol each was six bytes
/// written once and read three times.
#[derive(Clone, Copy)]
struct Sequence {
    start: u32,
    length: u16,
    distance: u16,
}

/// Finds earlier occurrences through hash chains. The chain links are a
/// ring of sixteen-bit distances, one slot per window position, so the
/// walk (a dependent load per step) stays in cache; an array of
/// positions the size of the input missed on every step.
struct Matcher {
    /// The last position with each hash, a window ahead of itself, so
    /// that an empty slot (zero) is a window or more behind any position
    /// and needs no test of its own. Arrays of known length: no lookup
    /// is checked against one.
    head: Box<[u32; HASH_SIZE]>,
    /// Distance from a position to the previous one with the same hash,
    /// indexed by position modulo the window; zero ends the chain.
    prev: Box<[u16; WINDOW]>,
}

/// An array on the heap, made there (not on the stack and moved).
fn boxed<T: Copy, const N: usize>(value: T) -> Box<[T; N]> {
    match vec![value; N].into_boxed_slice().try_into() {
        Ok(array) => array,
        // Not reached: the slice has `N` elements.
        Err(_) => Box::new([value; N]),
    }
}

/// The four bytes at `at` as a word; zero past the end.
#[inline(always)]
fn word(input: &[u8], at: usize) -> u32 {
    match input.get(at..).and_then(|rest| rest.first_chunk::<4>()) {
        Some(bytes) => u32::from_le_bytes(*bytes),
        None => 0,
    }
}

/// The last four bytes of `bytes` as a word; zero when there are fewer.
#[inline(always)]
fn last_word(bytes: &[u8]) -> u32 {
    match bytes.last_chunk::<4>() {
        Some(four) => u32::from_le_bytes(*four),
        None => 0,
    }
}

impl Matcher {
    fn new() -> Matcher {
        Matcher {
            head: boxed(0),
            prev: boxed(0),
        }
    }

    fn hash(input: &[u8], position: usize) -> usize {
        let word = (u32::from(input[position]) << 16)
            | (u32::from(input[position + 1]) << 8)
            | u32::from(input[position + 2]);
        (word.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
    }

    #[inline(always)]
    fn hash4(input: &[u8], position: usize) -> usize {
        (word(input, position).wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
    }

    /// Links `position` into its chain; returns the distance back to
    /// the chain's previous head, a window or more when there is none.
    /// (Past 4 GiB the positions wrap: a distance is then still to a
    /// real earlier position, and every match is compared in full.)
    #[inline(always)]
    fn link(&mut self, hash: usize, position: usize) -> usize {
        let ahead = (position as u32).wrapping_add(WINDOW as u32);
        let distance = ahead.wrapping_sub(self.head[hash]);
        let step = if distance < WINDOW as u32 {
            distance as u16
        } else {
            0
        };
        self.prev[position & (WINDOW - 1)] = step;
        self.head[hash] = ahead;
        distance as usize
    }

    /// Links the positions `from..to` (each with four bytes to hash).
    #[inline(always)]
    fn link_range(&mut self, input: &[u8], from: usize, to: usize) {
        let Some(bytes) = input.get(from..to + 3) else {
            return;
        };
        for (offset, four) in bytes.windows(4).enumerate() {
            let word = u32::from_le_bytes([four[0], four[1], four[2], four[3]]);
            let hash = (word.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize;
            self.link(hash, from + offset);
        }
    }

    fn insert(&mut self, input: &[u8], position: usize) {
        if position + MIN_MATCH > input.len() {
            return;
        }
        let hash = Self::hash(input, position);
        self.link(hash, position);
    }

    fn insert_range(&mut self, input: &[u8], from: usize, to: usize) {
        for position in from..to.min(input.len()) {
            self.insert(input, position);
        }
    }

    /// zlib's `longest_match`: walks the chain from `first` back for a
    /// match longer than `previous`, at most `chain` steps, stopping at
    /// `nice`. A candidate is compared in full only when the four bytes
    /// ending a longer match agree (zlib's `scan_end`, as one word).
    /// Kept out of line: inside the caller's loop its own loop ran out
    /// of registers.
    #[inline(never)]
    fn longest(
        &self,
        input: &[u8],
        position: usize,
        first: usize,
        previous: usize,
        mut chain: usize,
        nice: usize,
    ) -> (usize, usize) {
        let limit = (input.len() - position).min(MAX_MATCH);
        let nice = nice.min(limit);
        let mut best_length = previous.max(MIN_MATCH - 1);
        let mut best_distance = 0usize;
        // The farthest back a match may start.
        let reach = position.min(WINDOW - 1);
        if first > reach || best_length >= limit {
            return (0, 0);
        }
        // `ends` stops with the word that ends a match one longer than
        // the best, so a candidate's word is the same four bytes
        // `distance` earlier: one subtraction finds it and checks it.
        // With nothing held yet the word is a match's first three bytes.
        let mut mask = if best_length < 3 {
            0x00FF_FFFF
        } else {
            u32::MAX
        };
        let Some(mut ends) = input.get(..position + best_length.max(3) + 1) else {
            return (0, 0);
        };
        let mut wanted = last_word(ends) & mask;
        let mut distance = first;
        while let Some(at) = ends.len().checked_sub(distance + 4) {
            let candidate =
                u32::from_le_bytes([ends[at], ends[at + 1], ends[at + 2], ends[at + 3]]);
            if candidate & mask == wanted {
                let length = common_prefix(input, position - distance, position, limit);
                if length > best_length {
                    best_length = length;
                    best_distance = distance;
                    if length >= nice {
                        break;
                    }
                    let Some(longer) = input.get(..position + length + 1) else {
                        break;
                    };
                    ends = longer;
                    mask = u32::MAX;
                    wanted = last_word(ends);
                }
            }
            chain -= 1;
            if chain == 0 {
                break;
            }
            let step = usize::from(self.prev[(position - distance) & (WINDOW - 1)]);
            distance += step;
            if step == 0 || distance > reach {
                break;
            }
        }
        if best_distance == 0 {
            (0, 0)
        } else {
            (best_length, best_distance)
        }
    }

    /// The fast level's search: the chain's first candidate only.
    /// Returns `(length, distance)`; a length under `MIN_MATCH` means none.
    fn find(&mut self, input: &[u8], position: usize) -> (usize, usize) {
        if position + MIN_MATCH > input.len() {
            return (0, 0);
        }
        let hash = Self::hash(input, position);
        let distance = self.link(hash, position);
        if distance >= WINDOW || distance > position {
            return (0, 0);
        }
        let start = position - distance;
        let limit = (input.len() - position).min(MAX_MATCH);
        (common_prefix(input, start, position, limit), distance)
    }
}

/// How many bytes at `left` and at `right` agree, up to `limit`.
#[inline(always)]
fn common_prefix(input: &[u8], left: usize, right: usize, limit: usize) -> usize {
    // Both spans sliced once, so the loop checks nothing.
    let (Some(earlier), Some(later)) = (
        input.get(left..left + limit),
        input.get(right..right + limit),
    ) else {
        return 0;
    };
    let mut length = 0usize;
    while length + 8 <= limit {
        let a = u64::from_le_bytes(eight(earlier, length));
        let b = u64::from_le_bytes(eight(later, length));
        if a != b {
            return length + ((a ^ b).trailing_zeros() / 8) as usize;
        }
        length += 8;
    }
    while length < limit && earlier[length] == later[length] {
        length += 1;
    }
    length
}

#[inline(always)]
fn eight(input: &[u8], at: usize) -> [u8; 8] {
    let mut array = [0u8; 8];
    array.copy_from_slice(&input[at..at + 8]);
    array
}

// ----- Huffman codes -----

/// Canonical code lengths for `frequencies`, none longer than `limit`.
/// Frequencies are halved and the tree rebuilt until the limit holds.
pub(crate) fn code_lengths(frequencies: &[u32], limit: u8) -> Vec<u8> {
    let mut weights: Vec<u32> = frequencies.to_vec();
    loop {
        let lengths = huffman_lengths(&weights);
        if lengths.iter().all(|length| *length <= limit) {
            return lengths;
        }
        for weight in &mut weights {
            if *weight > 0 {
                *weight = (*weight >> 1) | 1;
            }
        }
    }
}

/// Unlimited Huffman code lengths by merging the two lightest nodes, with
/// the leaves sorted once and merged nodes kept in a second queue (they
/// are made in nondecreasing weight order): O(n log n). A single used
/// symbol gets length one, as deflate requires.
fn huffman_lengths(weights: &[u32]) -> Vec<u8> {
    let count = weights.len();
    let mut lengths = vec![0u8; count];
    // The weight above the symbol, which sorts as the two would.
    let mut leaves: Vec<u64> = weights
        .iter()
        .enumerate()
        .filter(|(_, weight)| **weight > 0)
        .map(|(symbol, weight)| u64::from(*weight) << 32 | symbol as u64)
        .collect();
    let symbol_of = |leaf: u64| (leaf & 0xFFFF_FFFF) as usize;
    if leaves.is_empty() {
        return lengths;
    }
    if leaves.len() == 1 {
        lengths[symbol_of(leaves[0])] = 1;
        return lengths;
    }
    leaves.sort_unstable();
    let leaf_count = leaves.len();
    // Node ids: leaves 0..leaf_count in sorted order, then merged nodes.
    let mut parents: Vec<usize> = vec![usize::MAX; 2 * leaf_count - 1];
    let mut merged: Vec<u64> = Vec::with_capacity(leaf_count - 1);
    let (mut next_leaf, mut next_merged) = (0usize, 0usize);
    for id in leaf_count..2 * leaf_count - 1 {
        let mut take = || {
            let leaf_first = next_merged >= merged.len()
                || (next_leaf < leaf_count && leaves[next_leaf] >> 32 <= merged[next_merged]);
            if leaf_first {
                next_leaf += 1;
                (leaves[next_leaf - 1] >> 32, next_leaf - 1)
            } else {
                next_merged += 1;
                (merged[next_merged - 1], leaf_count + next_merged - 1)
            }
        };
        let (weight_a, node_a) = take();
        let (weight_b, node_b) = take();
        parents[node_a] = id;
        parents[node_b] = id;
        merged.push(weight_a + weight_b);
    }
    // Parents always have higher ids: depths fill from the root down.
    let root = 2 * leaf_count - 2;
    let mut depths = vec![0u8; 2 * leaf_count - 1];
    for id in (0..root).rev() {
        depths[id] = depths[parents[id]].saturating_add(1);
    }
    for (index, leaf) in leaves.iter().enumerate() {
        lengths[symbol_of(*leaf)] = depths[index];
    }
    lengths
}

/// Canonical codes from lengths, bit-reversed for LSB-first output.
pub(crate) fn canonical_codes(lengths: &[u8]) -> Vec<u16> {
    let mut counts = [0u16; 16];
    for length in lengths {
        counts[usize::from(*length)] += 1;
    }
    counts[0] = 0;
    let mut next = [0u16; 16];
    let mut code = 0u16;
    for length in 1..16 {
        code = (code + counts[length - 1]) << 1;
        next[length] = code;
    }
    lengths
        .iter()
        .map(|length| {
            if *length == 0 {
                return 0;
            }
            let code = next[usize::from(*length)];
            next[usize::from(*length)] += 1;
            reverse(code, *length)
        })
        .collect()
}

fn reverse(code: u16, length: u8) -> u16 {
    code.reverse_bits() >> (16 - u32::from(length))
}

// ----- blocks -----

/// Length to length-code index, for every length 0 to 258.
const fn length_codes() -> [u8; MAX_MATCH + 1] {
    let mut table = [0u8; MAX_MATCH + 1];
    let mut length = MIN_MATCH;
    while length <= MAX_MATCH {
        let mut index = 0;
        while index + 1 < LENGTH_BASE.len() && LENGTH_BASE[index + 1] as usize <= length {
            index += 1;
        }
        table[length] = index as u8;
        length += 1;
    }
    table
}

/// Distance to distance-code index: distances 1 to 256 directly, and
/// beyond that by 128s, since every code boundary past 256 falls on one.
const fn distance_codes() -> [u8; 512] {
    let mut table = [0u8; 512];
    let mut index = 0;
    while index < DISTANCE_BASE.len() {
        let first = DISTANCE_BASE[index] as usize;
        let last = if index + 1 < DISTANCE_BASE.len() {
            DISTANCE_BASE[index + 1] as usize - 1
        } else {
            WINDOW
        };
        if last <= 256 {
            let mut distance = first;
            while distance <= last {
                table[distance - 1] = index as u8;
                distance += 1;
            }
        } else {
            let mut slot = 256 + ((first - 1) >> 7);
            let end = 256 + ((last - 1) >> 7);
            while slot <= end {
                table[slot] = index as u8;
                slot += 1;
            }
        }
        index += 1;
    }
    table
}

static LENGTH_CODES: [u8; MAX_MATCH + 1] = length_codes();
static DISTANCE_CODES: [u8; 512] = distance_codes();

fn length_symbol(length: u16) -> (u16, u8, u16) {
    let index = usize::from(LENGTH_CODES[usize::from(length)]);
    (
        257 + index as u16,
        LENGTH_EXTRA[index],
        length - LENGTH_BASE[index],
    )
}

/// The distance code of a distance, 1 to 32,768.
#[inline(always)]
fn distance_code(distance: u16) -> usize {
    let below = usize::from(distance.wrapping_sub(1));
    let slot = if below < 256 {
        below
    } else {
        256 + (below >> 7)
    };
    usize::from(DISTANCE_CODES[slot & 511])
}

fn distance_symbol(distance: u16) -> (u16, u8, u16) {
    let index = distance_code(distance);
    (
        index as u16,
        DISTANCE_EXTRA[index],
        distance - DISTANCE_BASE[index],
    )
}

/// Writes one block, the bytes `raw` as `sequences` (the bytes after
/// the last match are literals); returns its literal/length and
/// distance code lengths (the lazy level prices its next block's
/// matches by them).
fn write_block(
    writer: &mut BitWriter<'_>,
    raw: &[u8],
    sequences: &mut Vec<Sequence>,
    is_final: bool,
) -> (Vec<u8>, Vec<u8>) {
    // The literals after the last match are written as those before a
    // match are, ahead of a last entry that is no match.
    sequences.push(Sequence {
        start: raw.len() as u32,
        length: 0,
        distance: 0,
    });
    let mut literal_frequencies = [0u32; LITERALS];
    // Thirty-two slots, so a code masked to five bits needs no check.
    let mut length_frequencies = [0u32; 32];
    let mut distance_frequencies = [0u32; 32];
    let mut at = 0usize;
    for sequence in sequences.iter() {
        let start = sequence.start as usize;
        for byte in raw.get(at..start).unwrap_or(&[]) {
            literal_frequencies[usize::from(*byte)] += 1;
        }
        if sequence.length == 0 {
            break;
        }
        at = start + usize::from(sequence.length);
        let length_code = LENGTH_CODES[usize::from(sequence.length).min(MAX_MATCH)];
        length_frequencies[usize::from(length_code)] += 1;
        distance_frequencies[distance_code(sequence.distance) & 31] += 1;
    }
    literal_frequencies[257..].copy_from_slice(&length_frequencies[..LITERALS - 257]);
    literal_frequencies[usize::from(END_OF_BLOCK)] += 1;
    let literal_lengths = code_lengths(&literal_frequencies, 15);
    let mut distance_lengths = code_lengths(&distance_frequencies[..DISTANCES], 15);
    // At least one distance code must be present.
    if distance_lengths.iter().all(|length| *length == 0) {
        distance_lengths[0] = 1;
    }
    let literal_codes = canonical_codes(&literal_lengths);
    let distance_codes = canonical_codes(&distance_lengths);

    // Trim trailing unused codes from the header counts.
    let literal_count = literal_lengths
        .iter()
        .rposition(|length| *length > 0)
        .map_or(257, |last| (last + 1).max(257));
    let distance_count = distance_lengths
        .iter()
        .rposition(|length| *length > 0)
        .map_or(1, |last| last + 1);
    let mut all_lengths: Vec<u8> = Vec::with_capacity(literal_count + distance_count);
    all_lengths.extend_from_slice(&literal_lengths[..literal_count]);
    all_lengths.extend_from_slice(&distance_lengths[..distance_count]);
    let runs = run_length_encode(&all_lengths);
    let mut code_length_frequencies = [0u32; 19];
    for (symbol, _, _) in &runs {
        code_length_frequencies[usize::from(*symbol)] += 1;
    }
    let code_length_lengths = code_lengths(&code_length_frequencies, 7);
    let code_length_codes = canonical_codes(&code_length_lengths);
    let code_length_count = CODE_LENGTH_ORDER
        .iter()
        .rposition(|index| code_length_lengths[*index] > 0)
        .map_or(4, |last| (last + 1).max(4));

    // Size of the dynamic block in bits, to compare with stored blocks:
    // each symbol's count times its code's length, and the extra bits,
    // which the code alone decides.
    let mut dynamic_bits = 3 + 5 + 5 + 4 + 3 * code_length_count;
    for (symbol, extra_bits, _) in &runs {
        dynamic_bits +=
            usize::from(code_length_lengths[usize::from(*symbol)]) + usize::from(*extra_bits);
    }
    let mut body_bits = 0usize;
    for (frequency, length) in literal_frequencies.iter().zip(&literal_lengths) {
        body_bits += *frequency as usize * usize::from(*length);
    }
    for (frequency, extra_bits) in literal_frequencies[257..].iter().zip(&LENGTH_EXTRA) {
        body_bits += *frequency as usize * usize::from(*extra_bits);
    }
    let distances = distance_frequencies
        .iter()
        .zip(&distance_lengths)
        .zip(&DISTANCE_EXTRA);
    for ((frequency, length), extra_bits) in distances {
        body_bits += *frequency as usize * (usize::from(*length) + usize::from(*extra_bits));
    }
    dynamic_bits += body_bits;
    let stored_bits = raw.len().div_ceil(65535).max(1) * 40 + raw.len() * 8;
    if stored_bits <= dynamic_bits {
        write_stored(writer, raw, is_final);
        return (literal_lengths, distance_lengths);
    }

    writer.bits(u32::from(is_final), 1);
    writer.bits(2, 2);
    writer.bits((literal_count - 257) as u32, 5);
    writer.bits((distance_count - 1) as u32, 5);
    writer.bits((code_length_count - 4) as u32, 4);
    for index in CODE_LENGTH_ORDER.iter().take(code_length_count) {
        writer.bits(u32::from(code_length_lengths[*index]), 3);
    }
    for (symbol, extra_bits, extra) in &runs {
        writer.code(
            code_length_codes[usize::from(*symbol)],
            code_length_lengths[usize::from(*symbol)],
        );
        if *extra_bits > 0 {
            writer.bits(u32::from(*extra), u32::from(*extra_bits));
        }
    }

    // Each literal's code with its length above it, one load a literal.
    let mut literal_table = [0u32; 256];
    for (byte, entry) in literal_table.iter_mut().enumerate() {
        *entry = u32::from(literal_codes[byte]) | (u32::from(literal_lengths[byte]) << 16);
    }
    // Each match length's code and extra bits together (at most twenty
    // bits), their count above them.
    let mut length_table = [0u32; MAX_MATCH + 1];
    // Each distance code with its length, the count of all its bits
    // (extra ones too), and the first distance it covers, to take the
    // extra bits from.
    let mut distance_table = [0u64; 32];
    if sequences.len() > 1 {
        for (length, entry) in length_table.iter_mut().enumerate().skip(MIN_MATCH) {
            let (symbol, extra_bits, rest) = length_symbol(length as u16);
            let code_length = u32::from(literal_lengths[usize::from(symbol)]);
            let bits =
                u32::from(literal_codes[usize::from(symbol)]) | (u32::from(rest) << code_length);
            *entry = bits | ((code_length + u32::from(extra_bits)) << 24);
        }
        for (symbol, entry) in distance_table.iter_mut().enumerate().take(DISTANCES) {
            let code_length = u64::from(distance_lengths[symbol]);
            *entry = u64::from(distance_codes[symbol])
                | (code_length << 16)
                | ((code_length + u64::from(DISTANCE_EXTRA[symbol])) << 24)
                | (u64::from(DISTANCE_BASE[symbol]) << 32);
        }
    }
    let end_of_block = (
        u64::from(literal_codes[usize::from(END_OF_BLOCK)]),
        u32::from(literal_lengths[usize::from(END_OF_BLOCK)]),
    );
    let mut packer = Packer::open(writer, body_bits);
    let mut at = 0usize;
    for sequence in sequences.iter() {
        let start = sequence.start as usize;
        packer.literals(raw.get(at..start).unwrap_or(&[]), &literal_table);
        if sequence.length == 0 {
            break;
        }
        at = start + usize::from(sequence.length);
        // A match is at most 48 bits: one flush.
        let length_entry = length_table[usize::from(sequence.length).min(MAX_MATCH)];
        packer.put(u64::from(length_entry & 0x00FF_FFFF), length_entry >> 24);
        let entry = distance_table[distance_code(sequence.distance) & 31];
        let rest = u64::from(sequence.distance).wrapping_sub(entry >> 32);
        let bits = (entry & 0xFFFF) | (rest << ((entry >> 16) & 0xFF));
        packer.put(bits, ((entry >> 24) & 0xFF) as u32);
        packer.flush();
    }
    packer.put(end_of_block.0, end_of_block.1);
    packer.flush();
    packer.close();
    (literal_lengths, distance_lengths)
}

/// A block's symbols packed into bytes reserved for them at once (the
/// block's size is known before it is written): the bits gather in a
/// word that goes out eight bytes at a time, whole bytes kept, with no
/// growth check per symbol.
struct Packer<'w, 'o> {
    writer: &'w mut BitWriter<'o>,
    at: usize,
    buffer: u64,
    count: u32,
}

impl<'w, 'o> Packer<'w, 'o> {
    /// Takes over `writer` for `bits` more bits.
    fn open(writer: &'w mut BitWriter<'o>, bits: usize) -> Packer<'w, 'o> {
        writer.whole_bytes();
        let start = writer.out.len();
        // A flush writes eight bytes wherever it stands.
        let reserved = (writer.count as usize + bits).div_ceil(8) + 8;
        writer.out.resize(start + reserved, 0);
        let buffer = writer.buffer;
        let count = writer.count;
        Packer {
            writer,
            at: start,
            buffer,
            count,
        }
    }

    /// Adds bits to the word; under 57 between flushes.
    #[inline(always)]
    fn put(&mut self, bits: u64, count: u32) {
        self.buffer |= bits << self.count;
        self.count += count;
    }

    /// Writes the word and keeps what did not fill a byte.
    #[inline(always)]
    fn flush(&mut self) {
        if let Some(slot) = self.writer.out.get_mut(self.at..self.at + 8) {
            slot.copy_from_slice(&self.buffer.to_le_bytes());
        }
        let whole = self.count >> 3;
        self.at += whole as usize;
        self.buffer >>= whole * 8;
        self.count &= 7;
    }

    /// Three literals a flush: 45 bits at most.
    #[inline(always)]
    fn literals(&mut self, bytes: &[u8], table: &[u32; 256]) {
        if bytes.len() < 3 {
            // Most runs between matches: nothing to set up.
            if !bytes.is_empty() {
                for byte in bytes {
                    let entry = table[usize::from(*byte)];
                    self.put(u64::from(entry & 0xFFFF), entry >> 16);
                }
                self.flush();
            }
            return;
        }
        let mut triples = bytes.chunks_exact(3);
        for triple in &mut triples {
            for byte in triple {
                let entry = table[usize::from(*byte)];
                self.put(u64::from(entry & 0xFFFF), entry >> 16);
            }
            self.flush();
        }
        let rest = triples.remainder();
        if !rest.is_empty() {
            for byte in rest {
                let entry = table[usize::from(*byte)];
                self.put(u64::from(entry & 0xFFFF), entry >> 16);
            }
            self.flush();
        }
    }

    /// Hands the bits not yet a byte back to the writer.
    fn close(self) {
        self.writer.out.truncate(self.at);
        self.writer.buffer = self.buffer;
        self.writer.count = self.count;
    }
}

fn write_stored(writer: &mut BitWriter<'_>, raw: &[u8], is_final: bool) {
    let mut chunks = raw.chunks(65535).peekable();
    if raw.is_empty() {
        writer.bits(u32::from(is_final), 1);
        writer.bits(0, 2);
        writer.align();
        writer.bytes(&[0, 0, 0xFF, 0xFF]);
        return;
    }
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        writer.bits(u32::from(is_final && last), 1);
        writer.bits(0, 2);
        writer.align();
        let length = chunk.len() as u16;
        writer.bytes(&length.to_le_bytes());
        writer.bytes(&(!length).to_le_bytes());
        writer.bytes(chunk);
    }
}

/// Code lengths as (symbol, extra bit count, extra value) with the 16, 17,
/// and 18 repeat codes.
fn run_length_encode(lengths: &[u8]) -> Vec<(u8, u8, u16)> {
    let mut runs = Vec::new();
    let mut index = 0usize;
    while index < lengths.len() {
        let value = lengths[index];
        let mut run = 1usize;
        while index + run < lengths.len() && lengths[index + run] == value {
            run += 1;
        }
        if value == 0 && run >= 3 {
            let mut remaining = run;
            while remaining >= 3 {
                if remaining >= 11 {
                    let piece = remaining.min(138);
                    runs.push((18, 7, (piece - 11) as u16));
                    remaining -= piece;
                } else {
                    let piece = remaining.min(10);
                    runs.push((17, 3, (piece - 3) as u16));
                    remaining -= piece;
                }
            }
            for _ in 0..remaining {
                runs.push((0, 0, 0));
            }
            index += run;
            continue;
        }
        runs.push((value, 0, 0));
        let mut remaining = run - 1;
        while remaining >= 3 {
            let piece = remaining.min(6);
            runs.push((16, 2, (piece - 3) as u16));
            remaining -= piece;
        }
        for _ in 0..remaining {
            runs.push((value, 0, 0));
        }
        index += run;
    }
    runs
}

// ----- bits -----

struct BitWriter<'o> {
    out: &'o mut Vec<u8>,
    buffer: u64,
    count: u32,
}

impl<'o> BitWriter<'o> {
    fn new(out: &'o mut Vec<u8>) -> BitWriter<'o> {
        BitWriter {
            out,
            buffer: 0,
            count: 0,
        }
    }

    /// Appends `count` bits (at most 32); whole 32-bit words go out at
    /// once, where a push per byte was a tenth of a photo's encode.
    #[inline]
    fn bits(&mut self, value: u32, count: u32) {
        self.buffer |= u64::from(value) << self.count;
        self.count += count;
        if self.count >= 32 {
            self.out
                .extend_from_slice(&(self.buffer as u32).to_le_bytes());
            self.buffer >>= 32;
            self.count -= 32;
        }
    }

    fn code(&mut self, code: u16, length: u8) {
        self.bits(u32::from(code), u32::from(length));
    }

    /// Writes the whole bytes held, leaving under eight bits.
    fn whole_bytes(&mut self) {
        while self.count >= 8 {
            self.out.push(self.buffer as u8);
            self.buffer >>= 8;
            self.count -= 8;
        }
    }

    fn align(&mut self) {
        while self.count > 0 {
            self.out.push(self.buffer as u8);
            self.buffer >>= 8;
            self.count = self.count.saturating_sub(8);
        }
        self.buffer = 0;
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    fn finish(&mut self) {
        self.align();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::deflate::inflate;

    fn round_trip(data: &[u8]) -> usize {
        let mut compressed = Vec::new();
        deflate(data, &mut compressed);
        let mut back = Vec::new();
        let consumed = inflate(&compressed, &mut back, 1 << 26).unwrap();
        assert_eq!(consumed, compressed.len());
        assert_eq!(back, data);
        compressed.len()
    }

    #[test]
    fn compresses_a_large_input_quickly() {
        let mut data = Vec::with_capacity(8 << 20);
        let words: [&[u8]; 8] = [
            b"alpha ",
            b"beta ",
            b"gamma ",
            b"delta ",
            b"epsilon ",
            b"zeta ",
            b"eta ",
            b"theta ",
        ];
        let mut state = 12345u32;
        while data.len() < 8 << 20 {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            data.extend_from_slice(words[(state >> 16) as usize % 8]);
            if state % 7 == 0 {
                data.push(b'\n');
            }
        }
        let started = std::time::Instant::now();
        let mut compressed = Vec::new();
        deflate(&data, &mut compressed);
        let elapsed = started.elapsed();
        let mut back = Vec::new();
        inflate(&compressed, &mut back, 1 << 26).unwrap();
        assert_eq!(back, data);
        eprintln!(
            "deflate 8 MiB of words: {} bytes ({:.1}%) in {:.0} ms ({:.0} MB/s)",
            compressed.len(),
            compressed.len() as f64 * 100.0 / data.len() as f64,
            elapsed.as_secs_f64() * 1000.0,
            data.len() as f64 / 1_048_576.0 / elapsed.as_secs_f64()
        );
    }

    #[test]
    fn every_level_round_trips_and_max_is_smallest() {
        // Text, a smooth ramp, noise, runs, and nothing: each level's
        // stream inflates to the input, and max is never the largest.
        let mut state = 7u32;
        let mut noise = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as u8
        };
        let inputs: Vec<Vec<u8>> = vec![
            b"the quick brown fox jumps over the lazy dog ".repeat(2000),
            (0..200_000u32).map(|i| (i / 300) as u8).collect(),
            (0..100_000).map(|_| noise()).collect(),
            [vec![0u8; 50_000], vec![255u8; 70_000]].concat(),
            Vec::new(),
            vec![42],
        ];
        for data in &inputs {
            let mut sizes = Vec::new();
            for level in [Level::Quick, Level::Fast, Level::Default, Level::Max] {
                let mut compressed = Vec::new();
                deflate_with(data, &mut compressed, level);
                let mut back = Vec::new();
                inflate(&compressed, &mut back, 1 << 26).unwrap();
                assert_eq!(&back, data, "{} bytes", data.len());
                sizes.push(compressed.len());
            }
            // Max keeps the smallest of the three searches above quick.
            let max = sizes[3];
            assert!(sizes[1..].iter().all(|&size| max <= size), "{sizes:?}");
        }
    }

    #[test]
    fn a_short_input_is_never_larger_than_its_greedy_parse() {
        let rows = br#"<row r="7"><c r="A7" t="s"><v>31</v></c><c r="B7"><v>12.5</v></c></row>"#;
        let text = rows.repeat(40);
        for size in [1usize, 60, 700, text.len(), BOTH_UNDER] {
            let data: Vec<u8> = text.iter().cycle().take(size).copied().collect();
            let mut default = Vec::new();
            deflate_with(&data, &mut default, Level::Default);
            let mut greedy = Vec::new();
            deflate_with(&data, &mut greedy, Level::Fast);
            assert!(default.len() <= greedy.len(), "{size} bytes");
            let mut back = Vec::new();
            inflate(&default, &mut back, 1 << 20).unwrap();
            assert_eq!(back, data, "{size} bytes");
        }
    }

    #[test]
    fn parts_concatenate_into_one_stream() {
        let text = b"parts of a stream, each compressed on its own. ".repeat(3000);
        let mut out = Vec::new();
        for (index, part) in text.chunks(50_000).enumerate() {
            let last = index == text.chunks(50_000).count() - 1;
            deflate_part(part, &mut out, Level::Fast, last);
        }
        let mut back = Vec::new();
        inflate(&out, &mut back, 1 << 26).unwrap();
        assert_eq!(back, text);
        // An empty final part after non-final ones still ends the stream.
        let mut out = Vec::new();
        deflate_part(b"abc", &mut out, Level::Default, false);
        deflate_part(&[], &mut out, Level::Default, true);
        let mut back = Vec::new();
        inflate(&out, &mut back, 1 << 26).unwrap();
        assert_eq!(back, b"abc");
    }

    #[test]
    fn round_trips_all_shapes() {
        assert_eq!(round_trip(b""), 2);
        round_trip(b"a");
        round_trip(b"abc");
        let text =
            b"the quick brown fox jumps over the lazy dog, said the deflate test. ".repeat(3000);
        let text_size = round_trip(&text);
        assert!(text_size < text.len() / 20);
        let random: Vec<u8> = (0..200_000u32)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        assert!(round_trip(&random) <= random.len() + random.len() / 200 + 64);
        let mut mixed = Vec::new();
        for index in 0..60_000u32 {
            mixed.extend_from_slice(&(index % 1_003).to_le_bytes());
            mixed.push(b'x');
        }
        let mixed_size = round_trip(&mixed);
        assert!(mixed_size < mixed.len() / 2);
        eprintln!("deflate sizes: text {text_size}, mixed {mixed_size}");
        let long_run = vec![9u8; 300_000];
        assert!(round_trip(&long_run) < 2_000);
        for size in [65_534usize, 65_535, 65_536, 65_537, 131_071] {
            let data: Vec<u8> = (0..size)
                .map(|index| ((index * 31) ^ (index >> 3)) as u8)
                .collect();
            round_trip(&data);
        }
    }
}
