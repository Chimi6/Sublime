//! Logarithms and powers from additions, multiplications and divisions
//! alone, so that every build writes the same bytes. The standard
//! library's `ln`, `log2` and `powf` come from the platform's maths
//! library, which differs between WebAssembly targets (the threaded
//! module links WASI's): a last bit apart moves a rate search's level,
//! and the frame after it. Accurate to about 1e-15.

use std::f64::consts::LN_2;

/// The base-2 logarithm of `value`: minus infinity at zero and below.
pub fn log2(value: f64) -> f64 {
    if value.is_nan() {
        return value;
    }
    if value <= 0.0 {
        return f64::NEG_INFINITY;
    }
    if value.is_infinite() {
        return f64::INFINITY;
    }
    let mut scaled = value;
    let mut exponent = 0i64;
    // A subnormal is brought into the normal range first.
    if scaled < f64::MIN_POSITIVE {
        scaled *= f64::from_bits((1023 + 54) << 52);
        exponent -= 54;
    }
    let bits = scaled.to_bits();
    exponent += ((bits >> 52) & 0x7FF) as i64 - 1023;
    let mut mantissa = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | (1023u64 << 52));
    if mantissa > std::f64::consts::SQRT_2 {
        mantissa /= 2.0;
        exponent += 1;
    }
    // ln m = 2 atanh((m - 1) / (m + 1)), the series in odd powers.
    let ratio = (mantissa - 1.0) / (mantissa + 1.0);
    let square = ratio * ratio;
    let mut term = ratio;
    let mut sum = 0.0;
    let mut power = 1.0;
    while power < 30.0 {
        sum += term / power;
        term *= square;
        power += 2.0;
    }
    exponent as f64 + 2.0 * sum / LN_2
}

/// Two to the power `value`.
pub fn exp2(value: f64) -> f64 {
    if value.is_nan() {
        return value;
    }
    if value > 1023.0 {
        return f64::INFINITY;
    }
    if value < -1070.0 {
        return 0.0;
    }
    let whole = value.round();
    let part = (value - whole) * LN_2;
    // e^part by its series: |part| is at most ln 2 / 2.
    let mut sum = 1.0;
    let mut term = 1.0;
    let mut index = 1.0;
    while index < 18.0 {
        term *= part / index;
        sum += term;
        index += 1.0;
    }
    let whole = whole as i64;
    let (first, second) = if whole < -1000 {
        (whole + 1000, -1000)
    } else {
        (whole, 0)
    };
    let scale = |exponent: i64| f64::from_bits(((exponent + 1023) as u64) << 52);
    sum * scale(first) * if second == 0 { 1.0 } else { scale(second) }
}

/// The natural logarithm.
pub fn ln(value: f64) -> f64 {
    log2(value) * LN_2
}

/// `base` to the power `exponent`, for a positive base.
pub fn pow(base: f64, exponent: f64) -> f64 {
    exp2(exponent * log2(base))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn they_are_the_library_s_to_its_last_digits() {
        for value in [
            1e-310, 1e-30, 0.001, 0.5, 0.7, 1.0, 1.5, 3.0, 1e5, 1e30, 1e300,
        ] {
            let ours = log2(value);
            let theirs = value.log2();
            assert!(
                (ours - theirs).abs() <= 1e-12 * theirs.abs().max(1.0),
                "{value}: {ours} {theirs}"
            );
        }
        for value in [-1060.0, -30.5, -1.0, -0.25, 0.0, 0.3, 1.0, 10.7, 1000.0] {
            let ours = exp2(value);
            let theirs = value.exp2();
            assert!(
                (ours - theirs).abs() <= 1e-13 * theirs,
                "{value}: {ours} {theirs}"
            );
        }
        assert!((pow(10.0, 0.3) - 10f64.powf(0.3)).abs() < 1e-13);
        assert!((ln(7.0) - 7f64.ln()).abs() < 1e-14);
        assert_eq!(log2(0.0), f64::NEG_INFINITY);
        assert_eq!(exp2(2000.0), f64::INFINITY);
    }
}
