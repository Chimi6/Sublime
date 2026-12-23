//! The content lines vCard and iCalendar share: folded physical lines,
//! `group.NAME;PARAM=value:value`, backslash escapes in text, RFC 6868's
//! caret escapes in parameters, and quoted-printable.

use std::borrow::Cow;

use crate::io::cjk;
use crate::value::note_once;

/// The octets a written line is folded at (RFC 6350 and RFC 5545).
const FOLD: usize = 75;

/// Parameters in order, each name once with its values.
pub type Params = Vec<(String, Vec<String>)>;

/// One content line, its parts still bytes of an unknown charset.
#[derive(Debug, PartialEq, Eq)]
pub struct Line<'a> {
    pub group: &'a [u8],
    pub name: &'a [u8],
    /// Each `;` part after the name, as written.
    pub params: Vec<&'a [u8]>,
    pub value: &'a [u8],
}

/// Splits a logical line; `None` when it has no `:` or no name.
pub fn split(line: &[u8]) -> Option<Line<'_>> {
    let colon = colon(line)?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = split_unquoted(head, b';').into_iter();
    let first = parts.next()?;
    let (group, name) = match first.iter().rposition(|byte| *byte == b'.') {
        Some(dot) => (&first[..dot], &first[dot + 1..]),
        None => (&first[..0], first),
    };
    let token = |text: &[u8]| {
        text.iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    if name.is_empty() || !token(name) || !token(group) {
        return None;
    }
    Some(Line {
        group,
        name,
        params: parts.collect(),
        value,
    })
}

/// The `:` that ends the name and parameters: the first outside quotes.
pub fn colon(line: &[u8]) -> Option<usize> {
    let mut quoted = false;
    line.iter().position(|byte| {
        quoted ^= *byte == b'"';
        *byte == b':' && !quoted
    })
}

/// `text` split at each `separator` outside double quotes.
pub fn split_unquoted(text: &[u8], separator: u8) -> Vec<&[u8]> {
    let mut quoted = false;
    text.split(|byte| {
        quoted ^= *byte == b'"';
        *byte == separator && !quoted
    })
    .collect()
}

/// Adds `values` to the parameter `name`, or adds the parameter.
pub fn add_param(params: &mut Params, name: &str, values: impl IntoIterator<Item = String>) {
    match params.iter_mut().find(|(existing, _)| existing == name) {
        Some((_, existing)) => existing.extend(values),
        None => params.push((name.to_string(), values.into_iter().collect())),
    }
}

/// The first value of the parameter `name`.
pub fn param<'a>(params: &'a Params, name: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(existing, _)| existing == name)
        .and_then(|(_, values)| values.first())
        .map(String::as_str)
}

/// A parameter's value without its quotes, RFC 6868's escapes read.
pub fn param_value(text: &str) -> String {
    let text = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let escaped = match (character, characters.peek()) {
            ('^', Some('n')) => '\n',
            ('^', Some('^')) => '^',
            ('^', Some('\'')) => '"',
            _ => {
                out.push(character);
                continue;
            }
        };
        characters.next();
        out.push(escaped);
    }
    out
}

/// Appends `;NAME=a,b` for each parameter, quoting what needs it.
pub fn push_params(out: &mut String, params: &Params) {
    for (name, values) in params {
        out.push(';');
        out.push_str(name);
        out.push('=');
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            push_param_value(out, value);
        }
    }
}

pub fn push_param_value(out: &mut String, value: &str) {
    let quoted = value.contains([':', ';', ',']);
    if quoted {
        out.push('"');
    }
    for character in value.chars() {
        match character {
            '\n' => out.push_str("^n"),
            '^' => out.push_str("^^"),
            '"' => out.push_str("^'"),
            '\r' => {}
            control if control.is_control() && control != '\t' => {}
            other => out.push(other),
        }
    }
    if quoted {
        out.push('"');
    }
}

/// Each `;` part of a line's head as a parameter, its name in capitals. A
/// part with no `=` (vCard 2.1) is a type, an encoding or a kind of value
/// by its word.
pub fn read_params(parts: &[&[u8]]) -> Params {
    let mut params = Params::new();
    for part in parts {
        let part = String::from_utf8_lossy(part);
        if part.is_empty() {
            continue;
        }
        let Some((name, values)) = part.split_once('=') else {
            let name = match part.to_ascii_uppercase().as_str() {
                "QUOTED-PRINTABLE" | "BASE64" | "8BIT" | "7BIT" => "ENCODING",
                "INLINE" | "URL" | "CONTENT-ID" | "CID" => "VALUE",
                _ => "TYPE",
            };
            add_param(&mut params, name, [part.into_owned()]);
            continue;
        };
        let name = name.trim().to_ascii_uppercase();
        let values = split_unquoted(values.as_bytes(), b',')
            .into_iter()
            .map(|value| param_value(&String::from_utf8_lossy(value)));
        // A quoted list of types is a list all the same.
        if name == "TYPE" {
            let types: Vec<String> = values
                .flat_map(|value| value.split(',').map(str::to_string).collect::<Vec<_>>())
                .collect();
            add_param(&mut params, &name, types);
        } else {
            add_param(&mut params, &name, values);
        }
    }
    params
}

/// A file as ASCII-compatible bytes: UTF-16 by its byte-order mark becomes
/// UTF-8, and a UTF-8 mark is dropped.
pub fn unicode(bytes: &[u8]) -> Cow<'_, [u8]> {
    for (mark, big) in [([0xFE, 0xFF], true), ([0xFF, 0xFE], false)] {
        if let Some(rest) = bytes.strip_prefix(&mark) {
            let units = rest.chunks_exact(2).map(|pair| {
                let pair = [pair[0], pair[1]];
                match big {
                    true => u16::from_be_bytes(pair),
                    false => u16::from_le_bytes(pair),
                }
            });
            let text: String = char::decode_utf16(units)
                .map(|unit| unit.unwrap_or('\u{FFFD}'))
                .collect();
            return Cow::Owned(text.into_bytes());
        }
    }
    Cow::Borrowed(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes))
}

/// Windows-1252's characters at 0x80 to 0x9F.
const WINDOWS_1252: &str = "\u{20AC}\u{81}\u{201A}\u{192}\u{201E}\u{2026}\u{2020}\u{2021}\u{2C6}\u{2030}\u{160}\u{2039}\u{152}\u{8D}\u{17D}\u{8F}\u{90}\u{2018}\u{2019}\u{201C}\u{201D}\u{2022}\u{2013}\u{2014}\u{2DC}\u{2122}\u{161}\u{203A}\u{153}\u{9D}\u{17E}\u{178}";

fn windows_1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| match byte {
            0x80..=0x9F => WINDOWS_1252
                .chars()
                .nth(usize::from(byte - 0x80))
                .unwrap_or('\u{FFFD}'),
            other => char::from(*other),
        })
        .collect()
}

/// A value's bytes as text: by its declared charset, else UTF-8, else
/// Japanese where it reads as that, else Windows-1252.
pub fn decode(bytes: &[u8], charset: Option<&str>, notes: &mut Vec<String>) -> String {
    let named = charset.map(|name| name.trim().to_ascii_lowercase());
    match named.as_deref() {
        None | Some("utf-8" | "utf8" | "us-ascii" | "ascii") => {
            if let Ok(text) = std::str::from_utf8(bytes) {
                return text.to_string();
            }
            note_once(
                notes,
                "bytes that were not UTF-8 were read as Japanese or Windows-1252",
            );
            match cjk::sniff(bytes) {
                Some(encoding) => encoding.decode(bytes),
                None => windows_1252(bytes),
            }
        }
        Some("iso-8859-1" | "latin1" | "windows-1252" | "cp1252") => windows_1252(bytes),
        Some(name) => match cjk::Encoding::named(name) {
            Some(encoding) => encoding.decode(bytes),
            None => {
                note_once(
                    notes,
                    &format!("the charset {name} is unknown; read as UTF-8"),
                );
                String::from_utf8_lossy(bytes).into_owned()
            }
        },
    }
}

/// A text value's escapes read: `\n`, `\,`, `\;`, `\\`. Any other
/// backslash is kept as it is.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let escaped = match (character, characters.peek()) {
            ('\\', Some('n' | 'N')) => '\n',
            ('\\', Some(&next @ (',' | ';' | '\\'))) => next,
            _ => {
                out.push(character);
                continue;
            }
        };
        characters.next();
        out.push(escaped);
    }
    out
}

/// Appends `text` with its backslashes, line breaks, commas and
/// semicolons escaped.
pub fn push_escaped(out: &mut String, text: &str) {
    for character in text.chars() {
        match character {
            '\\' | ',' | ';' => {
                out.push('\\');
                out.push(character);
            }
            '\n' => out.push_str("\\n"),
            '\r' => {}
            other => out.push(other),
        }
    }
}

/// `text` split at each `separator` with no backslash before it; the
/// pieces keep their escapes.
pub fn split_escaped(text: &str, separator: char) -> Vec<&str> {
    let mut escaped = false;
    text.split(|character| {
        let splits = character == separator && !escaped;
        escaped = character == '\\' && !escaped;
        splits
    })
    .collect()
}

/// Appends `line` folded at 75 octets, never inside a character, and its
/// CRLF.
pub fn push_folded(out: &mut String, line: &str) {
    let mut room = FOLD;
    for character in line.chars() {
        if character.len_utf8() > room {
            out.push_str("\r\n ");
            room = FOLD - 1;
        }
        room -= character.len_utf8();
        out.push(character);
    }
    out.push_str("\r\n");
}

/// Quoted-printable decoded; a stray `=` is kept.
pub fn decode_quoted_printable(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let digit = |offset: usize| {
            text.get(at + offset)
                .and_then(|byte| char::from(*byte).to_digit(16))
        };
        match (text[at], digit(1), digit(2)) {
            (b'=', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, _, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

/// Appends `text` as quoted-printable with soft line breaks, line breaks
/// as `=0D=0A`, and the last CRLF. `used` is what the line already holds.
pub fn push_quoted_printable(out: &mut String, text: &str, used: usize) {
    let mut room = FOLD.saturating_sub(used).max(4);
    let mut piece = String::new();
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        piece.clear();
        let trailing = index + 1 == bytes.len();
        match *byte {
            b'\n' => piece.push_str("=0D=0A"),
            b'\r' => continue,
            b' ' | b'\t' if !trailing => piece.push(char::from(*byte)),
            0x21..=0x7E if *byte != b'=' => piece.push(char::from(*byte)),
            other => piece.push_str(&format!("={other:02X}")),
        }
        if piece.len() + 1 > room {
            out.push_str("=\r\n");
            room = FOLD;
        }
        room = room.saturating_sub(piece.len());
        out.push_str(&piece);
    }
    out.push_str("\r\n");
}

/// The physical lines of a file, their line ends (CRLF, LF or CR) off.
pub struct Lines<'a> {
    bytes: &'a [u8],
    /// The number of the line last taken, from 1.
    pub number: u64,
}

impl<'a> Lines<'a> {
    pub fn new(bytes: &'a [u8]) -> Lines<'a> {
        Lines { bytes, number: 0 }
    }

    fn cut(&self) -> Option<(&'a [u8], &'a [u8])> {
        if self.bytes.is_empty() {
            return None;
        }
        let end = self
            .bytes
            .iter()
            .position(|byte| matches!(byte, b'\r' | b'\n'));
        let Some(end) = end else {
            return Some((self.bytes, &self.bytes[self.bytes.len()..]));
        };
        let skip = if self.bytes[end..].starts_with(b"\r\n") {
            2
        } else {
            1
        };
        Some((&self.bytes[..end], &self.bytes[end + skip..]))
    }

    pub fn peek(&self) -> Option<&'a [u8]> {
        self.cut().map(|(line, _)| line)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&'a [u8]> {
        let (line, rest) = self.cut()?;
        self.bytes = rest;
        self.number += 1;
        Some(line)
    }

    /// The next logical line into `out`: a line and the lines folded onto
    /// it (those that start with a space or tab, that character dropped,
    /// or kept when `keep_space`), or, when its head says quoted-printable,
    /// a line and those its soft breaks carry on to. Returns the number of
    /// its first line.
    pub fn logical(&mut self, out: &mut Vec<u8>, keep_space: bool) -> Option<u64> {
        out.clear();
        out.extend_from_slice(self.next()?);
        let number = self.number;
        if !says_quoted_printable(out) {
            while let Some(line) = self.peek() {
                if !matches!(line.first(), Some(b' ' | b'\t')) {
                    break;
                }
                out.extend_from_slice(&line[usize::from(!keep_space)..]);
                self.next();
            }
        }
        if says_quoted_printable(out) {
            while out.last() == Some(&b'=') {
                out.pop();
                let Some(line) = self.next() else {
                    break;
                };
                out.extend_from_slice(line);
            }
        }
        Some(number)
    }
}

/// Whether a line's name and parameters declare quoted-printable.
fn says_quoted_printable(line: &[u8]) -> bool {
    let Some(colon) = colon(line) else {
        return false;
    };
    line[..colon]
        .windows(16)
        .any(|window| window.eq_ignore_ascii_case(b"QUOTED-PRINTABLE"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_unfold_split_and_fold_back() {
        let mut lines = Lines::new(b"item1.TEL;TYPE=\"a:b\",c:12\r\n 34\nNEXT:x");
        let mut out = Vec::new();
        assert_eq!(lines.logical(&mut out, false), Some(1));
        let line = split(&out).unwrap();
        assert_eq!(line.group, b"item1");
        assert_eq!(line.name, b"TEL");
        assert_eq!(line.params, vec![b"TYPE=\"a:b\",c"]);
        assert_eq!(line.value, b"1234");
        assert_eq!(lines.logical(&mut out, false), Some(3));
        let long = "é".repeat(80);
        let mut folded = String::new();
        push_folded(&mut folded, &long);
        assert!(folded.lines().all(|line| line.len() <= 75), "{folded}");
        let mut lines = Lines::new(folded.as_bytes());
        lines.logical(&mut out, false);
        assert_eq!(out, long.as_bytes());
    }

    #[test]
    fn escapes_and_quoted_printable_round_trip() {
        let text = "a,b;c\\d\ne\\x = é ";
        let mut escaped = String::new();
        push_escaped(&mut escaped, text);
        assert_eq!(unescape(&escaped), text);
        let mut packed = String::new();
        push_quoted_printable(&mut packed, &text.repeat(9), 10);
        assert!(packed.lines().all(|line| line.len() <= 76), "{packed}");
        let joined = packed.trim_end().replace("=\r\n", "");
        let back = String::from_utf8(decode_quoted_printable(joined.as_bytes())).unwrap();
        assert_eq!(back.replace("\r\n", "\n"), text.repeat(9));
    }
}
