//! The part of Python's literal syntax a `.npy` header is written in:
//! strings, integers, `True`, `False`, `None`, tuples, lists and dicts.
//! Nothing is evaluated.

use crate::limits::Depth;

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Text(String),
    Integer(u64),
    Bool(bool),
    None,
    /// A tuple or a list.
    Sequence(Vec<Literal>),
    Dict(Vec<(Literal, Literal)>),
}

/// The value `text` spells; white space may surround it.
pub fn parse(text: &str) -> Result<Literal, String> {
    let mut parser = Parser {
        text,
        at: 0,
        depth: Depth::default(),
    };
    let value = parser.value()?;
    parser.skip_space();
    if parser.at < parser.text.len() {
        return Err("the header goes on after its dictionary".to_string());
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    depth: Depth,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_whitespace()) {
            self.at += 1;
        }
    }

    fn value(&mut self) -> Result<Literal, String> {
        self.skip_space();
        let Some(byte) = self.peek() else {
            return Err("the header ends in the middle of a value".to_string());
        };
        match byte {
            b'\'' | b'"' => self.string(byte).map(Literal::Text),
            b'u' | b'b' if matches!(self.text.as_bytes().get(self.at + 1), Some(b'\'' | b'"')) => {
                self.at += 1;
                let quote = self.peek().unwrap_or(b'\'');
                self.string(quote).map(Literal::Text)
            }
            b'0'..=b'9' => self.integer(),
            b'(' => self.sequence(b')'),
            b'[' => self.sequence(b']'),
            b'{' => self.dict(),
            _ => self.word(),
        }
    }

    fn word(&mut self) -> Result<Literal, String> {
        let rest = &self.text[self.at..];
        for (word, value) in [
            ("True", Literal::Bool(true)),
            ("False", Literal::Bool(false)),
            ("None", Literal::None),
        ] {
            if rest.starts_with(word) {
                self.at += word.len();
                return Ok(value);
            }
        }
        Err("the header holds something that is not a literal".to_string())
    }

    fn integer(&mut self) -> Result<Literal, String> {
        let start = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        let number = self.text[start..self.at]
            .parse()
            .map_err(|_| "a number in the header is too large".to_string())?;
        // Python 2 wrote long integers with a trailing L.
        if self.peek() == Some(b'L') {
            self.at += 1;
        }
        Ok(Literal::Integer(number))
    }

    fn string(&mut self, quote: u8) -> Result<String, String> {
        self.at += 1;
        let mut text = String::new();
        loop {
            let Some(character) = self.text[self.at..].chars().next() else {
                return Err("a string in the header is not closed".to_string());
            };
            self.at += character.len_utf8();
            if character == char::from(quote) {
                return Ok(text);
            }
            if character != '\\' {
                text.push(character);
                continue;
            }
            text.push(self.escape()?);
        }
    }

    /// The character after a backslash, as `repr` writes it.
    fn escape(&mut self) -> Result<char, String> {
        let bad = || "a string in the header has an unknown escape".to_string();
        let character = self.text[self.at..].chars().next().ok_or_else(bad)?;
        self.at += character.len_utf8();
        let digits = match character {
            'n' => return Ok('\n'),
            't' => return Ok('\t'),
            'r' => return Ok('\r'),
            '\\' | '\'' | '"' => return Ok(character),
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => return Err(bad()),
        };
        let hex = self.text.get(self.at..self.at + digits).ok_or_else(bad)?;
        self.at += digits;
        let code = u32::from_str_radix(hex, 16).map_err(|_| bad())?;
        char::from_u32(code).ok_or_else(bad)
    }

    fn sequence(&mut self, close: u8) -> Result<Literal, String> {
        self.depth.enter().map_err(|error| error.to_string())?;
        self.at += 1;
        let mut items = Vec::new();
        let mut commas = 0;
        loop {
            self.skip_space();
            if self.peek() == Some(close) {
                self.at += 1;
                break;
            }
            items.push(self.value()?);
            self.skip_space();
            if self.peek() == Some(b',') {
                self.at += 1;
                commas += 1;
            } else if self.peek() != Some(close) {
                return Err("a list in the header is not closed".to_string());
            }
        }
        self.depth.leave();
        // `(x)` is x itself; `(x,)` is a tuple of one.
        if close == b')' && commas == 0 && items.len() == 1 {
            return items.pop().ok_or_else(String::new);
        }
        Ok(Literal::Sequence(items))
    }

    fn dict(&mut self) -> Result<Literal, String> {
        self.depth.enter().map_err(|error| error.to_string())?;
        self.at += 1;
        let mut members = Vec::new();
        loop {
            self.skip_space();
            if self.peek() == Some(b'}') {
                self.at += 1;
                break;
            }
            let key = self.value()?;
            self.skip_space();
            if self.peek() != Some(b':') {
                return Err("a dictionary in the header lacks a colon".to_string());
            }
            self.at += 1;
            let value = self.value()?;
            members.push((key, value));
            self.skip_space();
            if self.peek() == Some(b',') {
                self.at += 1;
            } else if self.peek() != Some(b'}') {
                return Err("a dictionary in the header is not closed".to_string());
            }
        }
        self.depth.leave();
        Ok(Literal::Dict(members))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_numpy_writes_and_refuses_the_rest() {
        let value = parse("{'descr': [('a\\'b', '<i4', (3,))], 'fortran_order': False, }  \n");
        assert!(matches!(value, Ok(Literal::Dict(members)) if members.len() == 2));
        assert_eq!(parse("(5)"), Ok(Literal::Integer(5)));
        assert_eq!(
            parse("(5,)"),
            Ok(Literal::Sequence(vec![Literal::Integer(5)]))
        );
        for bad in [
            "",
            "{",
            "('a'",
            "__import__('os')",
            "1 2",
            "{'a' 1}",
            "'\\q'",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&"[".repeat(100_000)).is_err());
    }
}
