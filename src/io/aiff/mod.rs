//! AIFF and AIFF-C: Apple's interchange file, big-endian chunks in a
//! `FORM`. Integer PCM of 1 to 32 bits (big-endian, and AIFF-C's
//! little-endian `sowt`), AIFF-C floats (`fl32`, `fl64`), the 80-bit
//! extended sample rate, tags in the `NAME`, `AUTH`, `(c) ` and `ANNO`
//! text chunks and an `ID3 ` chunk. Knows nothing of conversion:
//! `read_aiff` fills an `AudioSink`, `AiffWriter` is one.

pub mod locate;
mod reader;
mod writer;

pub use reader::read_aiff;
pub use writer::AiffWriter;

use crate::audio::TagKey;

/// The text chunks and the fields they are.
const TEXT_CHUNKS: [(&[u8; 4], TagKey); 4] = [
    (b"NAME", TagKey::Title),
    (b"AUTH", TagKey::Artist),
    (b"(c) ", TagKey::Copyright),
    (b"ANNO", TagKey::Comment),
];

/// AIFF-C's version stamp, the only one there has been.
const AIFC_VERSION: u32 = 0xA280_5140;

/// A sample rate from the 80-bit extended float AIFF stores it in;
/// `None` when it is not a positive finite number.
fn rate_from_extended(bytes: &[u8; 10]) -> Option<f64> {
    let exponent = i32::from(u16::from_be_bytes([bytes[0], bytes[1]]) & 0x7FFF);
    let negative = bytes[0] & 0x80 != 0;
    let mut mantissa_bytes = [0u8; 8];
    mantissa_bytes.copy_from_slice(&bytes[2..]);
    let mantissa = u64::from_be_bytes(mantissa_bytes);
    if negative || mantissa == 0 || exponent == 0x7FFF {
        return None;
    }
    // The mantissa has its integer bit: value = mantissa * 2^(e - 16383 - 63).
    let power = exponent - 16383 - 63;
    let rate = mantissa as f64 * 2f64.powi(power);
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

/// A whole sample rate as an 80-bit extended float.
fn rate_to_extended(rate: u32) -> [u8; 10] {
    let mut bytes = [0u8; 10];
    if rate == 0 {
        return bytes;
    }
    let leading = rate.leading_zeros();
    let exponent = (16383 + 31 - leading) as u16;
    let mantissa = u64::from(rate) << (32 + leading);
    bytes[..2].copy_from_slice(&exponent.to_be_bytes());
    bytes[2..].copy_from_slice(&mantissa.to_be_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_round_trip_through_the_extended_float() {
        for rate in [
            1u32,
            8000,
            22050,
            44100,
            48000,
            96000,
            192_000,
            2_822_400,
            u32::MAX,
        ] {
            let extended = rate_to_extended(rate);
            assert_eq!(
                rate_from_extended(&extended),
                Some(f64::from(rate)),
                "{rate}"
            );
        }
        // 44100 as every AIFF writes it.
        let known = [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0];
        assert_eq!(rate_to_extended(44100), known);
        // The old Macintosh rate, 22254.54545...
        let mac = [0x40, 0x0D, 0xAD, 0xDD, 0x17, 0x45, 0xD1, 0x45, 0xD1, 0x74];
        let rate = rate_from_extended(&mac).unwrap();
        assert!((rate - 22_254.545_454).abs() < 0.001);
    }

    #[test]
    fn rates_that_are_not_rates_are_refused() {
        assert_eq!(rate_from_extended(&[0; 10]), None);
        assert_eq!(
            rate_from_extended(&[0x7F, 0xFF, 0x80, 0, 0, 0, 0, 0, 0, 0]),
            None
        );
        assert_eq!(
            rate_from_extended(&[0xC0, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]),
            None
        );
    }
}
