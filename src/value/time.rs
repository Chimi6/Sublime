//! Dates and times as the hub carries them (`Data::Datetime`, RFC 3339
//! text) and as the binary data formats do (seconds from an epoch).

use std::fmt::Write;

/// A date and time taken apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    /// Seconds from 1970-01-01T00:00:00, in UTC when there is an offset.
    pub seconds: i64,
    pub nanos: u32,
    /// Minutes east of UTC; `None` for a local date or time.
    pub offset: Option<i32>,
    /// The text was a date alone.
    pub date_only: bool,
}

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month = i64::from(month);
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted + 2) / 5 + 1) as u32;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// 0000-01-01T00:00:00 and 10000-01-01T00:00:00, the years RFC 3339 has.
const FIRST: i64 = -62_167_219_200;
const END: i64 = 253_402_300_800;

/// `YYYY-MM-DDTHH:MM:SS[.fraction]Z`; `None` outside the years 0 to 9999.
pub fn format_utc(seconds: i64, nanos: u32) -> Option<String> {
    if !(FIRST..END).contains(&seconds) || nanos >= 1_000_000_000 {
        return None;
    }
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let time = seconds.rem_euclid(86_400);
    let mut text = format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
        time / 3600,
        time / 60 % 60,
        time % 60
    );
    if nanos != 0 {
        let _ = write!(text, ".{nanos:09}");
        while text.ends_with('0') {
            text.pop();
        }
    }
    text.push('Z');
    Some(text)
}

/// The date `days` after 1970-01-01, as `YYYY-MM-DD`.
pub fn format_date(days: i64) -> Option<String> {
    let seconds = days.checked_mul(86_400)?;
    let mut text = format_utc(seconds, 0)?;
    text.truncate(10);
    Some(text)
}

/// The number `count` digits at `at` spell.
fn digits(bytes: &[u8], at: usize, count: usize) -> Option<u32> {
    let part = bytes.get(at..at.checked_add(count)?)?;
    part.iter().try_fold(0u32, |number, byte| {
        byte.is_ascii_digit()
            .then(|| number * 10 + u32::from(byte - b'0'))
    })
}

fn is(bytes: &[u8], at: usize, any: &[u8]) -> Option<()> {
    any.contains(bytes.get(at)?).then_some(())
}

fn date(bytes: &[u8]) -> Option<i64> {
    let year = i64::from(digits(bytes, 0, 4)?);
    is(bytes, 4, b"-")?;
    let month = digits(bytes, 5, 2)?;
    is(bytes, 7, b"-")?;
    let day = digits(bytes, 8, 2)?;
    let days = days_from_civil(year, month, day);
    // February 30 does not survive the trip.
    (civil_from_days(days) == (year, month, day)).then_some(days)
}

/// Reads a date, or a date and time with or without an offset. A time
/// alone, and anything else, is `None`.
pub fn parse(text: &str) -> Option<Moment> {
    let bytes = text.as_bytes();
    let days = date(bytes)?;
    if bytes.len() == 10 {
        return Some(Moment {
            seconds: days * 86_400,
            nanos: 0,
            offset: None,
            date_only: true,
        });
    }
    is(bytes, 10, b"Tt ")?;
    let hour = digits(bytes, 11, 2)?;
    is(bytes, 13, b":")?;
    let minute = digits(bytes, 14, 2)?;
    is(bytes, 16, b":")?;
    let second = digits(bytes, 17, 2)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut at = 19;
    let mut nanos = 0;
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        let start = at;
        let mut scale = 100_000_000;
        while let Some(digit) = bytes.get(at).filter(|byte| byte.is_ascii_digit()) {
            nanos += u32::from(digit - b'0') * scale;
            scale /= 10;
            at += 1;
        }
        if at == start {
            return None;
        }
    }
    let offset = match bytes.get(at) {
        None => None,
        Some(b'Z' | b'z') if at + 1 == bytes.len() => Some(0),
        Some(sign @ (b'+' | b'-')) if at + 6 == bytes.len() => {
            let hours = digits(bytes, at + 1, 2)?;
            is(bytes, at + 3, b":")?;
            let minutes = digits(bytes, at + 4, 2)?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let total = (hours * 60 + minutes) as i32;
            Some(if *sign == b'-' { -total } else { total })
        }
        Some(_) => return None,
    };
    let local = days * 86_400 + i64::from(hour * 3600 + minute * 60 + second);
    Some(Moment {
        seconds: local - i64::from(offset.unwrap_or(0)) * 60,
        nanos,
        offset,
        date_only: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epochs_and_offsets() {
        assert_eq!(format_utc(0, 0).as_deref(), Some("1970-01-01T00:00:00Z"));
        assert_eq!(
            format_utc(-1, 500_000_000).as_deref(),
            Some("1969-12-31T23:59:59.5Z")
        );
        assert_eq!(format_utc(END, 0), None);
        assert_eq!(format_utc(FIRST - 1, 0), None);
        let moment = parse("2000-02-29 01:00:00.25+01:00").unwrap();
        assert_eq!(moment.seconds, 951_782_400);
        assert_eq!(moment.nanos, 250_000_000);
        assert_eq!(moment.offset, Some(60));
        assert_eq!(parse("2001-02-29"), None);
        assert_eq!(parse("07:32:00"), None);
        assert!(parse("1979-05-27T07:32:00").unwrap().offset.is_none());
        assert!(parse("1979-05-27").unwrap().date_only);
    }
}
