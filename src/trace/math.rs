//! The functions tracing needs beyond a processor's own arithmetic, made
//! of that alone. The standard library takes them from the platform, whose
//! last digits differ between one and another, and a picture is to trace
//! into the same drawing on the command line and in every module.

use crate::draw::geom::Point;

/// The cube root of a number from 0 up.
pub fn cube_root(value: f32) -> f32 {
    if value <= 0.0 {
        return 0.0;
    }
    // A third of the exponent, near enough for three steps of Newton's.
    let mut root = f32::from_bits(value.to_bits() / 3 + 0x2A51_19F2);
    for _ in 0..3 {
        root -= (root * root * root - value) / (3.0 * root * root);
    }
    root
}

/// `value` to the power 2.4, for one from 0 to 1.
pub fn to_the_2_4(value: f64) -> f64 {
    let square = value * value;
    // The fifth root of the square, from above.
    let mut root = 1.0;
    for _ in 0..40 {
        let fourth = root * root * root * root;
        root = (4.0 * root + square / fourth) / 5.0;
    }
    square * root
}

pub const LN_2: f64 = std::f64::consts::LN_2;
pub const LN_6: f64 = 1.791_759_469_228_055;

/// e to a small power.
pub fn exponential(power: f64) -> f64 {
    let part = power / 16.0;
    let mut term = 1.0;
    let mut sum = 1.0;
    for step in 1..=14 {
        term *= part / f64::from(step);
        sum += term;
    }
    for _ in 0..4 {
        sum *= sum;
    }
    sum
}

/// The angle whose sine and cosine are as these two, in radians.
pub fn angle(sine: f64, cosine: f64) -> f64 {
    let (across, up) = (cosine.abs(), sine.abs());
    let (small, large) = (across.min(up), across.max(up));
    if large <= 0.0 {
        return 0.0;
    }
    // Halved twice, the tangent is small enough for a few terms.
    let halved = |tangent: f64| tangent / (1.0 + (1.0 + tangent * tangent).sqrt());
    let tangent = halved(halved(small / large));
    let square = tangent * tangent;
    let mut sum = 0.0;
    for odd in [13.0, 11.0, 9.0, 7.0, 5.0, 3.0, 1.0] {
        sum = 1.0 / odd - square * sum;
    }
    let mut found = 4.0 * tangent * sum;
    if up > across {
        found = std::f64::consts::FRAC_PI_2 - found;
    }
    if cosine < 0.0 {
        found = std::f64::consts::PI - found;
    }
    if sine < 0.0 { -found } else { found }
}

/// How long a vector is.
pub fn size_of(vector: Point) -> f64 {
    vector.dot(vector).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn they_are_the_functions_they_stand_for() {
        for step in 0..=1000 {
            let value = f64::from(step) / 1000.0;
            assert!(
                (to_the_2_4(value) - value.powf(2.4)).abs() < 1e-12,
                "{value}"
            );
            let root = f64::from(cube_root(value as f32));
            assert!((root - value.cbrt()).abs() < 1e-6, "{value}");
            let power = 5.0 * value - 2.5;
            assert!((exponential(power) / power.exp() - 1.0).abs() < 1e-12);
            let turn = 6.2 * value - 3.1;
            let (sine, cosine) = turn.sin_cos();
            assert!((angle(sine, cosine) - turn).abs() < 1e-9, "{turn}");
        }
        assert!((LN_6 - 6f64.ln()).abs() < 1e-15);
        assert_eq!(size_of(Point::new(3.0, 4.0)), 5.0);
    }
}
