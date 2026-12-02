//! Seeded, replay-stable randomness — the engine's only source of chance.
//!
//! Every roll is keyed by `(gameSeed, tick, localSalt)`:
//!
//! ```
//! use stellar_engine::rng::{SaltDomain, rng};
//! let mut roll = rng(0x0123_4567_89AB_CDEF, 7, SaltDomain::Combat, 42);
//! let variance = roll.next_double();
//! assert!((0.0..1.0).contains(&variance));
//! ```
//!
//! The generator is a SplitMix64 the engine owns end to end, so its bit output is
//! a closed-form function of the seed on every platform. The algorithm, the
//! derivation fold and the [`SaltDomain`] tags are part of the replay contract
//! and are pinned by golden vectors shared with the original Java engine; seeds
//! and draws are `i64`/`i32` so those vectors read identically in both.

mod deterministic;
mod salt;
mod seed;

pub use deterministic::{DeterministicRng, RngError};
pub use salt::SaltDomain;
pub use seed::{derive, derive_for, mix, rng};
