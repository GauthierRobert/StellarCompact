//! The density field that gives the starfield its galactic shape: four
//! log-spiral arms riding a radial disc envelope, a central bulge and a flat
//! halo floor (the PoC's `spiralDensity` character).
//!
//! # Floating-point contract
//!
//! This is the only place the generator uses transcendental functions, and its
//! output is only ever *compared* (`roll >= density / DENSITY_PEAK`) — it never
//! becomes an emitted coordinate or attribute. So a last-bit difference between
//! maths libraries can change a result only when a 53-bit uniform roll lands
//! within an ulp or so of the threshold (odds around `1e-16` per candidate).
//!
//! The reference the server must agree with is the client, i.e. V8's `Math`:
//!
//! * `exp` and `atan2` come from the `libm` crate (never the platform libm, so
//!   results are identical on every target); on the ranges used here they are
//!   bit-identical to V8's fdlibm-derived versions.
//! * [`ln`] is a port of fdlibm's `__ieee754_log`, the algorithm V8 uses. The
//!   `libm` crate's `log` is a later reformulation that differs from it in the
//!   last bit for a few percent of inputs.
//! * [`hypot`] reproduces V8's `Math.hypot`, which is *not* a correctly rounded
//!   hypot (a C `hypot` disagrees with it in the last bit about a third of the
//!   time).
//!
//! With those three choices the whole field is bit-identical to the TypeScript
//! client; `tests/ts_parity.rs` pins that, and each primitive separately,
//! against real client output. (The retired Java module used `Math.hypot` /
//! `Math.log`, so it was itself only ulp-close to the client here.)

use std::f64::consts::PI;

use crate::constants::{
    ARM_HALF_WIDTH, ARM_LOG_BIAS, ARM_LOG_SCALE, ARM_WEIGHT, ARMS, BULGE_RADIUS, BULGE_WEIGHT,
    DISC_SCALE_LENGTH, HALO_FLOOR, R_MAX, WIND,
};
use crate::javafp;

/// Relative probability weight, in roughly `[0, 2.5)`, of a star existing at
/// `(x, y)`; exactly `0` outside the disc (`r > R_MAX`).
#[must_use]
pub fn density_at(x: f64, y: f64) -> f64 {
    let r = hypot(x, y);
    if r > R_MAX {
        return 0.0;
    }
    let radial_envelope = libm::exp(-r / DISC_SCALE_LENGTH);
    let arm = arm_strength(x, y, r);
    let bulge = bulge_strength(r);
    // Arms ride on the radial envelope; bulge and halo are additive floors so
    // the centre is always dense and inter-arm space is never empty.
    HALO_FLOOR + radial_envelope * ARM_WEIGHT * arm + bulge
}

/// Arm membership in `[0, 1]`: 1 on a crest, falling off with the squared
/// angular distance to the nearest of the [`ARMS`] log-spiral arms.
fn arm_strength(x: f64, y: f64, r: f64) -> f64 {
    if r < 1e-6 {
        return 1.0; // the centre belongs to every arm; the bulge dominates anyway
    }
    let phase = WIND * ln(javafp::max(r, 1.0) / R_MAX * ARM_LOG_SCALE + ARM_LOG_BIAS);
    let theta = libm::atan2(y, x);
    let arm_spacing = 2.0 * PI / f64::from(ARMS);
    // Angular offset from the arm centre, wrapped to the nearest arm.
    let delta = theta - phase;
    let delta = delta - arm_spacing * (delta / arm_spacing + 0.5).floor();
    libm::exp(-(delta * delta) / (2.0 * ARM_HALF_WIDTH * ARM_HALF_WIDTH))
}

/// Central bulge bump: peaks at the core, about zero beyond the bulge radius.
fn bulge_strength(r: f64) -> f64 {
    let t = r / BULGE_RADIUS;
    BULGE_WEIGHT * libm::exp(-t * t)
}

/// Two-argument `Math.hypot` exactly as V8 computes it: scale by the larger
/// magnitude, Kahan-sum the squares, take the square root and scale back.
///
/// Not correctly rounded in general (it can differ from a C `hypot` in the last
/// bit), which is precisely why it is reproduced here rather than replaced.
#[must_use]
pub fn hypot(x: f64, y: f64) -> f64 {
    if x.is_infinite() || y.is_infinite() {
        return f64::INFINITY;
    }
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    let (ax, ay) = (x.abs(), y.abs());
    let max = if ay > ax { ay } else { ax };
    if max == 0.0 {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut compensation = 0.0;
    for a in [ax, ay] {
        let n = a / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

/// Natural logarithm exactly as fdlibm's `__ieee754_log` (and therefore V8's
/// `Math.log`) computes it: reduce `x = 2^k * (1 + f)` with
/// `sqrt(2)/2 < 1 + f < sqrt(2)`, evaluate `log(1 + f)` through the degree-14
/// Remez polynomial in `s = f / (2 + f)`, and add `k * ln2` in two pieces.
#[must_use]
pub fn ln(x: f64) -> f64 {
    // fdlibm's constants, by bit pattern.
    const LN2_HI: f64 = f64::from_bits(0x3FE6_2E42_FEE0_0000); // 6.93147180369123816490e-01
    const LN2_LO: f64 = f64::from_bits(0x3DEA_39EF_3579_3C76); // 1.90821492927058770002e-10
    const TWO54: f64 = f64::from_bits(0x4350_0000_0000_0000); // 2^54
    const THIRD: f64 = f64::from_bits(0x3FD5_5555_5555_5555); // 0.33333333333333333
    const LG1: f64 = f64::from_bits(0x3FE5_5555_5555_5593); // 6.666666666666735130e-01
    const LG2: f64 = f64::from_bits(0x3FD9_9999_9997_FA04); // 3.999999999940941908e-01
    const LG3: f64 = f64::from_bits(0x3FD2_4924_9422_9359); // 2.857142874366239149e-01
    const LG4: f64 = f64::from_bits(0x3FCC_71C5_1D8E_78AF); // 2.222219843214978396e-01
    const LG5: f64 = f64::from_bits(0x3FC7_4664_96CB_03DE); // 1.818357216161805012e-01
    const LG6: f64 = f64::from_bits(0x3FC3_9A09_D078_C69F); // 1.531383769920937332e-01
    const LG7: f64 = f64::from_bits(0x3FC2_F112_DF3E_5244); // 1.479819860511658591e-01

    /// The high 32 bits of a double, as fdlibm's signed `hx`.
    fn high_word(v: f64) -> i32 {
        ((v.to_bits() >> 32) as u32).cast_signed()
    }

    let mut x = x;
    let mut hx = high_word(x);
    let mut k: i32 = 0;
    if hx < 0x0010_0000 {
        // x < 2^-1022: zero, negative, or subnormal.
        if x == 0.0 {
            return f64::NEG_INFINITY;
        }
        if hx < 0 {
            return f64::NAN;
        }
        k -= 54;
        x *= TWO54; // scale a subnormal up
        hx = high_word(x);
    }
    if hx >= 0x7ff0_0000 {
        return x + x; // inf or NaN
    }
    k += (hx >> 20) - 1023;
    hx &= 0x000f_ffff;
    let i = (hx + 0x9_5f64) & 0x10_0000;
    // Normalise x or x/2 into [sqrt(2)/2, sqrt(2)).
    let high = u64::from((hx | (i ^ 0x3ff0_0000)).cast_unsigned());
    x = f64::from_bits((high << 32) | (x.to_bits() & 0xffff_ffff));
    k += i >> 20;
    let f = x - 1.0;
    let dk = f64::from(k);

    if (0x000f_ffff & (2 + hx)) < 3 {
        // |f| < 2^-20: a short series is exact enough.
        if f == 0.0 {
            return if k == 0 {
                0.0
            } else {
                dk * LN2_HI + dk * LN2_LO
            };
        }
        let r = f * f * (0.5 - THIRD * f);
        return if k == 0 {
            f - r
        } else {
            dk * LN2_HI - ((r - dk * LN2_LO) - f)
        };
    }

    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let t1 = w * (LG2 + w * (LG4 + w * LG6));
    let t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
    let r = t2 + t1;
    if ((hx - 0x6_147a) | (0x6_b851 - hx)) > 0 {
        let hfsq = 0.5 * f * f;
        if k == 0 {
            f - (hfsq - s * (hfsq + r))
        } else {
            dk * LN2_HI - ((hfsq - (s * (hfsq + r) + dk * LN2_LO)) - f)
        }
    } else if k == 0 {
        f - s * (f - r)
    } else {
        dk * LN2_HI - ((s * (f - r) - dk * LN2_LO) - f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_outside_the_disc() {
        assert_eq!(density_at(R_MAX + 1.0, 0.0), 0.0);
        assert_eq!(density_at(800.0, 800.0), 0.0);
        assert_eq!(density_at(f64::INFINITY, 0.0), 0.0);
    }

    #[test]
    fn peaks_at_the_core_below_the_normaliser() {
        let core = density_at(0.0, 0.0);
        assert_eq!(core, HALO_FLOOR + ARM_WEIGHT + BULGE_WEIGHT);
        assert!(core < crate::constants::DENSITY_PEAK);
        assert!(density_at(600.0, 0.0) < core);
        assert!(density_at(600.0, 0.0) >= HALO_FLOOR);
    }

    #[test]
    fn ln_handles_special_values() {
        assert_eq!(ln(1.0), 0.0);
        assert_eq!(ln(0.0), f64::NEG_INFINITY);
        assert_eq!(ln(-0.0), f64::NEG_INFINITY);
        assert!(ln(-1.0).is_nan());
        assert!(ln(f64::NAN).is_nan());
        assert_eq!(ln(f64::INFINITY), f64::INFINITY);
        assert_eq!(ln(std::f64::consts::E), 1.0);
        assert_eq!(ln(2.0), std::f64::consts::LN_2);
        assert_eq!(ln(5e-324), -744.440_071_921_381_2);
        assert!((ln(1.0 + 1e-9) - 1e-9).abs() < 1e-15);
    }

    #[test]
    fn hypot_handles_special_values() {
        assert_eq!(hypot(3.0, 4.0), 5.0);
        assert_eq!(hypot(0.0, -0.0), 0.0);
        assert_eq!(hypot(f64::NAN, f64::INFINITY), f64::INFINITY);
        assert!(hypot(f64::NAN, 1.0).is_nan());
        assert_eq!(hypot(-7.5, 0.0), 7.5);
    }
}
