//! Whole numbers from text, compiled once.
//!
//! `str::parse` for an integer is inlined wherever it is called, some three
//! hundred bytes a call and a copy for every width; the readers call it in
//! ninety places for attribute values, counts and indices. These parse as
//! `u64` or `i64` in one function kept out of line and narrow the result,
//! which accepts exactly the text `str::parse::<T>` accepts for the
//! narrower type: digits with an optional `+` (or `-` for a signed type),
//! in range for `T`.

/// The unsigned integer types `Digits::unsigned` narrows to.
pub trait Unsigned: TryFrom<u64> {}
impl Unsigned for u8 {}
impl Unsigned for u16 {}
impl Unsigned for u32 {}
impl Unsigned for u64 {}
impl Unsigned for usize {}

/// The signed integer types `Digits::signed` narrows to.
pub trait Signed: TryFrom<i64> {}
impl Signed for i8 {}
impl Signed for i16 {}
impl Signed for i32 {}
impl Signed for i64 {}
impl Signed for isize {}

/// Integer parsing on `str`, in place of `parse::<T>().ok()`.
pub trait Digits {
    /// The text as an unsigned integer; `None` where `parse::<T>` fails.
    fn unsigned<T: Unsigned>(&self) -> Option<T>;
    /// The text as a signed integer; `None` where `parse::<T>` fails.
    fn signed<T: Signed>(&self) -> Option<T>;
}

impl Digits for str {
    fn unsigned<T: Unsigned>(&self) -> Option<T> {
        T::try_from(parse_unsigned(self)?).ok()
    }

    fn signed<T: Signed>(&self) -> Option<T> {
        T::try_from(parse_signed(self)?).ok()
    }
}

#[inline(never)]
fn parse_unsigned(text: &str) -> Option<u64> {
    text.parse().ok()
}

#[inline(never)]
fn parse_signed(text: &str) -> Option<i64> {
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::Digits;

    const SAMPLES: [&str; 30] = [
        "",
        "0",
        "7",
        "+7",
        "-7",
        "-0",
        "+0",
        "007",
        " 7",
        "7 ",
        "7.0",
        "1e3",
        "0x10",
        "+",
        "-",
        "--1",
        "127",
        "128",
        "-128",
        "-129",
        "255",
        "256",
        "65535",
        "65536",
        "2147483647",
        "2147483648",
        "-2147483648",
        "4294967295",
        "4294967296",
        "１２",
    ];

    const WIDE: [&str; 8] = [
        "18446744073709551615",
        "18446744073709551616",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "-9223372036854775809",
        "99999999999999999999999999",
        "-99999999999999999999999999",
    ];

    #[test]
    fn agrees_with_parse_for_every_width() {
        for text in SAMPLES.iter().chain(WIDE.iter()) {
            assert_eq!(text.unsigned::<u8>(), text.parse::<u8>().ok(), "{text:?}");
            assert_eq!(text.unsigned::<u16>(), text.parse::<u16>().ok(), "{text:?}");
            assert_eq!(text.unsigned::<u32>(), text.parse::<u32>().ok(), "{text:?}");
            assert_eq!(text.unsigned::<u64>(), text.parse::<u64>().ok(), "{text:?}");
            assert_eq!(
                text.unsigned::<usize>(),
                text.parse::<usize>().ok(),
                "{text:?}"
            );
            assert_eq!(text.signed::<i8>(), text.parse::<i8>().ok(), "{text:?}");
            assert_eq!(text.signed::<i16>(), text.parse::<i16>().ok(), "{text:?}");
            assert_eq!(text.signed::<i32>(), text.parse::<i32>().ok(), "{text:?}");
            assert_eq!(text.signed::<i64>(), text.parse::<i64>().ok(), "{text:?}");
            assert_eq!(
                text.signed::<isize>(),
                text.parse::<isize>().ok(),
                "{text:?}"
            );
        }
    }
}
