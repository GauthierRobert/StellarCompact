//! Reference-platform numeric semantics the resolution arithmetic depends on.
//!
//! Recorded replays were produced under these exact rules, so every place the
//! resolver clamps, rounds, compares or tests a float for equality goes through
//! this module rather than through the (subtly different) `f64` std methods.

use std::cmp::Ordering;

use crate::state::ResourceBundle;

/// `Math.max(double, double)`: NaN if either argument is NaN; `+0.0` beats `-0.0`.
#[must_use]
pub(crate) fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() && b.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else if a > b {
        a
    } else {
        b
    }
}

/// `Math.min(double, double)`: NaN if either argument is NaN; `-0.0` beats `+0.0`.
#[must_use]
pub(crate) fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() || b.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else if a < b {
        a
    } else {
        b
    }
}

/// `Math.round(double)`: the closest `i64`, ties towards positive infinity,
/// saturating at the `i64` range, `0` for NaN.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating float-to-int is the defined behaviour"
)]
pub(crate) fn round(x: f64) -> i64 {
    if x.is_nan() {
        return 0;
    }
    let floor = libm::floor(x);
    let rounded = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    rounded as i64
}

/// `(int) Math.round(double)`: [`round`] narrowed by discarding the high bits.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "narrowing discards the high bits, as the rules define"
)]
pub(crate) fn round_to_i32(x: f64) -> i32 {
    round(x) as i32
}

/// `(int) Math.ceil(double)`: saturating, `0` for NaN.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating float-to-int is the defined behaviour"
)]
pub(crate) fn ceil_to_i32(x: f64) -> i32 {
    libm::ceil(x) as i32
}

/// `(long) Math.ceil(double)`: saturating, `0` for NaN.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating float-to-int is the defined behaviour"
)]
pub(crate) fn ceil_to_i64(x: f64) -> i64 {
    libm::ceil(x) as i64
}

/// `(long) Math.floor(double)`: saturating, `0` for NaN.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating float-to-int is the defined behaviour"
)]
pub(crate) fn floor_to_i64(x: f64) -> i64 {
    libm::floor(x) as i64
}

/// An `i64` widened to `f64` (round-to-nearest-even), as in mixed arithmetic.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "integer-to-float widening is the defined behaviour"
)]
pub(crate) fn long_to_f64(v: i64) -> f64 {
    v as f64
}

/// A collection size widened to `f64`.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "integer-to-float widening is the defined behaviour"
)]
pub(crate) fn len_to_f64(v: usize) -> f64 {
    v as f64
}

fn ordering_bits(v: f64) -> i64 {
    if v.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        v.to_bits().cast_signed()
    }
}

/// `Double.compare`: a total order with `-0.0 < +0.0` and NaN above everything
/// (all NaNs equal).
#[must_use]
pub(crate) fn double_cmp(a: f64, b: f64) -> Ordering {
    if a < b {
        Ordering::Less
    } else if a > b {
        Ordering::Greater
    } else {
        ordering_bits(a).cmp(&ordering_bits(b))
    }
}

/// `Double.equals`: bitwise equality with every NaN equal (so `-0.0 != +0.0`).
#[must_use]
pub(crate) fn double_eq(a: f64, b: f64) -> bool {
    ordering_bits(a) == ordering_bits(b)
}

/// Record equality of two bundles ([`double_eq`] per component).
#[must_use]
pub(crate) fn bundle_eq(a: ResourceBundle, b: ResourceBundle) -> bool {
    double_eq(a.energy, b.energy)
        && double_eq(a.minerals, b.minerals)
        && double_eq(a.food, b.food)
        && double_eq(a.tech, b.tech)
        && double_eq(a.influence, b.influence)
}

/// True iff the bundle is exactly the all-`+0.0` bundle.
#[must_use]
pub(crate) fn is_zero_bundle(b: ResourceBundle) -> bool {
    bundle_eq(b, ResourceBundle::ZERO)
}

/// The bundle with every component floored at zero ([`max`] semantics).
#[must_use]
pub(crate) fn floor_at_zero(b: ResourceBundle) -> ResourceBundle {
    ResourceBundle::new(
        max(0.0, b.energy),
        max(0.0, b.minerals),
        max(0.0, b.food),
        max(0.0, b.tech),
        max(0.0, b.influence),
    )
}

/// `v` clamped into `[0, 1]`; NaN stays NaN.
#[must_use]
pub(crate) fn clamp01(v: f64) -> f64 {
    if v < 0.0 { 0.0 } else { min(v, 1.0) }
}

/// The identity mixed into every battle / operation key:
/// `base ^ rotl(gameSeed, 17) ^ rotl(tick, 33)`.
#[must_use]
pub(crate) const fn mix_id(base: i64, game_seed: i64, tick: i64) -> i64 {
    base ^ game_seed.rotate_left(17) ^ tick.rotate_left(33)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_and_min_follow_the_reference_zero_and_nan_rules() {
        assert!(max(0.0, f64::NAN).is_nan());
        assert!(min(f64::NAN, 1.0).is_nan());
        assert!(max(0.0, -0.0).is_sign_positive());
        assert!(max(-0.0, -0.0).is_sign_negative());
        assert!(min(0.0, -0.0).is_sign_negative());
        assert_eq!(max(-3.0, 2.0), 2.0);
        assert_eq!(min(-3.0, 2.0), -3.0);
    }

    #[test]
    fn round_is_half_up_and_saturating() {
        assert_eq!(round(0.5), 1);
        assert_eq!(round(-0.5), 0);
        assert_eq!(round(-2.5), -2);
        assert_eq!(round(2.5), 3);
        assert_eq!(round(0.499_999_999_999_999_94), 0);
        assert_eq!(round(f64::NAN), 0);
        assert_eq!(round(1e300), i64::MAX);
        assert_eq!(round(-1e300), i64::MIN);
        assert_eq!(round(9_007_199_254_740_993.0), 9_007_199_254_740_992);
        assert_eq!(round_to_i32(4_294_967_298.0), 2);
    }

    #[test]
    fn compare_and_equals_are_total() {
        assert_eq!(double_cmp(-0.0, 0.0), Ordering::Less);
        assert_eq!(double_cmp(f64::NAN, f64::INFINITY), Ordering::Greater);
        assert_eq!(double_cmp(f64::NAN, -f64::NAN), Ordering::Equal);
        assert_eq!(double_cmp(1.0, 1.0), Ordering::Equal);
        assert!(double_eq(f64::NAN, f64::NAN));
        assert!(!double_eq(0.0, -0.0));
        assert!(!is_zero_bundle(ResourceBundle::new(
            -0.0, 0.0, 0.0, 0.0, 0.0
        )));
        assert!(clamp01(f64::NAN).is_nan());
        assert_eq!(clamp01(1.5), 1.0);
        assert_eq!(clamp01(-1.5), 0.0);
    }
}
