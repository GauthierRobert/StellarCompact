//! Stateless deterministic mixing for the procedural galaxy.
//!
//! Every random-looking quantity (a cell's candidate count, a star's offset,
//! its id, its spectral class...) is a closed-form hash of
//! `(gameSeed, coords, salt)`. There is no RNG object and no state, so the same
//! inputs give the same bits on every call, platform and language.
//!
//! The mixer is the SplitMix64 finaliser over wrapping `u64` arithmetic. This
//! is exactly Java's signed `long` arithmetic with `>>>` (two's complement makes
//! wrapping add/multiply sign-agnostic) and the TypeScript client's `BigInt`
//! arithmetic masked to 64 bits. Signed inputs (cell coordinates, candidate
//! indices) must be sign-extended to 64 bits before mixing — see [`signed`].

/// SplitMix64 increment: the 64-bit golden-ratio odd constant.
const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;
const MIX_A: u64 = 0xBF58_476D_1CE4_E5B9;
const MIX_B: u64 = 0x94D0_49BB_1331_11EB;

/// `2^-53`: scales the top 53 hash bits into `[0, 1)`.
const UNIT_SCALE: f64 = 1.0 / 9_007_199_254_740_992.0;

/// SplitMix64 finaliser: avalanches one 64-bit word into a well-distributed hash.
#[inline]
#[must_use]
pub const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(MIX_A);
    z = (z ^ (z >> 27)).wrapping_mul(MIX_B);
    z ^ (z >> 31)
}

/// Folds an ordered list of 64-bit inputs into one hash by chaining the
/// finaliser while advancing a SplitMix64 cursor, so both argument order and
/// position matter (`combine([a, b]) != combine([b, a])`).
#[inline]
#[must_use]
pub const fn combine<const N: usize>(values: [u64; N]) -> u64 {
    let mut h = GOLDEN;
    let mut i = 0;
    while i < N {
        h = h.wrapping_add(GOLDEN);
        h = mix(h ^ mix(values[i]));
        i += 1;
    }
    mix(h)
}

/// Sign-extends a signed input to the 64-bit word [`combine`] mixes — how Java
/// widens an `int`/`long` argument and how the client applies `BigInt.asUintN`.
#[inline]
#[must_use]
pub const fn signed(v: i64) -> u64 {
    v.cast_unsigned()
}

/// Maps a hash to a uniform double in `[0, 1)` using its top 53 bits (the
/// mantissa width), so the conversion and the scaling are both exact.
#[inline]
#[must_use]
pub const fn to_unit_f64(hash: u64) -> f64 {
    (hash >> 11) as f64 * UNIT_SCALE
}

/// An independent uniform `[0, 1)` roll for `salt`, keyed off a base hash.
#[inline]
#[must_use]
pub const fn unit(base_hash: u64, salt: Salt) -> f64 {
    to_unit_f64(combine([base_hash, salt.value()]))
}

/// Per-quantity local salts: each derived value draws from its own
/// decorrelated stream off the same base hash (so a star's x offset is
/// independent of its y offset, and so on).
///
/// Ordinals are part of the determinism contract shared with the client
/// (`docs/specs/procedural-catalog-algorithm.md` section 3): append only, never
/// reorder or renumber.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Salt {
    /// Number of candidate stars in a cell.
    CellCount = 0,
    /// A candidate star's x offset within its cell.
    StarX = 1,
    /// A candidate star's y offset within its cell.
    StarY = 2,
    /// Acceptance roll compared against the local density.
    DensityAccept = 3,
    /// An accepted star's stable id.
    StarId = 4,
    /// A star's spectral class roll.
    SpectralClass = 5,
    /// A star's brightness roll within its class band.
    Brightness = 6,
    /// A star's size roll within its class band.
    StarSize = 7,
    /// Number of planets in a system.
    PlanetCount = 8,
    /// A planet's biome roll.
    Biome = 9,
    /// A planet's size-class roll.
    PlanetSize = 10,
    /// A planet's slot-count roll within its size band.
    SlotCount = 11,
    /// Lane-graph ordering tiebreak for exactly equal distances.
    LaneTiebreak = 12,
    /// Home-placement selection order within a fairness band.
    HomeTiebreak = 13,
}

impl Salt {
    /// Offset away from zero so the first ordinal still perturbs the mix.
    const BASE: u64 = 0x51A1;

    /// The stable value mixed into the hash: `0x51A1 + ordinal`.
    #[inline]
    #[must_use]
    pub const fn value(self) -> u64 {
        Self::BASE + self as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_is_pure_and_order_sensitive() {
        assert_eq!(combine([1, 2, 3]), combine([1, 2, 3]));
        assert_ne!(combine([1, 2, 3]), combine([3, 2, 1]));
    }

    #[test]
    fn unit_doubles_stay_in_range() {
        for i in 0..10_000u64 {
            let u = to_unit_f64(mix(i));
            assert!((0.0..1.0).contains(&u), "out of range: {u}");
        }
        assert_eq!(to_unit_f64(0), 0.0);
        assert!(to_unit_f64(u64::MAX) < 1.0);
        assert!(to_unit_f64(u64::MAX) > 0.999);
    }

    #[test]
    fn unit_doubles_are_roughly_uniform() {
        let mut buckets = [0i32; 10];
        let n = 100_000;
        for i in 0..n {
            let u = to_unit_f64(combine([0xAB_CDEF, i]));
            buckets[(u * 10.0) as usize] += 1;
        }
        let expected = (n / 10) as i32;
        for b in buckets {
            assert!(
                (b - expected).abs() < expected / 10,
                "bucket skew too high: {b} vs {expected}"
            );
        }
    }

    #[test]
    fn salt_values_are_pinned() {
        assert_eq!(Salt::CellCount.value(), 0x51A1);
        assert_eq!(Salt::StarSize.value(), 0x51A1 + 7);
        assert_eq!(Salt::HomeTiebreak.value(), 0x51A1 + 13);
    }

    #[test]
    fn negative_inputs_are_sign_extended() {
        assert_eq!(signed(-1), u64::MAX);
        assert_eq!(signed(i64::from(-7i32)), 0xFFFF_FFFF_FFFF_FFF9);
    }
}
