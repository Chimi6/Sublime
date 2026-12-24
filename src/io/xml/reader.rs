//! A pull reader over well-formed XML: start and end tags with attributes,
//! text with entities decoded (whitespace-only text included: a Word run
//! of one space is text), and nothing else (comments, processing
//! instructions, and the prolog are skipped; CDATA is text). Enough for
//! the Office and OpenDocument formats, which are machine-written.

use crate::io::digits::Digits;
use std::borrow::Cow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlEvent<'a> {
    /// `<name attr="value">`, with `self_closing` for `<name/>`.
    Start {
        name: &'a str,
        attributes: Vec<(&'a str, Cow<'a, str>)>,
        self_closing: bool,
    },
    End {
        name: &'a str,
    },
    Text(Cow<'a, str>),
}

pub struct XmlReader<'a> {
    text: &'a str,
    position: usize,
}

impl<'a> XmlReader<'a> {
    pub fn new(text: &'a str) -> XmlReader<'a> {
        XmlReader { text, position: 0 }
    }

    /// The whole text being read.
    pub fn text(&self) -> &'a str {
        self.text
    }

    /// The byte offset just past the last event returned.
    pub fn position(&self) -> usize {
        self.position
    }

    /// Text between the next start tag of `name` and its end tag, with
    /// nested elements' text concatenated.
    pub fn attribute<'e>(event: &'e XmlEvent<'a>, name: &str) -> Option<&'e str> {
        match event {
            XmlEvent::Start { attributes, .. } => attributes
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.as_ref()),
            _ => None,
        }
    }
}

impl<'a> Iterator for XmlReader<'a> {
    type Item = XmlEvent<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let rest = &self.text[self.position..];
            if rest.is_empty() {
                return None;
            }
            if let Some(after) = rest.strip_prefix('<') {
                if after.starts_with("!--") {
                    let end = rest.find("-->").map_or(rest.len(), |index| index + 3);
                    self.position += end;
                    continue;
                }
                if let Some(cdata) = after.strip_prefix("![CDATA[") {
                    // A section cut short is text to the end of the input.
                    let (text, closing) = match cdata.find("]]>") {
                        Some(end) => (&cdata[..end], 3),
                        None => (cdata, 0),
                    };
                    self.position += 9 + text.len() + closing;
                    return Some(XmlEvent::Text(Cow::Borrowed(text)));
                }
                if after.starts_with('?') || after.starts_with('!') {
                    let end = rest.find('>').map_or(rest.len(), |index| index + 1);
                    self.position += end;
                    continue;
                }
                // A tag cut short is no tag: the events end with the input.
                let Some(end) = tag_end(rest) else {
                    self.position = self.text.len();
                    return None;
                };
                let tag = &rest[1..end];
                self.position += end + 1;
                if let Some(name) = tag.strip_prefix('/') {
                    return Some(XmlEvent::End { name: name.trim() });
                }
                let self_closing = tag.ends_with('/');
                let mut tag = tag;
                while let Some(shorter) = tag.strip_suffix('/') {
                    tag = shorter;
                }
                let (name, attributes) = parse_tag(tag);
                return Some(XmlEvent::Start {
                    name,
                    attributes,
                    self_closing,
                });
            }
            let end = find_byte(rest, b'<').unwrap_or(rest.len());
            let text = &rest[..end];
            self.position += end;
            return Some(XmlEvent::Text(decode_entities(text)));
        }
    }
}

/// Where the tag that opens `rest` closes: its first `>` that is not in a
/// quoted value (`<g id="a>b">`). Eight bytes at a time, the search for
/// the `>` counts the quotes before it: after an even number of `"` and
/// no `'` it is in no value, which is nearly every tag there is.
fn tag_end(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    // A bit for every `"` so far, folded together by byte of the word.
    let mut double = 0u64;
    let mut single = 0u64;
    let mut at = 0;
    while let Some(word) = word_at(bytes, at) {
        let close = marks(word, b'>');
        // The bytes before the first `>`: all eight when there is none.
        let before = (close & close.wrapping_neg()).wrapping_sub(1);
        double ^= every_mark(word, b'"') & before;
        single |= marks(word, b'\'') & before;
        if close != 0 {
            let first = at + first_mark(close);
            if single == 0 && double.count_ones() % 2 == 0 {
                return Some(first);
            }
            return tag_end_past_quotes(rest, first);
        }
        at += 8;
    }
    let first = at + bytes[at..].iter().position(|byte| *byte == b'>')?;
    tag_end_past_quotes(rest, first)
}

/// `tag_end` one quoted value at a time, given the `first` `>`.
#[cold]
fn tag_end_past_quotes(rest: &str, first: usize) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut end = first;
    let mut at = 1;
    loop {
        // Skips the values that open before `end`.
        while at < end {
            match bytes[at] {
                quote @ (b'"' | b'\'') => match find_byte(&rest[at + 1..], quote) {
                    Some(close) => at += close + 2,
                    // No closing quote: the first `>` is as good as any.
                    None => return Some(first),
                },
                _ => at += 1,
            }
        }
        if at <= end {
            return Some(end);
        }
        end = at + find_byte(&rest[at..], b'>')?;
    }
}

const LOW_BITS: u64 = 0x0101_0101_0101_0101;
const HIGH_BITS: u64 = 0x8080_8080_8080_8080;

/// The eight bytes at `at`, the first in the lowest bits.
#[inline(always)]
fn word_at(bytes: &[u8], at: usize) -> Option<u64> {
    let mut word = [0u8; 8];
    word.copy_from_slice(bytes.get(at..at + 8)?);
    Some(u64::from_le_bytes(word))
}

/// The top bit of every byte of `word` that is `byte`. Bytes above the
/// first such one may be marked without being it, never one below.
#[inline(always)]
fn marks(word: u64, byte: u8) -> u64 {
    let diff = word ^ (LOW_BITS * u64::from(byte));
    diff.wrapping_sub(LOW_BITS) & !diff & HIGH_BITS
}

/// `marks` with no byte marked that is not `byte`.
#[inline(always)]
fn every_mark(word: u64, byte: u8) -> u64 {
    let diff = word ^ (LOW_BITS * u64::from(byte));
    !(((diff & !HIGH_BITS) + !HIGH_BITS) | diff) & HIGH_BITS
}

/// Which byte the first of `marks` is.
#[inline(always)]
fn first_mark(marks: u64) -> usize {
    (marks.trailing_zeros() / 8) as usize
}

/// The first `byte` (ASCII) in `text`, eight bytes at a time: a markup
/// byte is found far more often in machine-written XML than `str::find`'s
/// general searcher pays for.
fn find_byte(text: &str, byte: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = 0;
    while let Some(word) = word_at(bytes, at) {
        let found = marks(word, byte);
        if found != 0 {
            return Some(at + first_mark(found));
        }
        at += 8;
    }
    bytes[at..]
        .iter()
        .position(|candidate| *candidate == byte)
        .map(|offset| at + offset)
}

/// Where the name that starts `tag` ends: at the first whitespace, looked
/// for byte by byte up to the first character that is not ASCII.
fn name_end(tag: &str) -> usize {
    let stop = tag
        .bytes()
        .position(|byte| matches!(byte, b' ' | b'\t'..=b'\r') || !byte.is_ascii());
    match stop {
        Some(at) if tag.as_bytes()[at].is_ascii() => at,
        Some(_) => tag.find(char::is_whitespace).unwrap_or(tag.len()),
        None => tag.len(),
    }
}

fn parse_tag(tag: &str) -> (&str, Vec<(&str, Cow<'_, str>)>) {
    let name_end = name_end(tag);
    let name = &tag[..name_end];
    let mut attributes = Vec::new();
    let mut rest = tag[name_end..].trim_start();
    while !rest.is_empty() {
        let equals = match find_byte(rest, b'=') {
            Some(index) => index,
            None => break,
        };
        let key = rest[..equals].trim();
        let after = rest[equals + 1..].trim_start();
        let quote = match after.chars().next() {
            Some(quote @ ('"' | '\'')) => quote,
            _ => break,
        };
        let value_end = match find_byte(&after[1..], quote as u8) {
            Some(index) => index + 1,
            None => break,
        };
        let value = &after[1..value_end];
        attributes.push((key, decode_entities(value)));
        rest = after[value_end + 1..].trim_start();
    }
    (name, attributes)
}

/// Decodes the predefined and numeric character references.
pub fn decode_entities(text: &str) -> Cow<'_, str> {
    if find_byte(text, b'&').is_none() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let after = &rest[index + 1..];
        let end = match after.find(';') {
            Some(end) if end <= 10 => end,
            _ => {
                out.push('&');
                rest = after;
                continue;
            }
        };
        let entity = &after[..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix('#')
                .and_then(|number| match number.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => number.unsigned::<u32>(),
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(ch) => out.push(ch),
            None => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quoted_value_may_hold_a_closing_bracket() {
        let events: Vec<XmlEvent> = XmlReader::new(r#"<a b="x>y" c='>'/><d e="open>t"#).collect();
        let XmlEvent::Start { attributes, .. } = &events[0] else {
            panic!("a start tag");
        };
        assert_eq!(attributes[0].1, "x>y");
        assert_eq!(attributes[1].1, ">");
        assert!(matches!(&events[1], XmlEvent::Start { name: "d", .. }));
    }

    /// The word-at-a-time search against the value-at-a-time one, on
    /// pseudo-random tags made mostly of what decides it.
    #[test]
    fn tag_ends_agree_with_the_search_by_values() {
        let pieces = [
            "\"",
            "\"",
            "'",
            ">",
            "=",
            "/",
            " ",
            "a",
            "\u{b}",
            "\u{1f}",
            "\u{3000}",
            "&",
            "\u{a2}",
            "\u{1f600}",
            "abcdefgh",
            "=\"value\"",
            "x:name",
        ];
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut quoted = 0;
        for _ in 0..200_000 {
            let mut text = String::from("<");
            state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            for _ in 0..(state >> 33) % 24 {
                state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
                text.push_str(pieces[(state >> 40) as usize % pieces.len()]);
            }
            let first = text.bytes().position(|byte| byte == b'>');
            assert_eq!(find_byte(&text, b'>'), first, "{text}");
            let expected = first.and_then(|first| tag_end_past_quotes(&text, first));
            assert_eq!(tag_end(&text), expected, "{text}");
            quoted += usize::from(expected != first);
            let space = text.find(char::is_whitespace).unwrap_or(text.len());
            assert_eq!(name_end(&text), space, "{text}");
        }
        assert!(quoted > 1000);
    }

    #[test]
    fn reads_tags_text_and_entities() {
        let events: Vec<XmlEvent<'_>> = XmlReader::new(
            r#"<?xml version="1.0"?><a x="1" y='&lt;'><b/>hi &amp; bye<!-- c --></a>"#,
        )
        .collect();
        assert_eq!(events.len(), 4);
        assert!(
            matches!(&events[0], XmlEvent::Start { name: "a", attributes, self_closing: false } if attributes[1].1 == "<")
        );
        assert!(matches!(
            &events[1],
            XmlEvent::Start {
                name: "b",
                self_closing: true,
                ..
            }
        ));
        assert_eq!(
            events[2],
            XmlEvent::Text(Cow::Owned("hi & bye".to_string()))
        );
        assert_eq!(events[3], XmlEvent::End { name: "a" });
    }

    #[test]
    fn unterminated_cdata_is_text_to_the_end() {
        let mut reader = XmlReader::new("<a><![CDATA[cut");
        assert!(matches!(
            reader.next(),
            Some(XmlEvent::Start { name: "a", .. })
        ));
        assert_eq!(reader.next(), Some(XmlEvent::Text(Cow::Borrowed("cut"))));
        assert_eq!(reader.next(), None);
        assert_eq!(reader.position(), reader.text().len());
    }

    #[test]
    fn unterminated_tag_ends_the_events() {
        for text in ["<a>x<", "<a>x<b", "<a>x<b\u{e9}", "<a>x</b", "<"] {
            let events: Vec<XmlEvent<'_>> = XmlReader::new(text).collect();
            let tags_after_text = events.len().saturating_sub(2);
            assert_eq!(tags_after_text, 0, "{text:?}: {events:?}");
        }
    }
}
