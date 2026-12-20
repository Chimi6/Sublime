//! The fixed-point arithmetic SILK is specified in (RFC 6716, section
//! 4.2, and the reference decoder's `SigProc_FIX.h`): every step rounds
//! exactly as the reference does, so the samples come out the same to
//! the bit. Sums wrap as two's complement where the reference lets
//! them (a hostile frame may overflow; it must not panic).

/// The high 16 bits of a 32-by-16-bit product: `(a * (b as i16)) >> 16`.
#[inline]
pub fn mul_wb(left: i32, right: i32) -> i32 {
    ((i64::from(left) * i64::from(right as i16)) >> 16) as i32
}

/// `sum + mul_wb(left, right)`.
#[inline]
pub fn mla_wb(sum: i32, left: i32, right: i32) -> i32 {
    sum.wrapping_add(mul_wb(left, right))
}

/// The high 32 bits of a 32-by-32-bit product, in Q16: `(a * b) >> 16`.
#[inline]
pub fn mul_ww(left: i32, right: i32) -> i32 {
    ((i64::from(left) * i64::from(right)) >> 16) as i32
}

/// `sum + mul_ww(left, right)`.
#[inline]
pub fn mla_ww(sum: i32, left: i32, right: i32) -> i32 {
    sum.wrapping_add(mul_ww(left, right))
}

/// The product of the low 16 bits of each.
#[inline]
pub fn mul_bb(left: i32, right: i32) -> i32 {
    i32::from(left as i16) * i32::from(right as i16)
}

/// `sum + mul_bb(left, right)`.
#[inline]
pub fn mla_bb(sum: i32, left: i32, right: i32) -> i32 {
    sum.wrapping_add(mul_bb(left, right))
}

/// The high 32 bits of a 64-bit product.
#[inline]
pub fn mul_high(left: i32, right: i32) -> i32 {
    ((i64::from(left) * i64::from(right)) >> 32) as i32
}

/// A right shift that rounds half up.
#[inline]
pub fn shift_round(value: i32, shift: u32) -> i32 {
    if shift == 0 {
        value
    } else if shift == 1 {
        (value >> 1) + (value & 1)
    } else {
        ((value >> (shift - 1)) + 1) >> 1
    }
}

/// `shift_round` of a 64-bit value.
#[inline]
pub fn shift_round_64(value: i64, shift: u32) -> i64 {
    if shift == 0 {
        value
    } else if shift == 1 {
        (value >> 1) + (value & 1)
    } else {
        ((value >> (shift - 1)) + 1) >> 1
    }
}

/// Clamped to 16 bits.
#[inline]
pub fn saturate_16(value: i32) -> i32 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

/// A left shift that saturates at 32 bits.
#[inline]
pub fn shift_left_saturating(value: i32, shift: u32) -> i32 {
    let shift = shift.min(31);
    let low = i32::MIN >> shift;
    let high = i32::MAX >> shift;
    value.clamp(low, high) << shift
}

/// Leading zeros of a 32-bit value: 32 for zero.
#[inline]
pub fn leading_zeros(value: i32) -> i32 {
    (value as u32).leading_zeros() as i32
}

/// `numerator / denominator` in Q`q`, to about 14 bits of precision as
/// the reference has it.
pub fn divide_q(numerator: i32, denominator: i32, q: i32) -> i32 {
    if denominator == 0 {
        return 0;
    }
    let numerator_headroom = leading_zeros(numerator.wrapping_abs()) - 1;
    let normal_numerator = numerator.wrapping_shl(numerator_headroom.max(0) as u32);
    let denominator_headroom = leading_zeros(denominator.wrapping_abs()) - 1;
    let normal_denominator = denominator.wrapping_shl(denominator_headroom.max(0) as u32);
    let high = normal_denominator >> 16;
    if high == 0 {
        return 0;
    }
    let inverse = (i32::MAX >> 2) / high;
    let mut result = mul_wb(normal_numerator, inverse);
    let correction = mul_high(normal_denominator, result).wrapping_shl(3);
    let remainder = normal_numerator.wrapping_sub(correction);
    result = mla_wb(result, remainder, inverse);
    let shift = 29 + numerator_headroom - denominator_headroom - q;
    if shift < 0 {
        shift_left_saturating(result, (-shift) as u32)
    } else if shift < 32 {
        result >> shift
    } else {
        0
    }
}

/// `1 / value` in Q`q`.
pub fn inverse_q(value: i32, q: i32) -> i32 {
    if value == 0 {
        return 0;
    }
    let headroom = leading_zeros(value.wrapping_abs()) - 1;
    let normal = value.wrapping_shl(headroom.max(0) as u32);
    let high = normal >> 16;
    if high == 0 {
        return 0;
    }
    let inverse = (i32::MAX >> 2) / high;
    let mut result = inverse.wrapping_shl(16);
    let error = ((1i32 << 29).wrapping_sub(mul_wb(normal, inverse))).wrapping_shl(3);
    result = mla_ww(result, error, inverse);
    let shift = 61 - headroom - q;
    if shift <= 0 {
        shift_left_saturating(result, (-shift) as u32)
    } else if shift < 32 {
        result >> shift
    } else {
        0
    }
}

/// The leading zeros of `value` and the seven bits after its leading one.
fn leading_zeros_and_fraction(value: i32) -> (i32, i32) {
    let zeros = leading_zeros(value);
    let rotation = 24 - zeros;
    let bits = value as u32;
    let rotated = if rotation == 0 {
        bits
    } else if rotation < 0 {
        bits.rotate_left((-rotation) as u32)
    } else {
        bits.rotate_right(rotation as u32)
    };
    (zeros, (rotated & 0x7F) as i32)
}

/// An approximate square root.
pub fn sqrt_approx(value: i32) -> i32 {
    if value <= 0 {
        return 0;
    }
    let (zeros, fraction) = leading_zeros_and_fraction(value);
    let mut root = if zeros & 1 != 0 { 32768 } else { 46214 };
    root >>= zeros >> 1;
    mla_wb(root, root, mul_bb(213, fraction))
}

/// 2 to the power `log / 128`, approximately.
pub fn log_to_linear(log_q7: i32) -> i32 {
    if log_q7 < 0 {
        return 0;
    }
    if log_q7 >= 31 << 7 {
        return i32::MAX;
    }
    let mut out = 1i32 << (log_q7 >> 7);
    let fraction = log_q7 & 0x7F;
    let curve = mla_wb(fraction, mul_bb(fraction, 128 - fraction), -174);
    if log_q7 < 2048 {
        out = out.wrapping_add(out.wrapping_mul(curve) >> 7);
    } else {
        out = out.wrapping_add((out >> 7).wrapping_mul(curve));
    }
    out
}

/// The generator the excitation's signs are scrambled with.
#[inline]
pub fn next_random(seed: i32) -> i32 {
    907_633_515i32.wrapping_add(seed.wrapping_mul(196_314_165))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_products_round_down_as_the_reference_does() {
        assert_eq!(mul_wb(0x0001_0000, 3), 3);
        assert_eq!(mul_wb(-0x0001_0000, 3), -3);
        assert_eq!(mul_wb(65535, -1), -1);
        assert_eq!(mul_ww(1 << 20, 1 << 20), 1 << 24);
        assert_eq!(shift_round(5, 1), 3);
        assert_eq!(shift_round(-5, 1), -2);
        assert_eq!(shift_round(6, 2), 2);
    }

    #[test]
    fn division_and_inversion_are_close() {
        let quotient = divide_q(1 << 16, 3 << 16, 16);
        assert!((quotient - 21845).abs() <= 2, "{quotient}");
        let inverse = inverse_q(1 << 16, 47);
        assert!(inverse >= i32::MAX - 4, "{inverse}");
        assert_eq!(log_to_linear(7 << 7), 128);
        assert_eq!(sqrt_approx(1 << 16) >> 4, 16);
    }
}
