//! Java floating-point semantics that differ from the Rust std equivalents.
//! Kept in one place so the port stays bit-identical on edge cases.

use std::cmp::Ordering;

/// `Double.compare`: numeric order, except `-0.0 < 0.0` and every NaN is equal
/// to every other NaN and greater than everything else (including `+inf`).
#[inline]
pub(crate) fn double_compare(a: f64, b: f64) -> Ordering {
    if a < b {
        Ordering::Less
    } else if a > b {
        Ordering::Greater
    } else {
        canonical_bits(a).cmp(&canonical_bits(b))
    }
}

/// `Double.doubleToLongBits`: raw bits with all NaNs collapsed to one.
#[inline]
fn canonical_bits(v: f64) -> i64 {
    if v.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        v.to_bits().cast_signed()
    }
}

/// `Math.max(double, double)` for a non-zero `b`: NaN-propagating.
#[inline]
pub(crate) fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || a > b { a } else { b }
}

/// `Math.round(double)`: `floor(x + 1/2)` computed exactly, saturating, NaN -> 0.
#[inline]
pub(crate) fn round_to_i64(x: f64) -> i64 {
    let floor = x.floor();
    // `x - floor` is exact for every finite double.
    let rounded = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    // `as` saturates and maps NaN to 0, exactly like Java's `(long)` cast.
    rounded as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_compare_matches_java() {
        assert_eq!(double_compare(-0.0, 0.0), Ordering::Less);
        assert_eq!(double_compare(1.0, 1.0), Ordering::Equal);
        assert_eq!(double_compare(f64::NAN, f64::INFINITY), Ordering::Greater);
        assert_eq!(double_compare(-f64::NAN, f64::NAN), Ordering::Equal);
        assert_eq!(double_compare(f64::NEG_INFINITY, -f64::NAN), Ordering::Less);
    }

    #[test]
    fn round_matches_java() {
        assert_eq!(round_to_i64(0.5), 1);
        assert_eq!(round_to_i64(-0.5), 0);
        assert_eq!(round_to_i64(-1.5), -1);
        assert_eq!(round_to_i64(2.5), 3);
        assert_eq!(round_to_i64(0.499_999_999_999_999_94), 0);
        assert_eq!(round_to_i64(f64::NAN), 0);
        assert_eq!(round_to_i64(1e300), i64::MAX);
    }

    #[test]
    fn max_propagates_nan() {
        assert!(max(f64::NAN, 1.0).is_nan());
        assert_eq!(max(0.5, 1.0), 1.0);
        assert_eq!(max(2.0, 1.0), 2.0);
    }
}
