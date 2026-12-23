//! The content lines vCard and iCalendar share: folded physical lines,
//! `group.NAME;PARAM=value:value`, backslash escapes in text, RFC 6868's
//! caret escapes in parameters, and quoted-printable. Both formats are read
//! into the value tree, and written from it, by the one reader and writer
//! here; a `Dialect` holds what differs.

use std::borrow::Cow;

use crate::io::cjk;
use crate::io::words::{add, capitals, owned, put, same, trim};
use crate::limits::Depth;
use crate::value::{Data, Span, Tree, note_once};

#[inline(never)]
fn note(notes: &mut Vec<String>, note: &str) {
    note_once(notes, note);
}

/// The octets a written line is folded at (RFC 6350 and RFC 5545).
const FOLD: usize = 75;

/// The most parameters read of one line, each looked for among the others.
const PARAMETERS: usize = 256;

/// Parameters in order, each name once with its values.
type Params = Vec<(String, Vec<String>)>;

/// One content line, its parts still bytes of an unknown charset.
#[derive(Debug, PartialEq, Eq)]
struct Line<'a> {
    group: &'a [u8],
    name: &'a [u8],
    /// Each `;` part after the name, as written.
    params: Vec<&'a [u8]>,
    value: &'a [u8],
}

/// Splits a logical line; `None` when it has no `:` or no name.
fn split(line: &[u8]) -> Option<Line<'_>> {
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
fn colon(line: &[u8]) -> Option<usize> {
    let mut quoted = false;
    line.iter().position(|byte| {
        quoted ^= *byte == b'"';
        *byte == b':' && !quoted
    })
}

/// `text` split at each `separator` outside double quotes.
fn split_unquoted(text: &[u8], separator: u8) -> Vec<&[u8]> {
    let mut quoted = false;
    text.split(|byte| {
        quoted ^= *byte == b'"';
        *byte == separator && !quoted
    })
    .collect()
}

/// A parameter's value without its quotes, RFC 6868's escapes read.
#[inline(never)]
fn param_value(text: &str) -> String {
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
                put(&mut out, character);
                continue;
            }
        };
        characters.next();
        put(&mut out, escaped);
    }
    out
}

/// Appends a parameter's value, quoted when it needs it.
pub fn push_param_value(out: &mut String, value: &str) {
    // Only the first three must be; readers trim a bare value's spaces.
    let quoted = value.contains([':', ';', ',', ' ', '=']);
    if quoted {
        put(out, '"');
    }
    for character in value.chars() {
        match character {
            '\n' => add(out, "^n"),
            '^' => add(out, "^^"),
            '"' => add(out, "^'"),
            '\r' => {}
            control if control.is_control() && control != '\t' => {}
            other => put(out, other),
        }
    }
    if quoted {
        put(out, '"');
    }
}

/// Each `;` part of a line's head as a parameter, its name in capitals. A
/// part with no `=` (vCard 2.1) is a type, an encoding or a kind of value
/// by its word.
#[inline(never)]
fn read_params(parts: &[&[u8]], notes: &mut Vec<String>) -> Params {
    let mut params = Params::new();
    for part in parts {
        let part = decode(part, None, notes);
        if part.is_empty() {
            continue;
        }
        let bare;
        let (name, values) = match part.split_once('=') {
            Some((name, values)) => {
                bare = capitals(name.as_bytes());
                (bare.as_str(), values)
            }
            None => {
                bare = capitals(part.as_bytes());
                let name = match bare.as_str() {
                    "QUOTED-PRINTABLE" | "BASE64" | "8BIT" | "7BIT" => "ENCODING",
                    "INLINE" | "URL" | "CONTENT-ID" | "CID" => "VALUE",
                    _ => "TYPE",
                };
                (name, part.as_str())
            }
        };
        let at = match params.iter().position(|(existing, _)| existing == name) {
            Some(at) => at,
            None if params.len() == PARAMETERS => {
                note(notes, "parameters past a line's 256th were dropped");
                continue;
            }
            None => {
                params.push((owned(name), Vec::new()));
                params.len() - 1
            }
        };
        let mut quoted = false;
        for value in values.split(|character| {
            quoted ^= character == '"';
            character == ',' && !quoted
        }) {
            let value = param_value(value);
            if name != "TYPE" {
                params[at].1.push(value);
                continue;
            }
            // A quoted list of types is a list all the same.
            for kind in value.split(',') {
                params[at].1.push(owned(kind));
            }
        }
    }
    params
}

/// A file as ASCII-compatible bytes: UTF-16 by its byte-order mark becomes
/// UTF-8, and a UTF-8 mark is dropped.
fn unicode(bytes: &[u8]) -> Cow<'_, [u8]> {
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
#[inline(never)]
fn decode(bytes: &[u8], charset: Option<&str>, notes: &mut Vec<String>) -> String {
    let named = charset.map(|name| name.trim().to_ascii_lowercase());
    match named.as_deref() {
        None | Some("utf-8" | "utf8" | "us-ascii" | "ascii") => {
            if let Ok(text) = std::str::from_utf8(bytes) {
                return text.to_string();
            }
            note(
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
                note(
                    notes,
                    &format!("the charset {name} is unknown; read as UTF-8"),
                );
                String::from_utf8_lossy(bytes).into_owned()
            }
        },
    }
}

/// The characters a backslash escapes in text, and in 2.1's. The colon and
/// the quote need none, but address books write it.
const ESCAPES: &str = ",;\\nN:\"";
const OLD_ESCAPES: &str = ";";

/// Appends `text` with a backslash before one of `escapes` read (`\n` is a
/// line break). Any other backslash is kept as it is.
fn push_unescaped(out: &mut String, text: &str, escapes: &str) {
    let mut escaped = false;
    for character in text.chars() {
        if escaped {
            escaped = false;
            if escapes.contains(character) {
                put(
                    out,
                    match character {
                        'n' | 'N' => '\n',
                        other => other,
                    },
                );
                continue;
            }
            put(out, '\\');
        }
        if character == '\\' {
            escaped = true;
        } else {
            put(out, character);
        }
    }
    if escaped {
        put(out, '\\');
    }
}

/// Appends `text` with its backslashes, line breaks, commas and
/// semicolons escaped.
#[inline(never)]
pub fn push_escaped(out: &mut String, text: &str) {
    let mut returned = false;
    for character in text.chars() {
        match character {
            '\\' | ',' | ';' => {
                put(out, '\\');
                put(out, character);
            }
            // CRLF is one line break, and so is a CR alone.
            '\n' if returned => {}
            '\n' | '\r' => add(out, "\\n"),
            other => put(out, other),
        }
        returned = character == '\r';
    }
}

/// `text` split at each `separator` with no backslash before it; the
/// pieces keep their escapes.
#[inline(never)]
fn split_escaped(text: &str, separator: char) -> Vec<&str> {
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
#[inline(never)]
fn push_folded(out: &mut String, line: &str) {
    let mut room = FOLD;
    for character in line.chars() {
        if character.len_utf8() > room {
            add(out, "\r\n ");
            room = FOLD - 1;
        }
        room -= character.len_utf8();
        put(out, character);
    }
    add(out, "\r\n");
}

/// Quoted-printable decoded; a stray `=` is kept.
#[inline(never)]
fn decode_quoted_printable(text: &[u8]) -> Vec<u8> {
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
fn push_quoted_printable(out: &mut String, text: &str, used: usize) {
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
            add(out, "=\r\n");
            room = FOLD;
        }
        room = room.saturating_sub(piece.len());
        add(out, &piece);
    }
    add(out, "\r\n");
}

/// The physical lines of a file, their line ends (CRLF, LF or CR) off.
struct Lines<'a> {
    bytes: &'a [u8],
    /// The number of the line last taken, from 1.
    number: u64,
}

impl<'a> Lines<'a> {
    fn new(bytes: &'a [u8]) -> Lines<'a> {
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

    fn peek(&self) -> Option<&'a [u8]> {
        self.cut().map(|(line, _)| line)
    }

    fn next(&mut self) -> Option<&'a [u8]> {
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
    fn logical(&mut self, out: &mut Vec<u8>, keep_space: bool) -> Option<u64> {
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

/// How a property's value is put together.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `;` components (`ORG`).
    Structured,
    /// `;` components, each `,` values (`N`, `ADR`).
    Lists,
    /// `,` values (`NICKNAME`, `CATEGORIES`).
    List,
    Text,
    /// Kept as written.
    Raw,
}

/// What differs between the formats.
pub struct Dialect {
    /// The outermost component.
    pub root: &'static str,
    /// Cards, which name a version and nest in `AGENT` only; else
    /// components, which nest.
    pub cards: bool,
    /// The properties that are not kept as written.
    pub shapes: &'static [(&'static str, Shape)],
}

/// The tree's member names, at the start of its text.
const KEYS: &str = "groupnameparamsvaluepropertiescomponentsversion";
const GROUP: Span = Span { start: 0, end: 5 };
const NAME: Span = Span { start: 5, end: 9 };
const PARAMS: Span = Span { start: 9, end: 15 };
const VALUE: Span = Span { start: 15, end: 20 };
const PROPERTIES: Span = Span { start: 20, end: 30 };
const COMPONENTS: Span = Span { start: 30, end: 40 };
const COMPONENT: Span = Span { start: 30, end: 39 };
const VERSION: Span = Span { start: 40, end: 47 };
const NO_KEY: Span = Span { start: 0, end: 0 };

/// Why a file cannot be read, and on which line.
#[derive(Debug)]
pub struct LineError {
    pub line: u64,
    pub message: Cow<'static, str>,
}

pub struct Parsed {
    /// An array of the outermost components, as `DOCS/formats/vcf.md` and
    /// `ics.md` lay out their JSON.
    pub tree: Tree,
    /// What was not kept, each said once.
    pub notes: Vec<String>,
}

/// A component whose `END` has not come.
struct Open {
    name: String,
    /// The line it began on.
    line: u64,
    node: u32,
    properties: u32,
    /// Its version and components, once it has any.
    version: Option<u32>,
    components: Option<u32>,
    /// A 2.1 card.
    old: bool,
}

struct Reader {
    tree: Tree,
    notes: Vec<String>,
}

/// Reads every card or component of a file into a tree.
pub fn parse(bytes: &[u8], dialect: &Dialect) -> Result<Parsed, LineError> {
    let text = unicode(bytes);
    let mut lines = Lines::new(&text);
    let mut buffer = Vec::new();
    let mut reader = Reader {
        tree: Tree::new(),
        notes: Vec::new(),
    };
    add(&mut reader.tree.text, KEYS);
    let root = reader.tree.push_array(NO_KEY);
    reader.tree.root = root;
    let mut open: Vec<Open> = Vec::new();
    let mut depth = Depth::default();
    // A base64 value more lines may follow (2.1 writers do not indent).
    let mut base64: Option<u32> = None;
    loop {
        // 2.1 folds at a space and keeps it.
        let keep_space = base64.is_none() && open.last().is_some_and(|open| open.old);
        let Some(number) = lines.logical(&mut buffer, keep_space) else {
            break;
        };
        let failure = |message: Cow<'static, str>| LineError {
            line: number,
            message,
        };
        if buffer.trim_ascii().is_empty() {
            base64 = None;
            continue;
        }
        // The text's spans are 32 bits, and decoding can triple a line.
        if reader.tree.text.len() as u64 + buffer.len() as u64 * 3 > u64::from(u32::MAX) {
            return Err(failure("expands past the 4 GiB limit".into()));
        }
        let Some(line) = split(&buffer) else {
            match base64 {
                Some(value) if colon(&buffer).is_none() => reader.extend(value, &buffer),
                _ => note(
                    &mut reader.notes,
                    "lines that are not properties were dropped",
                ),
            }
            continue;
        };
        base64 = None;
        let name = capitals(line.name);
        let begins = name == "BEGIN";
        if begins || name == "END" {
            let kind = capitals(line.value);
            if dialect.cards && kind != dialect.root {
                note(
                    &mut reader.notes,
                    "lines that are not properties were dropped",
                );
                continue;
            }
            if begins {
                if open.is_empty() && kind != dialect.root {
                    note(
                        &mut reader.notes,
                        "components outside a calendar were kept as they are",
                    );
                }
                depth
                    .enter()
                    .map_err(|error| failure(error.message().into()))?;
                open.push(reader.begin(kind, number, dialect));
                continue;
            }
            let Some(ended) = open.pop() else {
                return Err(failure(format!("END:{kind} with nothing to end").into()));
            };
            if ended.name != kind {
                let message = format!("END:{kind} where {} was to end", ended.name);
                return Err(failure(message.into()));
            }
            depth.leave();
            match open.last_mut() {
                None => reader.tree.append(root, ended.node),
                Some(parent) if dialect.cards => reader.place_agent(parent, &ended),
                Some(parent) => {
                    let components = match parent.components {
                        Some(components) => components,
                        None => {
                            let components = reader.tree.push_array(COMPONENTS);
                            reader.tree.append(parent.node, components);
                            parent.components = Some(components);
                            components
                        }
                    };
                    reader.tree.append(components, ended.node);
                }
            }
            continue;
        }
        let Some(inside) = open.last_mut() else {
            note(
                &mut reader.notes,
                "lines outside any card or component were dropped",
            );
            continue;
        };
        if let (Some(version), "VERSION") = (inside.version, name.as_str()) {
            let text = String::from_utf8_lossy(line.value);
            let text = trim(&text);
            inside.old = text == "2.1";
            let text = reader.tree.intern(text);
            reader.tree.nodes[version as usize].data = Data::Text(text);
            continue;
        }
        base64 = reader.property(&line, &name, inside, dialect);
    }
    if let Some(open) = open.first() {
        return Err(LineError {
            line: open.line,
            message: format!("the file ends inside this {} (no END)", open.name).into(),
        });
    }
    if reader.tree.children(root).next().is_none() {
        return Err(LineError {
            line: 1,
            message: format!("no BEGIN:{}: not a file of this format", dialect.root).into(),
        });
    }
    Ok(Parsed {
        tree: reader.tree,
        notes: reader.notes,
    })
}

impl Reader {
    #[inline(never)]
    fn text(&mut self, parent: u32, key: Span, text: &str) -> u32 {
        let span = self.tree.intern(text);
        let node = self.tree.push(key, Data::Text(span));
        self.tree.append(parent, node);
        node
    }

    #[inline(never)]
    fn array(&mut self, parent: u32, key: Span) -> u32 {
        let node = self.tree.push_array(key);
        self.tree.append(parent, node);
        node
    }

    fn begin(&mut self, name: String, line: u64, dialect: &Dialect) -> Open {
        let node = self.tree.push_table(NO_KEY);
        let version = match dialect.cards {
            true => Some(self.text(node, VERSION, "")),
            false => {
                self.text(node, COMPONENT, &name);
                None
            }
        };
        Open {
            name,
            line,
            node,
            properties: self.array(node, PROPERTIES),
            version,
            components: None,
            old: false,
        }
    }

    /// Adds a line of base64 to `value`, the last text of the tree.
    fn extend(&mut self, value: u32, line: &[u8]) {
        for byte in line {
            if !byte.is_ascii_whitespace() {
                put(&mut self.tree.text, char::from(*byte));
            }
        }
        let end = self.tree.text.len() as u32;
        if let Data::Text(span) = &mut self.tree.nodes[value as usize].data {
            span.end = end;
        }
    }

    /// A card that ended inside another is the value of the `AGENT` before
    /// it.
    fn place_agent(&mut self, parent: &Open, card: &Open) {
        let last = match self.tree.data(parent.properties) {
            Data::Array(children) if children.last != crate::value::NONE => {
                property(&self.tree, children.last)
            }
            _ => None,
        };
        match last {
            Some(agent)
                if agent.name == "AGENT"
                    && matches!(self.tree.data(agent.value), Data::Text(span) if span.start == span.end) =>
            {
                let value = agent.value as usize;
                self.tree.nodes[value].data = self.tree.data(card.node);
            }
            _ => note(&mut self.notes, "a card inside a card was dropped"),
        }
    }

    /// Adds a line as a property; its value's node when that is base64.
    fn property(
        &mut self,
        line: &Line<'_>,
        name: &str,
        inside: &Open,
        dialect: &Dialect,
    ) -> Option<u32> {
        let node = self.tree.push_table(NO_KEY);
        self.tree.append(inside.properties, node);
        if !line.group.is_empty() {
            self.text(node, GROUP, &String::from_utf8_lossy(line.group));
        }
        self.text(node, NAME, name);
        let mut params = read_params(&line.params, &mut self.notes);
        let quoted_printable =
            param(&params, "ENCODING").is_some_and(|encoding| same(encoding, "quoted-printable"));
        let base64 = param(&params, "ENCODING").is_some_and(is_base64);
        let uri = param(&params, "VALUE").is_some_and(is_uri);
        let decoded;
        let mut bytes = line.value;
        if quoted_printable {
            decoded = decode_quoted_printable(line.value);
            bytes = &decoded;
        }
        let mut text = decode(bytes, param(&params, "CHARSET"), &mut self.notes);
        if quoted_printable {
            text = text.replace("\r\n", "\n");
        }
        if base64 {
            text.retain(|character| !character.is_ascii_whitespace());
        }
        params.retain(|(name, _)| name != "CHARSET" && !(quoted_printable && name == "ENCODING"));
        if !params.is_empty() {
            let table = self.tree.push_table(PARAMS);
            self.tree.append(node, table);
            for (name, values) in &params {
                if let [value] = values.as_slice() {
                    let name = self.tree.intern(name);
                    self.text(table, name, value);
                    continue;
                }
                let name = self.tree.intern(name);
                let array = self.array(table, name);
                for value in values {
                    self.text(array, NO_KEY, value);
                }
            }
        }
        let shape = shape_of(dialect, name, base64 || uri);
        // 2.1 escapes only the semicolon, and has no comma lists.
        let escapes = match (shape, inside.old) {
            (Shape::Raw, _) | (Shape::Text, true) => "",
            (_, true) => OLD_ESCAPES,
            _ => ESCAPES,
        };
        let separators: &[char] = match (shape, inside.old) {
            (Shape::Text | Shape::Raw, _) => &[],
            (Shape::Lists, false) => &[';', ','],
            (Shape::List, false) => &[','],
            _ => &[';'],
        };
        let value = self.value(node, VALUE, &text, separators, escapes);
        base64.then_some(value)
    }

    fn value(
        &mut self,
        parent: u32,
        key: Span,
        text: &str,
        separators: &[char],
        escapes: &str,
    ) -> u32 {
        if let Some((separator, rest)) = separators.split_first() {
            let pieces = split_escaped(text, *separator);
            // A component of one value is that value.
            if key == VALUE || pieces.len() > 1 {
                let array = self.array(parent, key);
                for piece in pieces {
                    self.value(array, NO_KEY, piece, rest, escapes);
                }
                return array;
            }
        }
        let start = self.tree.text.len() as u32;
        push_unescaped(&mut self.tree.text, text, escapes);
        let end = self.tree.text.len() as u32;
        let node = self.tree.push(key, Data::Text(Span { start, end }));
        self.tree.append(parent, node);
        node
    }
}

/// The first value of the parameter `name`.
#[inline(never)]
fn param<'a>(params: &'a Params, name: &str) -> Option<&'a str> {
    let (_, values) = params.iter().find(|(existing, _)| existing == name)?;
    values.first().map(String::as_str)
}

fn is_base64(encoding: &str) -> bool {
    same(encoding, "b") || same(encoding, "base64")
}

fn is_uri(kind: &str) -> bool {
    same(kind, "uri")
}

/// `raw`: the parameters say the value is base64 or a URI.
#[inline(never)]
fn shape_of(dialect: &Dialect, name: &str, raw: bool) -> Shape {
    let shape = dialect.shapes.iter().find(|(known, _)| *known == name);
    shape
        .filter(|_| !raw)
        .map_or(Shape::Raw, |(_, shape)| *shape)
}

/// A property of a tree `parse` made.
pub struct Property<'a> {
    pub group: &'a str,
    pub name: &'a str,
    /// The table of its parameters.
    pub params: Option<u32>,
    pub value: u32,
}

#[inline(never)]
pub fn property(tree: &Tree, node: u32) -> Option<Property<'_>> {
    let text = |key| {
        tree.find_member(node, key)
            .map_or("", |member| scalar(tree, member))
    };
    Some(Property {
        group: text("group"),
        name: text("name"),
        params: tree.find_member(node, "params"),
        value: tree.find_member(node, "value")?,
    })
}

/// The text of a node, empty for what is not text.
#[inline(never)]
pub fn scalar(tree: &Tree, node: u32) -> &str {
    match tree.data(node) {
        Data::Text(span) => tree.str(span),
        _ => "",
    }
}

/// A value on one line of text: what it lists joined by the first
/// separator, what that lists by the next.
#[inline(never)]
pub fn joined(tree: &Tree, node: u32, separators: &[&str]) -> String {
    let mut out = String::new();
    push_joined(&mut out, tree, node, separators);
    out
}

#[inline(never)]
fn push_joined(out: &mut String, tree: &Tree, node: u32, separators: &[&str]) {
    if !matches!(tree.data(node), Data::Array(_)) {
        add(out, scalar(tree, node));
        return;
    }
    let (separator, rest) = separators.split_first().unwrap_or((&",", &[]));
    for (index, item) in tree.children(node).enumerate() {
        if index > 0 {
            add(out, separator);
        }
        push_joined(out, tree, item, rest);
    }
}

/// Writes content lines: CRLF, folded at 75 octets; a 2.1 card's long or
/// non-ASCII values as quoted-printable UTF-8.
#[derive(Default)]
pub struct Writer {
    pub out: String,
    /// What could not be written as it was, each said once.
    pub notes: Vec<String>,
    line: String,
}

type Refusal = Cow<'static, str>;

/// Writes what `parse` read, or JSON of that layout: an array of cards or
/// components, or one. The error says what is not laid out so.
pub fn write(tree: &Tree, node: u32, dialect: &Dialect) -> Result<Writer, Refusal> {
    let mut writer = Writer::default();
    match tree.data(node) {
        Data::Array(_) => {
            for item in tree.children(node) {
                writer.component(tree, item, dialect)?;
            }
        }
        _ => writer.component(tree, node, dialect)?,
    }
    Ok(writer)
}

/// A scalar as the text it stands for.
#[inline(never)]
fn text_of(tree: &Tree, node: u32) -> Result<Cow<'_, str>, Refusal> {
    Ok(match tree.data(node) {
        Data::Text(span) => tree.str(span).into(),
        Data::Null => "".into(),
        Data::Integer(_) | Data::Float(_) | Data::Number(_) | Data::Bool(_) => {
            crate::io::json::from_tree::compact_text(tree, node).into()
        }
        _ => return Err("a value that should be text is not".into()),
    })
}

#[inline(never)]
fn member(tree: &Tree, node: u32, name: &str) -> Result<u32, Refusal> {
    tree.find_member(node, name)
        .ok_or_else(|| format!("an object has no \"{name}\"").into())
}

/// The array member `name`, `None` when it is left out.
fn array(tree: &Tree, node: u32, name: &str) -> Result<Option<u32>, Refusal> {
    let array = tree.find_member(node, name);
    if array.is_some_and(|array| !matches!(tree.data(array), Data::Array(_))) {
        return Err(format!("\"{name}\" is not an array").into());
    }
    Ok(array)
}

/// A property's, parameter's or group's name: letters, digits, `-` and
/// `_`, which no line can be broken with.
#[inline(never)]
fn token(text: &str) -> Result<&str, Refusal> {
    let fine = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    if text.is_empty() || !text.bytes().all(fine) {
        let shown: String = text.chars().take(40).collect();
        return Err(format!("'{shown}' cannot name a property").into());
    }
    Ok(text)
}

impl Writer {
    /// A line that is not text: `BEGIN:VCARD`.
    #[inline(never)]
    pub fn plain(&mut self, line: &str) {
        push_folded(&mut self.out, line);
    }

    /// A property with a text value; `head` is its name and parameters.
    #[inline(never)]
    pub fn text(&mut self, head: &str, value: &str) {
        self.line.clear();
        add(&mut self.line, head);
        put(&mut self.line, ':');
        push_escaped(&mut self.line, value);
        push_folded(&mut self.out, &self.line);
    }

    /// A property with its value as written. A line break in it would end
    /// the line, and is removed.
    #[inline(never)]
    pub fn raw(&mut self, head: &str, value: &str) {
        self.line.clear();
        add(&mut self.line, head);
        put(&mut self.line, ':');
        add(&mut self.line, value);
        self.end_line();
    }

    fn end_line(&mut self) {
        if self.line.contains(['\n', '\r']) {
            self.line
                .retain(|character| !matches!(character, '\n' | '\r'));
            note(
                &mut self.notes,
                "line breaks in values that cannot hold them were removed",
            );
        }
        push_folded(&mut self.out, &self.line);
    }

    /// Components nest only as deep as the readers of trees allow.
    fn component(&mut self, tree: &Tree, node: u32, dialect: &Dialect) -> Result<(), Refusal> {
        let mut old = false;
        let mut name = owned(dialect.root);
        if !dialect.cards {
            let component = text_of(tree, member(tree, node, "component")?)?;
            name = capitals(token(&component)?.as_bytes());
        } else if tree.find_member(node, "properties").is_none() {
            return Err("a card has no \"properties\"".into());
        }
        self.plain(&format!("BEGIN:{name}"));
        if dialect.cards {
            let version = match tree.find_member(node, "version") {
                Some(version) => text_of(tree, version)?,
                None => "".into(),
            };
            old = version == "2.1";
            // The version every address book reads.
            let version = if version.is_empty() { "3.0" } else { &version };
            self.raw("VERSION", version);
        }
        if let Some(properties) = array(tree, node, "properties")? {
            for item in tree.children(properties) {
                self.property(tree, item, old, dialect)?;
            }
        }
        if !dialect.cards {
            if let Some(components) = array(tree, node, "components")? {
                for item in tree.children(components) {
                    self.component(tree, item, dialect)?;
                }
            }
        }
        self.plain(&format!("END:{name}"));
        Ok(())
    }

    fn property(
        &mut self,
        tree: &Tree,
        node: u32,
        old: bool,
        dialect: &Dialect,
    ) -> Result<(), Refusal> {
        let mut line = String::new();
        if let Some(group) = tree.find_member(node, "group") {
            let group = text_of(tree, group)?;
            if !group.is_empty() {
                add(&mut line, token(&group)?);
                put(&mut line, '.');
            }
        }
        let name = text_of(tree, member(tree, node, "name")?)?;
        let name = capitals(token(&name)?.as_bytes());
        add(&mut line, &name);
        if matches!(name.as_str(), "BEGIN" | "END") {
            return Err(format!("{name} cannot be a property").into());
        }
        if dialect.cards && name == "VERSION" {
            return Ok(());
        }
        let mut base64 = false;
        let mut uri = false;
        if let Some(params) = tree.find_member(node, "params") {
            if !tree.data(params).is_table() {
                return Err("\"params\" is not an object".into());
            }
            for param in tree.children(params) {
                let key = capitals(token(tree.key(param))?.as_bytes());
                // 2.1 writes types as bare words.
                let bare = old && key == "TYPE";
                let list = matches!(tree.data(param), Data::Array(_));
                let mut next = match list {
                    true => tree.children(param).next(),
                    false => Some(param),
                };
                if !bare {
                    put(&mut line, ';');
                    add(&mut line, &key);
                    put(&mut line, '=');
                }
                let mut first = true;
                while let Some(value) = next {
                    let text = text_of(tree, value)?;
                    if first {
                        base64 |= key == "ENCODING" && is_base64(&text);
                        uri |= key == "VALUE" && is_uri(&text);
                    }
                    if bare {
                        put(&mut line, ';');
                    } else if !first {
                        put(&mut line, ',');
                    }
                    first = false;
                    push_param_value(&mut line, &text);
                    let following = tree.nodes[value as usize].next;
                    next = (list && following != crate::value::NONE).then_some(following);
                }
            }
        }
        let head = line.len();
        put(&mut line, ':');
        let value = member(tree, node, "value")?;
        if dialect.cards && tree.data(value).is_table() {
            self.plain(&line);
            return self.component(tree, value, dialect);
        }
        let shape = shape_of(dialect, &name, base64 || uri);
        let separators: &[char] = match (shape, old) {
            (Shape::Text | Shape::Raw, _) => &[],
            (Shape::List, false) => &[','],
            (Shape::List, true) => &[';'],
            _ => &[';', ','],
        };
        let raw = shape == Shape::Raw || (old && shape == Shape::Text);
        push_value(&mut line, tree, value, separators, (raw, old))?;
        let text = &line[head + 1..];
        let plain = text.is_ascii() && !text.contains(['\n', '\r']) && line.len() < 75;
        if old && !base64 && !plain {
            add(&mut self.out, &line[..head]);
            let encoding = ";CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:";
            add(&mut self.out, encoding);
            push_quoted_printable(&mut self.out, text, head + encoding.len());
            return Ok(());
        }
        self.line = line;
        self.end_line();
        if old && base64 {
            add(&mut self.out, "\r\n");
        }
        Ok(())
    }
}

/// `form`: whether the value is kept as written, and whether it is 2.1's,
/// which escapes only the semicolon.
fn push_value(
    line: &mut String,
    tree: &Tree,
    node: u32,
    separators: &[char],
    form: (bool, bool),
) -> Result<(), Refusal> {
    if matches!(tree.data(node), Data::Array(_)) {
        let Some((separator, rest)) = separators.split_first() else {
            return Err("a property that takes one value has a list".into());
        };
        for (index, item) in tree.children(node).enumerate() {
            if index > 0 {
                put(line, *separator);
            }
            push_value(line, tree, item, rest, form)?;
        }
        return Ok(());
    }
    let text = text_of(tree, node)?;
    match form {
        (true, _) => add(line, &text),
        (_, true) => add(line, &text.replace(';', "\\;")),
        _ => push_escaped(line, &text),
    }
    Ok(())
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
        let mut read = String::new();
        push_unescaped(&mut read, &escaped, ESCAPES);
        assert_eq!(read, text);
        read.clear();
        push_unescaped(&mut read, "a\\;b\\,c\\", OLD_ESCAPES);
        assert_eq!(read, "a;b\\,c\\");
        let mut packed = String::new();
        push_quoted_printable(&mut packed, &text.repeat(9), 10);
        assert!(packed.lines().all(|line| line.len() <= 76), "{packed}");
        let joined = packed.trim_end().replace("=\r\n", "");
        let back = String::from_utf8(decode_quoted_printable(joined.as_bytes())).unwrap();
        assert_eq!(back.replace("\r\n", "\n"), text.repeat(9));
    }
}
