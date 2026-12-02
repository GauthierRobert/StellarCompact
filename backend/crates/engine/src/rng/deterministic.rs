//! The SplitMix64 generator.

use super::seed::{GOLDEN, mix_bits};

/// A bounded draw was requested with an impossible bound.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
pub enum RngError {
    /// `bound` must be strictly positive.
    #[error("bound must be positive: {0}")]
    NonPositiveBound(i64),
    /// A range bound was NaN.
    #[error("range bounds must not be NaN")]
    NanBound,
    /// The range was inverted.
    #[error("range hi ({hi}) must be >= lo ({lo})")]
    InvertedRange {
        /// Requested lower bound.
        lo: f64,
        /// Requested upper bound.
        hi: f64,
    },
}

/// The single source of randomness in the engine: a small SplitMix64 generator
/// created per `(gameSeed, tick, localSalt)` use-site.
///
/// One 64-bit additive counter advanced by the golden-ratio constant and run
/// through a strong avalanche finaliser: no rejected states, trivially seedable,
/// and its output is a closed-form function of explicit state — identical on
/// every platform. A generator belongs to exactly one resolve step; there is no
/// global or shared instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeterministicRng {
    state: u64,
}

/// Top 53 bits scaled into a unit double: 2^-53.
const UNIT_DOUBLE_SCALE: f64 = 1.0 / 9_007_199_254_740_992.0;

impl DeterministicRng {
    /// Creates a generator from an already-derived stream seed. Prefer
    /// [`super::rng`] at call sites so the derivation is applied consistently.
    #[must_use]
    pub const fn from_seed(seed: i64) -> Self {
        Self {
            state: seed.cast_unsigned(),
        }
    }

    fn next_bits(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GOLDEN);
        mix_bits(self.state)
    }

    /// Next unsigned 32-bit word: the high half, which carries the strongest
    /// avalanche.
    fn next_u32(&mut self) -> u32 {
        (self.next_bits() >> 32) as u32
    }

    /// Advances the stream and returns the next uniformly distributed 64-bit
    /// value (full range, including negatives).
    pub fn next_long(&mut self) -> i64 {
        self.next_bits().cast_signed()
    }

    /// Returns the next 32-bit value (full range, including negatives).
    pub fn next_int(&mut self) -> i32 {
        self.next_u32().cast_signed()
    }

    /// Returns a uniform `i32` in `[0, bound)` with no modulo bias (Lemire's
    /// multiply-high method with a rejection fallback on the biased window).
    ///
    /// # Errors
    /// [`RngError::NonPositiveBound`] if `bound <= 0`.
    pub fn next_int_below(&mut self, bound: i32) -> Result<i32, RngError> {
        let Some(bound) = u32::try_from(bound).ok().filter(|b| *b > 0) else {
            return Err(RngError::NonPositiveBound(i64::from(bound)));
        };
        let bound = u64::from(bound);
        let mut m = u64::from(self.next_u32()) * bound;
        let mut low = m & 0xFFFF_FFFF;
        if low < bound {
            // Reject the low window that would otherwise be over-represented.
            let threshold = ((1_u64 << 32) - bound) % bound;
            while low < threshold {
                m = u64::from(self.next_u32()) * bound;
                low = m & 0xFFFF_FFFF;
            }
        }
        // m < 2^32 * bound <= 2^63, so the high word is < bound <= i32::MAX.
        Ok((m >> 32) as i32)
    }

    /// Returns a uniform `i64` in `[0, bound)` with no modulo bias, by rejection
    /// sampling over the largest unbiased multiple of `bound`.
    ///
    /// # Errors
    /// [`RngError::NonPositiveBound`] if `bound <= 0`.
    pub fn next_long_below(&mut self, bound: i64) -> Result<i64, RngError> {
        if bound <= 0 {
            return Err(RngError::NonPositiveBound(bound));
        }
        let bound = bound.cast_unsigned();
        // 2^64 mod bound: the size of the biased tail at the top of the range.
        let tail = bound.wrapping_neg() % bound;
        // Largest multiple of bound that fits in the unsigned 64-bit range, as a
        // wrapped value (2^64 - tail). When `tail` is zero (a power-of-two bound)
        // the whole range is unbiased and the first draw is accepted. The
        // original Java engine looped forever in that case (its limit wrapped to
        // zero); for every other bound the streams are identical.
        let unbiased_limit = tail.wrapping_neg();
        loop {
            let bits = self.next_bits();
            if tail == 0 || bits < unbiased_limit {
                return Ok((bits % bound).cast_signed());
            }
        }
    }

    /// Returns a uniform `f64` in `[0.0, 1.0)` built from the top 53 bits, so
    /// every result is exactly representable and free of rounding bias.
    pub fn next_double(&mut self) -> f64 {
        (self.next_bits() >> 11) as f64 * UNIT_DOUBLE_SCALE
    }

    /// Returns a uniform `f64` in `[lo, hi)` (exactly `lo` when `lo == hi`) — the
    /// variance-band helper combat uses.
    ///
    /// # Errors
    /// [`RngError::NanBound`] if either bound is NaN, [`RngError::InvertedRange`]
    /// if `hi < lo`. No draw is consumed on error.
    pub fn next_in_range(&mut self, lo: f64, hi: f64) -> Result<f64, RngError> {
        if lo.is_nan() || hi.is_nan() {
            return Err(RngError::NanBound);
        }
        if hi < lo {
            return Err(RngError::InvertedRange { lo, hi });
        }
        Ok(lo + (hi - lo) * self.next_double())
    }
}
