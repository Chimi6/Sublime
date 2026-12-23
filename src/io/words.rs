//! What the readers and writers of small formats do to text over and over,
//! each compiled once. The optimiser copies the standard library's versions
//! into every place that asks, and those copies were half of the code of
//! vCard, iCalendar and NumPy; none of it is where their time goes.

/// Whether two names are the same in any case.
#[inline(never)]
pub fn same(one: &str, other: &str) -> bool {
    one.eq_ignore_ascii_case(other)
}

#[inline(never)]
pub fn trim(text: &str) -> &str {
    text.trim()
}

#[inline(never)]
pub fn owned(text: &str) -> String {
    text.to_string()
}

#[inline(never)]
pub fn add(out: &mut String, text: &str) {
    out.push_str(text);
}

#[inline(never)]
pub fn put(out: &mut String, character: char) {
    out.push(character);
}

/// Adds the separator to what is there, then `text`.
#[inline(never)]
pub fn add_after(out: &mut String, separator: &str, text: &str) {
    if !out.is_empty() {
        out.push_str(separator);
    }
    out.push_str(text);
}

/// `text` before and after the first `separator`.
#[inline(never)]
pub fn cut<'a>(text: &'a str, separator: &str) -> Option<(&'a str, &'a str)> {
    text.split_once(separator)
}

/// `text` at each `separator`.
#[inline(never)]
pub fn pieces<'a>(text: &'a str, separator: &str) -> Vec<&'a str> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some((piece, after)) = cut(rest, separator) {
        pieces.push(piece);
        rest = after;
    }
    pieces.push(rest);
    pieces
}

/// Bytes that are ASCII, or nearly, as text in capitals.
#[inline(never)]
pub fn capitals(bytes: &[u8]) -> String {
    trim(&String::from_utf8_lossy(bytes)).to_ascii_uppercase()
}

/// Where `name` is in `names`, in any case.
#[inline(never)]
pub fn position(names: &[&str], name: &str) -> Option<usize> {
    names.iter().position(|known| same(known, name))
}

/// What `table` has for `name`, in any case.
#[inline(never)]
pub fn lookup(table: &[(&str, u8)], name: &str) -> Option<u8> {
    let found = table.iter().find(|(known, _)| same(known, name));
    found.map(|(_, value)| *value)
}

/// Where `name` is among the first words of `table`'s pairs, in any case.
#[inline(never)]
pub fn position_first(table: &[(&str, &str)], name: &str) -> Option<usize> {
    table.iter().position(|(known, _)| same(known, name))
}

/// What digits alone say, when it fits.
#[inline(never)]
pub fn digits(text: &str) -> Option<u32> {
    if text.bytes().all(|byte| byte.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}
