//! Hand-authored fixtures shared by the engine's tests and by downstream crates'
//! tests (enable the `testkit` cargo feature). Never part of a production build.
//!
//! * [`validation`] — a small two-faction world with one of everything an action
//!   can reference, plus a minimal balance profile;
//! * [`resolve`] — a three-faction world for resolution tests and the profile
//!   variants they tune;
//! * [`replay`] — the golden replay scenario: a four-faction match that touches
//!   every resolution step, and the loop that replays it;
//! * [`samples`] — a representative snapshot and agent response whose wire form
//!   and canonical hash were recorded from the original JVM engine.

pub mod replay;
pub mod resolve;
pub mod samples;
pub mod validation;

use std::collections::BTreeMap;

/// Builds a `String`-keyed table from literal pairs.
#[must_use]
pub fn table<V, const N: usize>(entries: [(&str, V); N]) -> BTreeMap<String, V> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect()
}

/// `profile` without the settlers' subsistence yield and without a storage
/// cap, so a scenario's stockpiles move only by what the scenario builds,
/// orders and fights. For tests that pin the arithmetic of one rule.
#[must_use]
pub fn without_subsistence(
    mut profile: crate::config::BalanceProfile,
) -> crate::config::BalanceProfile {
    profile.colonisation.system_base_yield = crate::state::ResourceBundle::ZERO;
    profile.colonisation.storage_per_system = 0.0;
    profile
}
