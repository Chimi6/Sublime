//! Numbers the hub's `i64` and `f64` would change: integers past 64 bits,
//! decimals of more digits than a double holds, and zeros at the end of a
//! price. They travel as the text they were written with, in JSON's
//! grammar; the text formats write it as it is, and each binary format
//! takes what it can hold and tells the rest to a `Tally`.
//!
//! No exponent is ever written out, so `1e999999999` costs its own bytes.

use std::borrow::Cow;

use crate::converter::Location;
use crate::event::Context;
use crate::io::digits::Digits;
use crate::value::{Data, Scalar, Tree};

/// Any decimal of so many digits comes back from a double as it was.
const DOUBLE_DIGITS: usize = 15;
/// No double has more digits than this before only zeros follow.
const MOST_DOUBLE_DIGITS: usize = 767;
/// Where a double has all its bits, with room to spare.
const FULL_PRECISION: std::ops::Range<f64> = 1e-290..1e300;
/// The longest number turned into bytes, which takes the square of the
/// length. Python reads integers of 4,300 digits at the most.
pub const MOST_DIGITS: usize = 4096;
/// The longest big number turned into digits, for the same reason.
pub const MOST_BYTES: usize = 2048;

/// What one pass over a number's text finds.
struct Shape {
    is_integer: bool,
    /// Digits from the first that is not zero to the last.
    significant: usize,
    /// Those digits as a number; wrong for more than nineteen.
    digits: u64,
    /// Digits after the point.
    places: u32,
    has_exponent: bool,
    /// The fraction ends in a zero that is not all of it.
    ends_in_zeros: bool,
}

fn shape(text: &str) -> Shape {
    let mut significant = 0;
    let mut digits = 0u64;
    let mut before_point = None;
    let mut seen = 0usize;
    let mut last = 0;
    let mut has_exponent = false;
    for byte in text.bytes() {
        let digit = byte.wrapping_sub(b'0');
        if digit <= 9 {
            seen += 1;
            significant += usize::from(significant > 0 || digit != 0);
            digits = digits.wrapping_mul(10).wrapping_add(u64::from(digit));
            last = byte;
        } else if byte == b'.' {
            before_point = Some(seen);
        } else if byte != b'-' {
            has_exponent = true;
            break;
        }
    }
    let places = before_point.map_or(0, |before| seen - before);
    Shape {
        is_integer: before_point.is_none() && !has_exponent,
        significant,
        digits,
        places: u32::try_from(places).unwrap_or(u32::MAX),
        has_exponent,
        ends_in_zeros: places > 1 && last == b'0',
    }
}

/// Powers of ten that are doubles exactly.
const TENS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// `text.parse()`, with one division where both sides are doubles exactly,
/// as they are in nearly every number: its rounding is the only one.
fn nearest(text: &str, shape: &Shape) -> Option<f64> {
    let ten = TENS.get(shape.places as usize);
    match ten.filter(|_| !shape.has_exponent && shape.significant <= DOUBLE_DIGITS) {
        Some(ten) => {
            let float = shape.digits as f64 / ten;
            Some(if text.starts_with('-') { -float } else { float })
        }
        None => text.parse().ok(),
    }
}

/// A number in JSON's grammar as the scalar that keeps it: an integer or a
/// float where that writes the same number again, its text otherwise.
pub fn read(text: &str) -> Scalar<'_> {
    let shape = shape(text);
    if shape.is_integer {
        return match text.signed::<i64>() {
            Some(0) if text.starts_with('-') => Scalar::Number(text),
            Some(number) => Scalar::Integer(number),
            None => Scalar::Number(text),
        };
    }
    if shape.significant <= DOUBLE_DIGITS
        && !shape.ends_in_zeros
        && let Some(float) = nearest(text, &shape)
        && (shape.significant == 0 || FULL_PRECISION.contains(&float.abs()))
    {
        return Scalar::Float(float);
    }
    Scalar::Number(text)
}

/// Whether a number is written without a fraction or an exponent.
pub fn is_integer(text: &str) -> bool {
    !text.bytes().any(|byte| matches!(byte, b'.' | b'e' | b'E'))
}

/// `[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]+)?` in JSON's
/// grammar: no plus sign, no zeros in front, digits around the point.
pub fn canonical(text: &str) -> Cow<'_, str> {
    let unsigned = text.trim_start_matches(['+', '-']);
    let bytes = unsigned.as_bytes();
    let whole = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let has_bare_point =
        bytes.get(whole) == Some(&b'.') && !bytes.get(whole + 1).is_some_and(u8::is_ascii_digit);
    let has_zeros = whole > 1 && bytes[0] == b'0';
    if whole > 0 && !has_bare_point && !has_zeros && !text.starts_with('+') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 1);
    if text.starts_with('-') {
        out.push('-');
    }
    let (digits, rest) = unsigned.split_at(whole);
    let digits = digits.trim_start_matches('0');
    out.push_str(if digits.is_empty() { "0" } else { digits });
    if has_bare_point {
        out.push_str(".0");
        out.push_str(&rest[1..]);
    } else {
        out.push_str(rest);
    }
    Cow::Owned(out)
}

/// The parts of a decimal: its digits without a point, how many of them
/// follow the point, and the exponent as written.
struct Decimal<'a> {
    negative: bool,
    digits: Cow<'a, str>,
    fraction: &'a str,
    exponent: &'a str,
}

impl<'a> Decimal<'a> {
    fn new(text: &'a str) -> Decimal<'a> {
        let unsigned = text.strip_prefix('-').unwrap_or(text);
        let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = if fraction.is_empty() {
            Cow::Borrowed(whole)
        } else {
            Cow::Owned([whole, fraction].concat())
        };
        Decimal {
            negative: unsigned.len() != text.len(),
            digits,
            fraction,
            exponent,
        }
    }
}

/// What becomes of a decimal in a double.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Double {
    Same(f64),
    /// The same number, without the zeros at its end.
    WithoutZeros(f64),
    /// The nearest double, which is another number.
    Rounded(f64),
    /// Past the largest double, or under the smallest.
    Beyond,
}

/// The double nearest to `text`, and whether it is the number written: it
/// is if it reads the same to as many digits.
pub fn as_double(text: &str) -> Double {
    let shape = shape(text);
    let float = match nearest(text, &shape) {
        Some(float) if float.is_finite() && (float != 0.0 || shape.significant == 0) => float,
        _ => return Double::Beyond,
    };
    let is_short = shape.significant <= DOUBLE_DIGITS && FULL_PRECISION.contains(&float.abs());
    let is_same =
        shape.significant == 0 || is_short || rounds_to(float, &shape) || reads_as(float, text);
    match (is_same, shape.ends_in_zeros) {
        (false, _) => Double::Rounded(float),
        (true, true) => Double::WithoutZeros(float),
        (true, false) => Double::Same(float),
    }
}

/// Whether `float` rounded to the places of `shape` is its digits, for the
/// seventeen digits and few places nearly every long decimal has: there
/// both sides fit 128 bits. Elsewhere `false`, which says nothing.
fn rounds_to(float: f64, shape: &Shape) -> bool {
    const DIGITS: usize = 17;
    const PLACES: u32 = 22;
    if shape.has_exponent || shape.significant > DIGITS || shape.places > PLACES {
        return false;
    }
    let bits = float.to_bits();
    // The float is `whole / 2^halvings`.
    let whole = (bits & ((1 << 52) - 1)) | 1 << 52;
    let halvings = 1075 - ((bits >> 52) & 0x7ff) as i64;
    let Some(unit) = u32::try_from(halvings)
        .ok()
        .and_then(|halvings| 1u128.checked_shl(halvings))
    else {
        return false;
    };
    let float = u128::from(whole) * 10u128.pow(shape.places);
    let Some(written) = u128::from(shape.digits).checked_mul(unit) else {
        return false;
    };
    // Half way between two numbers of so many digits may read as either.
    float.abs_diff(written) < unit / 2
}

/// The same for any number, by writing the float out.
#[cold]
fn reads_as(float: f64, text: &str) -> bool {
    let decimal = Decimal::new(text);
    let digits = decimal.digits.trim_start_matches('0').trim_end_matches('0');
    digits.len() <= MOST_DOUBLE_DIGITS
        && (mantissa_is(&format!("{:.*e}", digits.len().max(1) - 1, float), digits)
            || mantissa_is(&format!("{float:e}"), digits))
}

/// Whether `formatted`, a float in exponent form, has just these digits.
fn mantissa_is(formatted: &str, digits: &str) -> bool {
    let mantissa = formatted.split('e').next().unwrap_or(formatted);
    let written = mantissa.bytes().filter(u8::is_ascii_digit);
    written.eq(digits.bytes())
}

/// What a format with 64-bit integers, signed and unsigned, and doubles
/// writes for a number.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Unsigned(u64),
    Double(f64),
    /// Nothing holds it: its text.
    Text,
}

/// Finds a number its place. An integer too large becomes text, not a
/// double: of an identifier every digit counts.
pub fn place(text: &str, tally: &mut Tally) -> Place {
    if is_integer(text) {
        if let Some(number) = text.unsigned::<u64>() {
            return Place::Unsigned(number);
        }
        if text == "-0" {
            return Place::Double(-0.0);
        }
        tally.as_text.add(text);
        return Place::Text;
    }
    match as_double(text) {
        Double::Same(float) => Place::Double(float),
        Double::WithoutZeros(float) => {
            tally.without_zeros.add(text);
            Place::Double(float)
        }
        Double::Rounded(float) => {
            tally.rounded.add(text);
            Place::Double(float)
        }
        Double::Beyond => {
            tally.as_text.add(text);
            Place::Text
        }
    }
}

/// How many numbers, and the first of them.
#[derive(Debug, Default)]
pub struct Count {
    count: usize,
    first: String,
}

impl Count {
    #[inline(never)]
    pub fn add(&mut self, text: &str) {
        const SHOWN: usize = 40;
        if self.count == 0 {
            // A number is ASCII, so any length cuts it whole.
            self.first = match text.get(..SHOWN) {
                Some(start) if text.len() > SHOWN => {
                    format!("{start}..., {} characters", text.len())
                }
                _ => text.to_string(),
            };
        }
        self.count += 1;
    }

    fn say(&self, one: &str, many: &str) -> Option<String> {
        let first = &self.first;
        match self.count {
            0 => None,
            1 => Some(format!("1 number {one} ({first})")),
            count => Some(format!("{count} numbers {many} (the first: {first})")),
        }
    }
}

/// The numbers a writer could not write as they were.
#[derive(Debug, Default)]
pub struct Tally {
    /// Another number now: a loss.
    pub rounded: Count,
    /// Every digit is there, as a string.
    pub as_text: Count,
    /// The same number, written shorter.
    pub without_zeros: Count,
}

impl Tally {
    pub fn report(&self, name: &'static str, context: &mut Context<'_>) {
        let rounded = self.rounded.say(
            "was rounded to the nearest 64-bit float",
            "were rounded to the nearest 64-bit float",
        );
        if let Some(rounded) = rounded {
            context.loss(name, Location::default(), rounded);
        }
        let as_text = self.as_text.say(
            "the format has no number for was written as text",
            "the format has no number for were written as text",
        );
        let without_zeros = self.without_zeros.say(
            "lost the zeros at its end, not its value",
            "lost the zeros at their end, not their value",
        );
        for warning in [as_text, without_zeros].into_iter().flatten() {
            context.warning(warning);
        }
    }
}

/// A decimal as `mantissa * 10^exponent`, the mantissa's digits in bytes.
pub struct Fraction {
    pub exponent: i64,
    pub negative: bool,
    /// Big-endian, with no zeros in front.
    pub mantissa: Vec<u8>,
}

/// `None` when the number is too long or its exponent past 64 bits.
pub fn fraction(text: &str) -> Option<Fraction> {
    let decimal = Decimal::new(text);
    let digits = decimal.digits.trim_start_matches('0');
    if digits.len() > MOST_DIGITS {
        return None;
    }
    let fraction = i64::try_from(decimal.fraction.len()).ok()?;
    let written: i64 = decimal.exponent.signed()?;
    Some(Fraction {
        exponent: written.checked_sub(fraction)?,
        negative: decimal.negative,
        mantissa: to_bytes(digits),
    })
}

const NINE_DIGITS: u64 = 1_000_000_000;
const FOUR_BYTES: u64 = 1 << 32;

/// Digits in base `FROM`, the highest first, in base `TO`, the lowest
/// first. Takes the square of the length, which the callers bound.
fn change_base<const FROM: u64, const TO: u64>(digits: impl Iterator<Item = u64>) -> Vec<u32> {
    let mut changed: Vec<u32> = Vec::new();
    for digit in digits {
        let mut carry = digit;
        for place in &mut changed {
            let value = u64::from(*place) * FROM + carry;
            *place = (value % TO) as u32;
            carry = value / TO;
        }
        while carry > 0 {
            changed.push((carry % TO) as u32);
            carry /= TO;
        }
    }
    changed
}

/// A decimal integer as big-endian bytes with no zeros in front.
fn to_bytes(digits: &str) -> Vec<u8> {
    let short = digits.len() % 9;
    let (head, rest) = digits.as_bytes().split_at(short);
    let groups = std::iter::once(head).chain(rest.chunks(9)).map(|group| {
        group
            .iter()
            .fold(0, |number, digit| number * 10 + u64::from(digit - b'0'))
    });
    let words = change_base::<NINE_DIGITS, FOUR_BYTES>(groups);
    let bytes = words.iter().rev().flat_map(|word| word.to_be_bytes());
    bytes.skip_while(|byte| *byte == 0).collect()
}

/// Big-endian bytes as a decimal integer. `None` past `MOST_BYTES`.
fn to_digits(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MOST_BYTES {
        return None;
    }
    let short = bytes.len() % 4;
    let (head, rest) = bytes.split_at(short);
    let words = std::iter::once(head).chain(rest.chunks(4)).map(|word| {
        word.iter()
            .fold(0, |number, byte| number << 8 | u64::from(*byte))
    });
    Some(joined(&change_base::<FOUR_BYTES, NINE_DIGITS>(words)))
}

/// Groups of nine digits, the lowest first, as one number.
fn joined(groups: &[u32]) -> String {
    use std::fmt::Write;
    let mut groups = groups.iter().rev();
    let mut digits = groups.next().unwrap_or(&0).to_string();
    for group in groups {
        let _ = write!(digits, "{group:09}");
    }
    digits
}

/// The hexadecimal (`0x`) or octal (`0o`) integer `text` in decimal.
/// `None` for anything else, and past `MOST_DIGITS`.
pub fn from_prefixed(text: &str) -> Option<String> {
    const SEVEN_HEX_DIGITS: u64 = 1 << 28;
    const NINE_OCTAL_DIGITS: u64 = 1 << 27;
    let (digits, radix, group) = match text.split_at_checked(2)? {
        ("0x", digits) => (digits, 16, 7),
        ("0o", digits) => (digits, 8, 9),
        _ => return None,
    };
    let is_number = digits.bytes().all(|byte| char::from(byte).is_digit(radix));
    if digits.is_empty() || digits.len() > MOST_DIGITS || !is_number {
        return None;
    }
    let (head, rest) = digits.as_bytes().split_at(digits.len() % group);
    let groups = std::iter::once(head)
        .chain(rest.chunks(group))
        .map(|group| {
            let values = group
                .iter()
                .map(|byte| char::from(*byte).to_digit(radix).unwrap_or(0));
            values.fold(0, |number, digit| {
                number * u64::from(radix) + u64::from(digit)
            })
        });
    Some(joined(&match radix {
        16 => change_base::<SEVEN_HEX_DIGITS, NINE_DIGITS>(groups),
        _ => change_base::<NINE_OCTAL_DIGITS, NINE_DIGITS>(groups),
    }))
}

/// The integer of a CBOR big number: `bytes`, or `-1 - bytes`.
pub fn big_integer(bytes: &[u8], negative: bool) -> Option<String> {
    if !negative {
        return to_digits(bytes);
    }
    let mut bytes = bytes.to_vec();
    let mut place = bytes.len();
    loop {
        if place == 0 {
            bytes.insert(0, 1);
            break;
        }
        place -= 1;
        bytes[place] = bytes[place].wrapping_add(1);
        if bytes[place] != 0 {
            break;
        }
    }
    to_digits(&bytes).map(|digits| format!("-{digits}"))
}

/// `mantissa * 10^exponent`, the mantissa an integer as text: with a point
/// where few zeros are needed for it, with an exponent otherwise.
pub fn scaled(mantissa: &str, exponent: i64) -> String {
    let (sign, digits) = match mantissa.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", mantissa),
    };
    const MOST_ZEROS: usize = 6;
    let places = usize::try_from(exponent.unsigned_abs()).unwrap_or(usize::MAX);
    if exponent == 0 {
        return mantissa.to_string();
    }
    if exponent > 0 || places > digits.len().saturating_add(MOST_ZEROS) {
        return format!("{mantissa}e{exponent}");
    }
    let padded = format!("{digits:0>width$}", width = places + 1);
    let (whole, fraction) = padded.split_at(padded.len() - places);
    format!("{sign}{whole}.{fraction}")
}

impl Tree {
    /// Holds an unsigned integer.
    pub fn unsigned(&mut self, number: u64) -> Data {
        match i64::try_from(number) {
            Ok(number) => Data::Integer(number),
            Err(_) => Data::Number(self.intern(&number.to_string())),
        }
    }

    /// Holds a number in JSON's grammar.
    pub fn number(&mut self, text: &str) -> Data {
        match read(text) {
            Scalar::Integer(number) => Data::Integer(number),
            Scalar::Float(number) => Data::Float(number),
            _ => Data::Number(self.intern(text)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_a_float_or_integer_writes_again_are_those() {
        for (text, scalar) in [
            ("0", Scalar::Integer(0)),
            ("-9223372036854775808", Scalar::Integer(i64::MIN)),
            ("1.0", Scalar::Float(1.0)),
            ("-0.0", Scalar::Float(-0.0)),
            ("0.1", Scalar::Float(0.1)),
            ("1e3", Scalar::Float(1000.0)),
            ("123456789012.345", Scalar::Float(123456789012.345)),
        ] {
            assert_eq!(read(text), scalar, "{text}");
        }
        for text in [
            "-0",
            "9223372036854775808",
            "1.10",
            "0.00",
            "1e400",
            "1e-400",
            "1.234567e-320",
            "0.30000000000000004",
            "0.1234567890123456789",
        ] {
            assert_eq!(read(text), Scalar::Number(text), "{text}");
        }
    }

    #[test]
    fn canonical_is_jsons_grammar() {
        for (text, expected) in [
            ("+1.10", "1.10"),
            ("-007.50", "-7.50"),
            (".50", "0.50"),
            ("-.5e3", "-0.5e3"),
            ("1.", "1.0"),
            ("1.e400", "1.0e400"),
            ("000", "0"),
            ("0.5", "0.5"),
            ("12", "12"),
        ] {
            assert_eq!(canonical(text), expected, "{text}");
        }
    }

    #[test]
    fn a_double_holds_what_it_reads_back_as() {
        for text in [
            "0.30000000000000004",
            // As `%.17g` writes 0.1, and all of the double's digits.
            "0.10000000000000001",
            "0.1000000000000000055511151231257827021181583404541015625",
            "1.7976931348623157e308",
            "5e-324",
            // The shortest text of a power of two is not its rounding.
            "9.5367431640625e-7",
            "5.684341886080802e-14",
        ] {
            let same = matches!(as_double(text), Double::Same(_));
            assert!(same, "{text}: {:?}", as_double(text));
        }
        for text in [
            "0.12345678901234567890123",
            "9007199254740993.0",
            "0.10000000000000000000000001",
            "1.234567e-320",
        ] {
            let rounded = matches!(as_double(text), Double::Rounded(_));
            assert!(rounded, "{text}: {:?}", as_double(text));
        }
        assert_eq!(as_double("1.10"), Double::WithoutZeros(1.1));
        assert_eq!(as_double("0.00"), Double::WithoutZeros(0.0));
        assert_eq!(as_double("1e400"), Double::Beyond);
        assert_eq!(as_double("1e-400"), Double::Beyond);
    }

    /// The quick check's yes is the long one's; its no says nothing.
    #[test]
    fn the_quick_ways_agree_with_the_long_ones() {
        let mut state = 7u64;
        let mut held = 0;
        for round in 0..200_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let digits = (state >> 7) % 10u64.pow(16 + round % 2);
            let places = (state >> 3) as i64 % 23;
            let text = scaled(&digits.to_string(), -places);
            let float: f64 = text.parse().unwrap();
            let short = scaled(&(digits % 1_000_000_000_000_000).to_string(), -places);
            let expected: f64 = short.parse().unwrap();
            assert_eq!(nearest(&short, &shape(&short)), Some(expected), "{short}");
            if rounds_to(float, &shape(&text)) {
                held += 1;
                assert!(reads_as(float, &text), "{text}");
            }
        }
        assert!(held > 10_000, "{held}");
    }

    #[test]
    fn big_numbers_change_base_both_ways() {
        let mut digits = String::new();
        for length in 1..200 {
            digits.push(char::from(b'0' + (length * 7 % 10) as u8));
            let bytes = to_bytes(&digits);
            assert_eq!(to_digits(&bytes).unwrap(), digits, "{length} digits");
        }
        assert_eq!(
            to_bytes("18446744073709551616"),
            [1, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            big_integer(&[0xff; 8], true).unwrap(),
            "-18446744073709551616"
        );
        assert_eq!(big_integer(&[], true).unwrap(), "-1");
        assert!(big_integer(&[1; MOST_BYTES + 1], false).is_none());
    }

    #[test]
    fn scaled_puts_the_point_where_it_is_short() {
        for (mantissa, exponent, expected) in [
            ("110", -2, "1.10"),
            ("-5", -3, "-0.005"),
            ("5", -400, "5e-400"),
            ("12", 400, "12e400"),
            ("7", i64::MIN, "7e-9223372036854775808"),
            ("7", 0, "7"),
        ] {
            assert_eq!(scaled(mantissa, exponent), expected);
        }
    }
}
