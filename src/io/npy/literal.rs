//! The part of Python's literal syntax a `.npy` header is written in:
//! strings, integers, `True`, `False`, `None`, tuples, lists and dicts,
//! rewritten as the JSON that says the same and read by the JSON reader,
//! with its limits. Nothing is evaluated.

use crate::converter::Input;
use crate::io::json;
use crate::io::words::{add, put};
use crate::value::Tree;

const MALFORMED: &str = "the header is not a Python literal NumPy writes";

/// The value `text` spells; white space may surround it. Tuples and lists
/// are arrays.
pub fn parse(text: &str) -> Result<Tree, &'static str> {
    let rewritten = to_json(text).ok_or(MALFORMED)?;
    let mut bytes = rewritten.as_bytes();
    json::parse(Input::Stream(&mut bytes)).map_err(|_| MALFORMED)
}

fn to_json(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        rest = &rest[character.len_utf8()..];
        match character {
            '\'' | '"' => rest = string(rest, character, &mut out)?,
            '(' => put(&mut out, '['),
            ')' | ']' | '}' => {
                // Python allows a comma after the last item.
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                put(&mut out, if character == ')' { ']' } else { character });
            }
            'T' => {
                rest = rest.strip_prefix("rue")?;
                add(&mut out, "true");
            }
            'F' => {
                rest = rest.strip_prefix("alse")?;
                add(&mut out, "false");
            }
            'N' => {
                rest = rest.strip_prefix("one")?;
                add(&mut out, "null");
            }
            // Python 2 wrote long integers with an L after them, and marks
            // before strings.
            'L' if out.ends_with(|last: char| last.is_ascii_digit()) => {}
            'u' | 'b' if rest.starts_with(['\'', '"']) => {}
            '[' | '{' | ':' | ',' | '0'..='9' => put(&mut out, character),
            space if space.is_ascii_whitespace() => put(&mut out, ' '),
            _ => return None,
        }
    }
    Some(out)
}

/// Rewrites the string that `quote` ends; the text after it.
fn string<'a>(text: &'a str, quote: char, out: &mut String) -> Option<&'a str> {
    let mut value = String::new();
    let mut rest = text;
    loop {
        let character = rest.chars().next()?;
        rest = &rest[character.len_utf8()..];
        if character == quote {
            crate::value::push_double_quoted(out, &value);
            return Some(rest);
        }
        if character != '\\' {
            put(&mut value, character);
            continue;
        }
        let escape = rest.chars().next()?;
        rest = &rest[escape.len_utf8()..];
        let digits = match escape {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => {
                put(
                    &mut value,
                    match escape {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        '\\' | '\'' | '"' => escape,
                        _ => return None,
                    },
                );
                continue;
            }
        };
        let hex = rest.get(..digits)?;
        if hex.starts_with('+') {
            return None;
        }
        let code = u32::from_str_radix(hex, 16).ok()?;
        put(&mut value, char::from_u32(code)?);
        rest = &rest[digits..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_numpy_writes_and_refuses_the_rest() {
        let text = "{'descr': [('a\\'b\"\\x7f\\u20ac', '<i4', (3,))], 'fortran_order': False, 'shape': (5L, ), }  \n";
        let json = to_json(text).unwrap();
        assert_eq!(
            json.trim_end(),
            "{\"descr\": [[\"a'b\\\"\\u007F\u{20ac}\", \"<i4\", [3]]], \"fortran_order\": false, \"shape\": [5]}"
        );
        assert!(parse(text).is_ok());
        for bad in [
            "",
            "{",
            "('a'",
            "__import__('os')",
            "1 2",
            "{'a' 1}",
            "'\\q'",
            "'\\x+1'",
            "'",
            "(,)x",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&"[".repeat(100_000)).is_err());
    }
}
