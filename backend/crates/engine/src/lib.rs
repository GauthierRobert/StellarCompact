//! Stellar Compact rules engine — the deterministic referee.
//!
//! Agents never mutate the game: they *propose* structured [`action`]s, and this
//! crate decides what happens. Everything here is pure: no clock, no unseeded
//! randomness, no network, no framework. The same seed and the same action log
//! always reproduce the same states, bit for bit, which is what makes matches
//! replayable, testable and fair.
//!
//! # Modules
//!
//! | module | contents |
//! |---|---|
//! | [`state`] | the authoritative snapshot ([`state::GameState`]) and its records, ids and enums |
//! | [`action`] | the closed [`action::Action`] set and the [`action::AgentResponse`] envelope |
//! | [`rng`] | the seeded SplitMix64 generator and per-domain seed derivation |
//! | [`config`] | [`config::BalanceProfile`] — every gameplay number — and its strict loader |
//! | [`hash`] | canonical text form + SHA-256 of any engine value (the replay fingerprint) |
//! | [`map`] | the hyperlane graph ([`map::LaneNetwork`]) |
//! | [`kardashev`] | captured power and Kardashev tier of a faction |
//! | [`validation`] | the accept/reject verdict vocabulary (and the validator) |
//! | [`resolve`], [`progression`], [`season`] | tick resolution, cross-match progression, season standings |
//! | [`compat`] | the few reference-platform behaviours the contracts depend on |
//!
//! # State mutation
//!
//! [`state::GameState`] is a plain owned value with public fields and ordered
//! collections (`BTreeMap`/`BTreeSet` keyed by id — iteration order is always the
//! deterministic id order; nothing in the engine iterates a hash map).
//!
//! * **The resolver owns the state it is advancing.** A tick takes the previous
//!   snapshot by value (or clones it once), mutates it in place through the
//!   public fields and the `put_*`/`declare_war` helpers, and returns it. Rust's
//!   ownership gives the "nobody else sees a half-applied tick" guarantee that
//!   the original engine obtained with immutable records and copy-on-write.
//! * **Consuming `with_*` builders** exist on the state and its records for
//!   construction and tests (`state.with_tick(8)`); they move `self`, so a caller
//!   that needs the old snapshot clones it explicitly.
//! * **Invariants are checked at the trust boundary**, not on every write:
//!   deserialising any state or action type validates it, and `validate()` can be
//!   called on a snapshot assembled in code. Ids are non-blank by construction.
//!
//! Validation and resolution take `&GameState`, `&BalanceProfile` and
//! `&LaneNetwork` side by side: the profile and the map are immutable inputs,
//! referenced by the state only by name/version.
//!
//! # Wire and hash contracts
//!
//! * JSON is camelCase with `SCREAMING_SNAKE` enum constants, ids as bare strings
//!   and actions tagged by `"type"`; unknown action types degrade to
//!   [`action::Action::Unknown`] instead of failing the whole response.
//! * The canonical hash ([`hash::sha256_hex`]) is byte-compatible with the
//!   original JVM engine, which is why numeric fields keep that engine's integer
//!   widths (`i32`/`i64`) and floats are rendered by
//!   [`compat::double_to_string`].
//! * All arithmetic that feeds state is IEEE-754 `f64` in a fixed evaluation
//!   order; transcendental functions go through `libm` so results do not depend
//!   on the host's C library.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod macros;

pub mod action;
pub mod compat;
pub mod config;
pub mod hash;
pub mod kardashev;
pub mod map;
pub mod progression;
pub mod resolve;
pub mod rng;
pub mod season;
pub mod state;
pub mod validation;

#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
