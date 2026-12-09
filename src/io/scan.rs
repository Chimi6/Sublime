//! Byte scanning eight bytes at a time without SIMD intrinsics.
//!
//! Every finder loads a `u64` per step and uses the classic bit tricks for
//! "does any byte in this word equal `c`" and "is any byte below `n`". The
//! tricks can mis-flag bytes *after* the first real match because of borrow
//! propagation, so only the lowest flagged byte is trusted. That is exactly
//! the byte we want.

const LOW_BITS: u64 = 0x0101_0101_0101_0101;
const HIGH_BITS: u64 = 0x8080_8080_8080_8080;

/// Index of the first `,`, `"`, `\n`, or `\r` in `bytes`.
pub fn find_csv_delimiter(bytes: &[u8]) -> Option<usize> {
    scan(bytes, |word| {
        has_byte(word, b',') | has_byte(word, b'"') | has_byte(word, b'\n') | has_byte(word, b'\r')
    })
}

/// Index of the first `"`, `\`, or control byte below 0x20 in `bytes`.
/// The next tab, quote, or line ending: the TSV reader's stops.
pub fn find_tsv_delimiter(bytes: &[u8]) -> Option<usize> {
    scan(bytes, |word| {
        has_byte(word, b'\t') | has_byte(word, b'"') | has_byte(word, b'\n') | has_byte(word, b'\r')
    })
}

/// The next `delimiter`, quote, or line ending: the stops of delimited
/// text with another delimiter (a semicolon, a pipe). Kept out of line so
/// the comma and tab scans stay inlined where they are hot.
#[inline(never)]
pub fn find_delimited(bytes: &[u8], delimiter: u8) -> Option<usize> {
    scan(bytes, |word| {
        has_byte(word, delimiter)
            | has_byte(word, b'"')
            | has_byte(word, b'\n')
            | has_byte(word, b'\r')
    })
}

pub fn find_json_escape(bytes: &[u8]) -> Option<usize> {
    scan(bytes, |word| {
        has_byte(word, b'"') | has_byte(word, b'\\') | has_byte_below(word, 0x20)
    })
}

/// Index of the first `&`, `<`, `>`, or `"` in `bytes`.
pub fn find_html_special(bytes: &[u8]) -> Option<usize> {
    // `<` and `>` differ in one bit, and so do `"` and `&`: with that bit
    // cleared, one test finds either of a pair.
    const NOT_BIT_1: u64 = !(LOW_BITS * 0x02);
    const NOT_BIT_2: u64 = !(LOW_BITS * 0x04);
    scan(bytes, |word| {
        has_byte(word & NOT_BIT_1, b'<') | has_byte(word & NOT_BIT_2, b'"')
    })
}

/// Index of the first `\n` or `\r` in `bytes`.
pub fn find_line_ending(bytes: &[u8]) -> Option<usize> {
    scan(bytes, |word| has_byte(word, b'\n') | has_byte(word, b'\r'))
}

/// Index of the first byte where a web or email address could show: an
/// `@`, a `:`, or a `w` with a `w` after it. A `w` that is the last byte
/// of a word of eight is reported too, the next word not being looked
/// at, so the caller checks what it is given. Prose has a `.` every
/// sentence and next to none of these.
pub fn find_address_hint(bytes: &[u8]) -> Option<usize> {
    scan(bytes, |word| {
        let not_w = word ^ (LOW_BITS * u64::from(b'w'));
        has_byte(word, b'@') | has_byte(word, b':') | has_zero_byte(not_w | (not_w >> 8))
    })
}

/// How many bytes of `bytes` equal either needle. Counted in bytes over
/// pieces short enough that a byte cannot overflow, which the compiler
/// turns into vector compares.
pub fn count_either(bytes: &[u8], first: u8, second: u8) -> usize {
    let mut total = 0usize;
    for piece in bytes.chunks(240) {
        let mut count = 0u8;
        for byte in piece {
            count += u8::from(*byte == first) | u8::from(*byte == second);
        }
        total += usize::from(count);
    }
    total
}

/// Index of the first byte below 0x20 in `bytes`, and whether every byte
/// before it (every byte, when there is none) is ASCII: where a paragraph
/// ends or holds a tab, and whether its UTF-16 length is its byte length,
/// in one pass.
pub fn find_control(bytes: &[u8]) -> (Option<usize>, bool) {
    let mut seen = 0u64;
    let mut offset = 0usize;
    let mut words = bytes.chunks_exact(8);
    for chunk in &mut words {
        let word = load_word(chunk, 0);
        let hits = has_byte_below(word, 0x20);
        if hits != 0 {
            let first = first_flagged_byte(hits);
            // The bytes of this word before the one found.
            let before = word & ((1u64 << (8 * first)) - 1);
            return (Some(offset + first), (seen | before) & HIGH_BITS == 0);
        }
        seen |= word;
        offset += 8;
    }
    for (index, byte) in words.remainder().iter().enumerate() {
        if *byte < 0x20 {
            return (Some(offset + index), seen & HIGH_BITS == 0);
        }
        seen |= u64::from(*byte);
    }
    (None, seen & HIGH_BITS == 0)
}

/// Index of the first byte equal to any of the three needles.
pub fn find_any_of3(bytes: &[u8], first: u8, second: u8, third: u8) -> Option<usize> {
    scan(bytes, |word| {
        has_byte(word, first) | has_byte(word, second) | has_byte(word, third)
    })
}

/// Index of the first byte equal to either needle.
pub fn find_either(bytes: &[u8], first: u8, second: u8) -> Option<usize> {
    scan(bytes, |word| has_byte(word, first) | has_byte(word, second))
}

/// The UTF-16 code units UTF-8 `bytes` stand for: one per character, two
/// for a character of four bytes. Counted from the bytes, a word at a
/// time: every byte is a unit but a continuation byte, and a lead byte of
/// four adds one.
pub fn utf16_units(bytes: &[u8]) -> usize {
    let mut units = bytes.len();
    let mut words = bytes.chunks_exact(8);
    for chunk in &mut words {
        let word = load_word(chunk, 0);
        let high = word & HIGH_BITS;
        if high == 0 {
            continue;
        }
        // Bit 7 without bit 6: a continuation byte.
        let continuations = high & !(word << 1);
        // Bits 7 to 4 all set: the lead byte of four.
        let leads_of_four = high & (word << 1) & (word << 2) & (word << 3);
        units -= continuations.count_ones() as usize;
        units += leads_of_four.count_ones() as usize;
    }
    for byte in words.remainder() {
        units -= usize::from(*byte & 0xC0 == 0x80);
        units += usize::from(*byte >= 0xF0);
    }
    units
}

/// Index of the first `needle` in `bytes`.
pub fn find_byte(bytes: &[u8], needle: u8) -> Option<usize> {
    scan(bytes, |word| has_byte(word, needle))
}

/// `str::find`, `contains` and `split_once` for one ASCII character,
/// through a search kept out of line.
///
/// The standard library inlines its byte search at every call, about 300
/// bytes each, which came to 45 KB of the binary over the readers' 130
/// calls. An ASCII byte is never part of a longer UTF-8 sequence, so the
/// first byte equal to it is the character `str::find` would report.
pub trait AsciiSearch {
    /// The byte index of the first `byte`, as `find(char)`.
    fn find_ascii(&self, byte: u8) -> Option<usize>;
    /// Whether `byte` occurs, as `contains(char)`.
    fn contains_ascii(&self, byte: u8) -> bool;
    /// The text before and after the first `byte`, as `split_once(char)`.
    fn split_once_ascii(&self, byte: u8) -> Option<(&str, &str)>;
}

impl AsciiSearch for str {
    fn find_ascii(&self, byte: u8) -> Option<usize> {
        position_of(self.as_bytes(), byte)
    }

    fn contains_ascii(&self, byte: u8) -> bool {
        position_of(self.as_bytes(), byte).is_some()
    }

    fn split_once_ascii(&self, byte: u8) -> Option<(&str, &str)> {
        let at = position_of(self.as_bytes(), byte)?;
        let before = self.get(..at)?;
        let after = self.get(at + 1..)?;
        Some((before, after))
    }
}

#[inline(never)]
fn position_of(bytes: &[u8], byte: u8) -> Option<usize> {
    debug_assert!(byte.is_ascii());
    find_byte(bytes, byte)
}

/// Runs `flag` over `bytes` a word at a time and returns the index of the
/// lowest flagged byte. `flag` sets the high bit of every byte it matches.
fn scan(bytes: &[u8], flag: impl Fn(u64) -> u64) -> Option<usize> {
    let mut offset = 0usize;
    while offset + 8 <= bytes.len() {
        let hits = flag(load_word(bytes, offset));
        if hits != 0 {
            return Some(offset + first_flagged_byte(hits));
        }
        offset += 8;
    }
    if offset == bytes.len() {
        return None;
    }
    // The tail. A slice of eight bytes or more reloads its last eight: they
    // overlap the previous word, which held no hit, so any hit found is in
    // the tail. A shorter slice is padded with a byte no finder flags.
    if bytes.len() >= 8 {
        let start = bytes.len() - 8;
        let hits = flag(load_word(bytes, start));
        if hits == 0 {
            return None;
        }
        return Some(start + first_flagged_byte(hits));
    }
    let hits = flag(load_padded_word(bytes));
    if hits == 0 {
        return None;
    }
    let first = first_flagged_byte(hits);
    if first >= bytes.len() {
        return None;
    }
    Some(first)
}

/// Loads a tail shorter than eight bytes, padding with `a`. The word is
/// built with shifts rather than through a stack buffer: reloading a
/// buffer as one word right after filling it byte by byte stalls the CPU.
/// A padding byte can still be flagged by the bit tricks after a real hit
/// (or when a finder looks for `a`), which is why `scan` checks the index
/// against the slice length.
fn load_padded_word(tail: &[u8]) -> u64 {
    const PADDING: u8 = b'a';
    let mut word = LOW_BITS * u64::from(PADDING);
    for (index, byte) in tail.iter().enumerate() {
        let shift = index * 8;
        word ^= u64::from(PADDING ^ *byte) << shift;
    }
    word
}

fn load_word(bytes: &[u8], offset: usize) -> u64 {
    let mut chunk = [0u8; 8];
    chunk.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(chunk)
}

/// High bit set in every byte of `word` that is zero (lowest match exact).
fn has_zero_byte(word: u64) -> u64 {
    word.wrapping_sub(LOW_BITS) & !word & HIGH_BITS
}

/// High bit set in every byte of `word` equal to `value` (lowest match exact).
fn has_byte(word: u64, value: u8) -> u64 {
    let spread = LOW_BITS * u64::from(value);
    has_zero_byte(word ^ spread)
}

/// High bit set in every byte of `word` below `limit` (lowest match exact).
/// `limit` must be at most 128.
fn has_byte_below(word: u64, limit: u8) -> u64 {
    let spread = LOW_BITS * u64::from(limit);
    word.wrapping_sub(spread) & !word & HIGH_BITS
}

/// Byte index (0 = lowest address) of the lowest flagged byte.
fn first_flagged_byte(hits: u64) -> usize {
    let bit = hits.trailing_zeros() as usize;
    bit / 8
}

/// A path's `%XX` escapes decoded (`My%20Photo.png`).
pub fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(value) = text
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(value);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_search_agrees_with_the_standard_search() {
        let texts = [
            "",
            ":",
            "a:b",
            "a:b:c",
            "no separator here",
            "trailing:",
            ":leading",
            "日本語:テキスト",
            "é:è",
            "a longer line of text, with a comma past the first eight bytes",
            "sixteen bytes ok:and then some more text after the colon",
        ];
        for text in texts {
            for (byte, character) in [(b':', ':'), (b',', ','), (b' ', ' '), (b'x', 'x')] {
                assert_eq!(text.find_ascii(byte), text.find(character), "{text:?}");
                assert_eq!(
                    text.contains_ascii(byte),
                    text.contains(character),
                    "{text:?}"
                );
                assert_eq!(
                    text.split_once_ascii(byte),
                    text.split_once(character),
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn either_needle_is_counted_at_every_length() {
        let bytes: Vec<u8> = (0..1000u32).map(|index| (index * 7 % 16) as u8).collect();
        for length in [0usize, 1, 15, 16, 239, 240, 241, 481, 1000] {
            let slice = &bytes[..length];
            let expected = slice
                .iter()
                .filter(|byte| matches!(**byte, 10 | 13))
                .count();
            assert_eq!(count_either(slice, 10, 13), expected, "{length}");
        }
    }

    #[test]
    fn controls_are_found_with_whether_the_text_before_is_ascii() {
        let text = "plain words, then a caf\u{e9} and a tab\there, then more\nnext";
        let bytes = text.as_bytes();
        for start in 0..bytes.len() {
            for end in start..=bytes.len() {
                let slice = &bytes[start..end];
                let at = slice.iter().position(|byte| *byte < 0x20);
                let before = &slice[..at.unwrap_or(slice.len())];
                assert_eq!(
                    find_control(slice),
                    (at, before.is_ascii()),
                    "{start}..{end}"
                );
            }
        }
    }

    fn scalar_csv(bytes: &[u8]) -> Option<usize> {
        bytes
            .iter()
            .position(|byte| matches!(byte, b',' | b'"' | b'\n' | b'\r'))
    }

    fn scalar_json(bytes: &[u8]) -> Option<usize> {
        bytes
            .iter()
            .position(|byte| *byte == b'"' || *byte == b'\\' || *byte < 0x20)
    }

    #[test]
    fn utf16_units_match_the_encoder_at_every_alignment() {
        let samples = [
            "",
            "plain ascii, longer than one word of eight bytes",
            "h\u{e9}llo \u{2713} w\u{f6}rld \u{1F600} and \u{10FFFF}\u{1F600}\u{1F600} tail",
            "\u{5d0}\u{5d1}\u{5d2} \u{3042}\u{3044}\u{3046}\u{3048}\u{304a} \u{2028}\u{fffc}",
        ];
        for sample in samples {
            for (start, _) in sample.char_indices() {
                let tail = &sample[start..];
                assert_eq!(
                    utf16_units(tail.as_bytes()),
                    tail.encode_utf16().count(),
                    "{tail:?}"
                );
            }
        }
    }

    #[test]
    fn either_finder_matches_scalar() {
        let samples: Vec<&[u8]> = vec![
            b"",
            b"abc",
            b"abcdefgh\tx",
            b"\x0e",
            b"abcdefghijk\x0e\t",
            b"none of them here",
        ];
        for sample in samples {
            let scalar = sample.iter().position(|byte| matches!(byte, b'\t' | 0x0E));
            assert_eq!(find_either(sample, b'\t', 0x0E), scalar, "{sample:?}");
        }
    }

    #[test]
    fn csv_finder_matches_scalar_on_varied_inputs() {
        let samples: Vec<&[u8]> = vec![
            b"",
            b"abc",
            b"abcdefgh",
            b"abcdefg,",
            b",abcdefgh",
            b"abcdefghijklmnop\"x",
            b"no delimiters here at all really",
            b"line\nbreak",
            b"carriage\rreturn",
            b"\xFF\xFE\x80\x7F,tail",
            b"12345678901234567890123456789,",
        ];
        for sample in samples {
            assert_eq!(find_csv_delimiter(sample), scalar_csv(sample), "{sample:?}");
        }
    }

    #[test]
    fn json_finder_matches_scalar_on_varied_inputs() {
        let samples: Vec<&[u8]> = vec![
            b"",
            b"plain",
            b"eightbyte",
            b"quote\"here",
            b"back\\slash",
            b"tab\there",
            b"\x01",
            b"abcdefghijklmnopqrstuvwxyz\x1f",
            "héllo ✓ world".as_bytes(),
            b"\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF",
        ];
        for sample in samples {
            assert_eq!(find_json_escape(sample), scalar_json(sample), "{sample:?}");
        }
    }

    #[test]
    fn html_finder_matches_scalar_on_every_byte_value_in_every_lane() {
        let scalar = |bytes: &[u8]| {
            bytes
                .iter()
                .position(|byte| matches!(byte, b'&' | b'<' | b'>' | b'"'))
        };
        for value in 0..=255u8 {
            for lane in 0..8usize {
                let mut sample = [b'a'; 16];
                sample[lane] = value;
                assert_eq!(
                    find_html_special(&sample),
                    scalar(&sample),
                    "html {value} {lane}"
                );
                assert_eq!(
                    find_html_special(&sample[..lane + 1]),
                    scalar(&sample[..lane + 1]),
                    "html tail {value} {lane}"
                );
            }
        }
    }

    #[test]
    fn finders_agree_with_scalar_on_every_byte_value_in_every_lane() {
        for value in 0..=255u8 {
            for lane in 0..8usize {
                let mut sample = [b'a'; 16];
                sample[lane] = value;
                assert_eq!(
                    find_csv_delimiter(&sample),
                    scalar_csv(&sample),
                    "csv {value} {lane}"
                );
                assert_eq!(
                    find_json_escape(&sample),
                    scalar_json(&sample),
                    "json {value} {lane}"
                );
            }
        }
    }
}
