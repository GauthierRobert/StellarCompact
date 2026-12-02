//! Seed derivation: folds `(gameSeed, tick, localSalt)` into one stream seed.

use super::{DeterministicRng, SaltDomain};

/// SplitMix64 stream constant: the 64-bit golden-ratio odd word.
pub(super) const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;
const MIX_A: u64 = 0xBF58_476D_1CE4_E5B9;
const MIX_B: u64 = 0x94D0_49BB_1331_11EB;

/// SplitMix64 finaliser on raw bits.
pub(super) const fn mix_bits(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(MIX_A);
    z = (z ^ (z >> 27)).wrapping_mul(MIX_B);
    z ^ (z >> 31)
}

/// SplitMix64 finaliser: avalanches one 64-bit word into a uniformly
/// distributed 64-bit hash. Pure and stateless.
#[must_use]
pub const fn mix(z: i64) -> i64 {
    mix_bits(z.cast_unsigned()).cast_signed()
}

/// Derives the stream seed for one use-site.
///
/// A bare XOR of the three components would leave adjacent ticks or neighbouring
/// salts visibly correlated, so each component is avalanched first and folded
/// onto a cursor that advances by the golden-ratio stride per component, then
/// finalised once more. Component *position* matters: `derive(a, b, c)` differs
/// from any permutation of the same values.
#[must_use]
pub const fn derive(game_seed: i64, tick: i64, local_salt: i64) -> i64 {
    let mut h = GOLDEN;
    h = h.wrapping_add(GOLDEN);
    h = mix_bits(h ^ mix_bits(game_seed.cast_unsigned()));
    h = h.wrapping_add(GOLDEN);
    h = mix_bits(h ^ mix_bits(tick.cast_unsigned()));
    h = h.wrapping_add(GOLDEN);
    h = mix_bits(h ^ mix_bits(local_salt.cast_unsigned()));
    mix_bits(h).cast_signed()
}

/// Derives the stream seed from a typed salt domain and a numeric call-site key
/// (battle id, operation id, ...).
#[must_use]
pub const fn derive_for(game_seed: i64, tick: i64, domain: SaltDomain, key: i64) -> i64 {
    derive(game_seed, tick, domain.salt(key))
}

/// Constructs the generator for one use-site in a single step — the call most
/// resolver steps use.
#[must_use]
pub const fn rng(game_seed: i64, tick: i64, domain: SaltDomain, key: i64) -> DeterministicRng {
    DeterministicRng::from_seed(derive_for(game_seed, tick, domain, key))
}
