//! Type 1 font programs (a PDF's `FontFile`): the clear text for the
//! encoding and matrix, the encrypted part for the charstrings, and the
//! charstrings drawn as paths. Multiple master blends and the counter
//! hints are stepped over; hints do nothing here.

use std::collections::HashMap;

use super::{FontError, fail};
use crate::draw::geom::{Path, Point};

pub struct Type1 {
    glyphs: HashMap<String, Vec<u8>>,
    subroutines: Vec<Vec<u8>>,
    /// The built-in encoding; `None` when it is the Standard one.
    pub encoding: Option<Vec<(u8, String)>>,
    /// From glyph units to the em.
    pub matrix: [f64; 6],
}

/// Decrypts what `eexec` (55665) and charstrings (4330) are under, the
/// first `skip` bytes being noise.
fn decrypt(data: &[u8], key: u16, skip: usize) -> Vec<u8> {
    let mut state = key;
    let mut out = Vec::with_capacity(data.len());
    for byte in data {
        out.push(byte ^ (state >> 8) as u8);
        state = u16::from(*byte)
            .wrapping_add(state)
            .wrapping_mul(52845)
            .wrapping_add(22719);
    }
    out.drain(..skip.min(out.len()));
    out
}

fn find_bytes(data: &[u8], wanted: &[u8]) -> Option<usize> {
    data.windows(wanted.len()).position(|part| part == wanted)
}

fn charstring(bytes: &[u8], noise: i64) -> Vec<u8> {
    match usize::try_from(noise) {
        Ok(noise) => decrypt(bytes, 4330, noise),
        Err(_) => bytes.to_vec(),
    }
}

/// The font's bytes without the segment headers of a PFB file.
fn unsegmented(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0;
    while data.get(at) == Some(&0x80) && matches!(data.get(at + 1), Some(1 | 2)) {
        let Some(size) = data.get(at + 2..at + 6) else {
            break;
        };
        let size = u32::from_le_bytes([size[0], size[1], size[2], size[3]]) as usize;
        let end = (at + 6).saturating_add(size).min(data.len());
        out.extend_from_slice(&data[at + 6..end]);
        at = end;
    }
    if out.is_empty() {
        out.extend_from_slice(data);
    }
    out
}

/// Tokens of a font program: enough of PostScript to find names, numbers
/// and the binary strings after `RD`.
struct Tokens<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Tokens<'a> {
    fn next(&mut self) -> Option<&'a [u8]> {
        loop {
            let byte = *self.data.get(self.at)?;
            if byte.is_ascii_whitespace() || byte == 0 {
                self.at += 1;
            } else if byte == b'%' {
                while !matches!(self.data.get(self.at), None | Some(b'\n' | b'\r')) {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
        let start = self.at;
        self.at += 1;
        let is_delimiter = |byte: u8| matches!(byte, b'(' | b')' | b'[' | b']' | b'{' | b'}');
        if is_delimiter(self.data[start]) {
            return Some(&self.data[start..self.at]);
        }
        while let Some(byte) = self.data.get(self.at) {
            if byte.is_ascii_whitespace() || is_delimiter(*byte) || matches!(byte, b'/' | b'%') {
                break;
            }
            self.at += 1;
        }
        Some(&self.data[start..self.at])
    }

    fn number(&mut self) -> Option<usize> {
        std::str::from_utf8(self.next()?).ok()?.parse().ok()
    }

    /// The `size` bytes after the one space that follows `RD`.
    fn binary(&mut self, size: usize) -> Option<&'a [u8]> {
        self.next()?;
        let start = self.at + 1;
        let end = start.checked_add(size)?;
        let bytes = self.data.get(start..end)?;
        self.at = end;
        Some(bytes)
    }
}

impl Type1 {
    pub fn read(data: &[u8]) -> Result<Type1, FontError> {
        let data = unsegmented(data);
        let start = find_bytes(&data, b"eexec").ok_or_else(|| fail("no eexec in a Type 1 font"))?;
        let clear = &data[..start];
        let mut from = start + 5;
        while matches!(data.get(from), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            from += 1;
        }
        let hidden = &data[from.min(data.len())..];
        // The hidden part may be written as hexadecimal digits.
        let is_hex = hidden.len() >= 4 && hidden[..4].iter().all(u8::is_ascii_hexdigit);
        let private = if is_hex {
            let digits: Vec<u8> = hidden
                .iter()
                .filter_map(|byte| char::from(*byte).to_digit(16).map(|digit| digit as u8))
                .collect();
            let bytes: Vec<u8> = digits
                .chunks_exact(2)
                .map(|pair| pair[0] << 4 | pair[1])
                .collect();
            decrypt(&bytes, 55665, 4)
        } else {
            decrypt(hidden, 55665, 4)
        };
        // How many bytes of noise start each charstring; below none, they
        // are not encrypted at all.
        let mut noise = 4i64;
        let mut subroutines = Vec::new();
        let mut glyphs = HashMap::new();
        let mut tokens = Tokens {
            data: &private,
            at: 0,
        };
        let mut in_glyphs = false;
        while let Some(token) = tokens.next() {
            match token {
                b"/lenIV" => {
                    let number = tokens
                        .next()
                        .and_then(|word| std::str::from_utf8(word).ok());
                    noise = number.and_then(|word| word.parse().ok()).unwrap_or(4);
                }
                b"/CharStrings" => in_glyphs = true,
                b"dup" if !in_glyphs => {
                    let at = tokens.at;
                    let mut read = || {
                        let index = tokens.number().filter(|index| *index < 65536)?;
                        let size = tokens.number()?;
                        Some((index, tokens.binary(size)?))
                    };
                    let Some((index, bytes)) = read() else {
                        tokens.at = at;
                        continue;
                    };
                    if subroutines.len() <= index {
                        subroutines.resize(index + 1, Vec::new());
                    }
                    subroutines[index] = charstring(bytes, noise);
                }
                [b'/', name @ ..] if in_glyphs => {
                    let at = tokens.at;
                    let mut read = || {
                        let size = tokens.number()?;
                        tokens.binary(size)
                    };
                    let Some(bytes) = read() else {
                        tokens.at = at;
                        continue;
                    };
                    let name = String::from_utf8_lossy(name).into_owned();
                    // Some fonts give a glyph twice: the first counts.
                    glyphs
                        .entry(name)
                        .or_insert_with(|| charstring(bytes, noise));
                }
                _ => {}
            }
        }
        if glyphs.is_empty() {
            return Err(fail("a Type 1 font without glyphs"));
        }
        Ok(Type1 {
            glyphs,
            subroutines,
            encoding: encoding(clear),
            matrix: matrix(clear).unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]),
        })
    }

    pub fn has(&self, name: &str) -> bool {
        self.glyphs.contains_key(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.glyphs.keys().map(String::as_str)
    }

    /// A glyph's outline in its units, y up. `standard` names the glyph of
    /// a code in the Standard encoding, which accented letters go by.
    pub fn outline(&self, name: &str, standard: &dyn Fn(u8) -> Option<String>) -> Option<Path> {
        let mut pen = Pen {
            font: self,
            standard,
            path: Path::default(),
            stack: Vec::new(),
            returned: Vec::new(),
            at: Point::default(),
            bearing: Point::default(),
            flex: None,
            is_open: false,
            is_done: false,
            steps: 0,
        };
        pen.run(self.glyphs.get(name)?, 0)?;
        pen.close();
        Some(pen.path)
    }
}

fn matrix(clear: &[u8]) -> Option<[f64; 6]> {
    let at = find_bytes(clear, b"/FontMatrix")? + 11;
    let mut tokens = Tokens { data: clear, at };
    tokens.next()?;
    let mut values = [0.0; 6];
    for value in &mut values {
        *value = std::str::from_utf8(tokens.next()?).ok()?.parse().ok()?;
    }
    (values[0] != 0.0 && values[3] != 0.0).then_some(values)
}

fn encoding(clear: &[u8]) -> Option<Vec<(u8, String)>> {
    let at = find_bytes(clear, b"/Encoding")? + 9;
    let mut tokens = Tokens { data: clear, at };
    let first = tokens.next()?;
    if first == b"StandardEncoding" {
        return None;
    }
    let mut codes = Vec::new();
    if first == b"[" {
        // A literal array of names.
        let mut code = 0u8;
        while let Some([b'/', name @ ..]) = tokens.next() {
            codes.push((code, String::from_utf8_lossy(name).into_owned()));
            code = code.checked_add(1)?;
        }
        return Some(codes);
    }
    while let Some(token) = tokens.next() {
        match token {
            b"def" | b"readonly" => break,
            b"dup" => {
                let code = tokens.next().and_then(|code| {
                    let code = std::str::from_utf8(code).ok()?;
                    match code.strip_prefix("8#") {
                        Some(octal) => u8::from_str_radix(octal, 8).ok(),
                        None => code.parse().ok(),
                    }
                });
                if let (Some(code), Some([b'/', name @ ..])) = (code, tokens.next()) {
                    codes.push((code, String::from_utf8_lossy(name).into_owned()));
                }
            }
            _ => {}
        }
    }
    Some(codes)
}

/// Draws a Type 1 charstring.
struct Pen<'a> {
    font: &'a Type1,
    standard: &'a dyn Fn(u8) -> Option<String>,
    path: Path,
    stack: Vec<f64>,
    /// What `callothersubr` left for `pop`.
    returned: Vec<f64>,
    at: Point,
    bearing: Point,
    /// The points of a flex being gathered.
    flex: Option<Vec<Point>>,
    is_open: bool,
    is_done: bool,
    steps: usize,
}

impl Pen<'_> {
    fn close(&mut self) {
        if self.is_open {
            self.path.close();
            self.is_open = false;
        }
    }

    fn move_by(&mut self, dx: f64, dy: f64) {
        self.at = Point::new(self.at.x + dx, self.at.y + dy);
        if let Some(points) = &mut self.flex {
            points.push(self.at);
            return;
        }
        self.close();
        self.path.move_to(self.at);
        self.is_open = true;
    }

    fn line_by(&mut self, dx: f64, dy: f64) {
        self.at = Point::new(self.at.x + dx, self.at.y + dy);
        self.path.line_to(self.at);
    }

    fn curve_by(&mut self, deltas: [f64; 6]) {
        let [a, b, c, d, e, f] = deltas;
        let first = Point::new(self.at.x + a, self.at.y + b);
        let second = Point::new(first.x + c, first.y + d);
        self.at = Point::new(second.x + e, second.y + f);
        self.path.cubic_to(first, second, self.at);
    }

    fn run(&mut self, code: &[u8], depth: usize) -> Option<()> {
        if depth > 10 {
            return None;
        }
        let mut at = 0;
        while at < code.len() && !self.is_done {
            self.steps += 1;
            if self.steps > 200_000 || self.stack.len() > 256 {
                return None;
            }
            let byte = code[at];
            at += 1;
            let next = |ahead: usize| code.get(at + ahead).copied().unwrap_or(0);
            match byte {
                32..=246 => {
                    self.stack.push(f64::from(byte) - 139.0);
                    continue;
                }
                247..=250 => {
                    let high = (f64::from(byte) - 247.0) * 256.0;
                    self.stack.push(high + f64::from(next(0)) + 108.0);
                    at += 1;
                    continue;
                }
                251..=254 => {
                    let high = -(f64::from(byte) - 251.0) * 256.0;
                    self.stack.push(high - f64::from(next(0)) - 108.0);
                    at += 1;
                    continue;
                }
                255 => {
                    let value = i32::from_be_bytes([next(0), next(1), next(2), next(3)]);
                    self.stack.push(f64::from(value));
                    at += 4;
                    continue;
                }
                _ => {}
            }
            let value = |index: usize| self.stack.get(index).copied().unwrap_or(0.0);
            match byte {
                13 => {
                    self.bearing = Point::new(value(0), 0.0);
                    self.at = self.bearing;
                }
                4 => self.move_by(0.0, value(0)),
                21 => self.move_by(value(0), value(1)),
                22 => self.move_by(value(0), 0.0),
                5 => self.line_by(value(0), value(1)),
                6 => self.line_by(value(0), 0.0),
                7 => self.line_by(0.0, value(0)),
                8 => self.curve_by([value(0), value(1), value(2), value(3), value(4), value(5)]),
                30 => self.curve_by([0.0, value(0), value(1), value(2), value(3), 0.0]),
                31 => self.curve_by([value(0), 0.0, value(1), value(2), 0.0, value(3)]),
                9 => self.close(),
                10 => {
                    let index = self.stack.pop()? as i64;
                    let font = self.font;
                    let index = usize::try_from(index).unwrap_or(usize::MAX);
                    if let Some(subroutine) = font.subroutines.get(index) {
                        self.run(subroutine, depth + 1)?;
                    }
                    continue;
                }
                11 => return Some(()),
                14 => self.is_done = true,
                12 => {
                    let operator = next(0);
                    at += 1;
                    if self.escaped(operator, depth)? {
                        continue;
                    }
                }
                _ => {}
            }
            self.stack.clear();
        }
        Some(())
    }

    /// The two-byte operators; true for those that leave the stack.
    fn escaped(&mut self, operator: u8, depth: usize) -> Option<bool> {
        let value = |index: usize| self.stack.get(index).copied().unwrap_or(0.0);
        match operator {
            // sbw
            7 => {
                self.bearing = Point::new(value(0), value(1));
                self.at = self.bearing;
            }
            // seac: a letter, and an accent set over it.
            6 => {
                let (bearing, dx, dy) = (value(0), value(1), value(2));
                let (base, accent) = (value(3) as u8, value(4) as u8);
                if depth > 2 {
                    return None;
                }
                let origin = self.bearing;
                let (base, accent) = ((self.standard)(base)?, (self.standard)(accent)?);
                if !self.font.has(&base) || !self.font.has(&accent) {
                    return None;
                }
                // An accent of an accented letter would go on for ever.
                let letter = |name: &str| {
                    let none: &dyn Fn(u8) -> Option<String> = &|_| None;
                    self.font.outline(name, none)
                };
                let (base, accent) = (letter(&base)?, letter(&accent)?);
                let place = crate::draw::geom::Transform::translate(origin.x - bearing + dx, dy);
                self.path
                    .append(&base, &crate::draw::geom::Transform::IDENTITY);
                self.path.append(&accent, &place);
                self.is_done = true;
            }
            // div
            12 => {
                let (divisor, number) = (self.stack.pop()?, self.stack.pop()?);
                self.stack.push(if divisor == 0.0 {
                    0.0
                } else {
                    number / divisor
                });
                return Some(true);
            }
            // callothersubr
            16 => {
                let which = self.stack.pop()? as i64;
                let count = (self.stack.pop()?.max(0.0) as usize).min(self.stack.len());
                let arguments = self.stack.split_off(self.stack.len() - count);
                self.returned.clear();
                match which {
                    1 => self.flex = Some(Vec::with_capacity(7)),
                    2 => {}
                    0 => {
                        if let Some(points) = self.flex.take()
                            && let [_, a, b, c, d, e, f] = points[..]
                        {
                            self.path.cubic_to(a, b, c);
                            self.path.cubic_to(d, e, f);
                            self.at = f;
                        }
                        // The end point, for the setcurrentpoint after it.
                        self.returned = vec![self.at.y, self.at.x];
                    }
                    _ => self.returned = arguments.into_iter().rev().collect(),
                }
                return Some(true);
            }
            // pop
            17 => {
                let value = self.returned.pop().unwrap_or(0.0);
                self.stack.push(value);
                return Some(true);
            }
            // setcurrentpoint: where the flex ended already.
            33 => {}
            _ => {}
        }
        Some(false)
    }
}
