//! First-class war state.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::canonical_record;

use super::{FactionId, StateError};

/// A state of open war between two factions — the positive precondition that
/// legalises a kinetic action against an owned target (absence of a forbidding
/// treaty is necessary but not sufficient).
///
/// War is mutual, so the pair is stored canonically (`a <= b` by id) and
/// **identity is the unordered pair alone**: `since_tick` is excluded from
/// equality and ordering, so re-declaring an existing war neither duplicates it
/// in a set nor resets when it began.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "WarStateWire", rename_all = "camelCase")]
pub struct WarState {
    a: FactionId,
    b: FactionId,
    since_tick: i64,
}

canonical_record!(WarState as "WarState" {
    a => "a",
    b => "b",
    since_tick => "sinceTick",
});

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WarStateWire {
    a: FactionId,
    b: FactionId,
    #[serde(default)]
    since_tick: i64,
}

impl TryFrom<WarStateWire> for WarState {
    type Error = StateError;

    fn try_from(wire: WarStateWire) -> Result<Self, Self::Error> {
        Self::between(wire.a, wire.b, wire.since_tick)
    }
}

impl WarState {
    /// A war between `x` and `y` that began at `since_tick`; the pair is
    /// normalised so either argument order yields the same value.
    ///
    /// # Errors
    /// If `x == y` (a faction cannot be at war with itself) or `since_tick < 0`.
    pub fn between(x: FactionId, y: FactionId, since_tick: i64) -> Result<Self, StateError> {
        if x == y {
            return Err(StateError::invalid(format!(
                "a faction cannot be at war with itself: {x}"
            )));
        }
        if since_tick < 0 {
            return Err(StateError::invalid("WarState.sinceTick must be >= 0"));
        }
        let (a, b) = if x > y { (y, x) } else { (x, y) };
        Ok(Self { a, b, since_tick })
    }

    /// The belligerent with the smaller id.
    #[must_use]
    pub fn a(&self) -> &FactionId {
        &self.a
    }

    /// The belligerent with the larger id.
    #[must_use]
    pub fn b(&self) -> &FactionId {
        &self.b
    }

    /// Tick the war began.
    #[must_use]
    pub fn since_tick(&self) -> i64 {
        self.since_tick
    }

    /// True iff `faction` is one of the two belligerents.
    #[must_use]
    pub fn involves(&self, faction: &FactionId) -> bool {
        self.a == *faction || self.b == *faction
    }

    /// True iff this war is exactly between `x` and `y` (either order).
    #[must_use]
    pub fn is_between(&self, x: &FactionId, y: &FactionId) -> bool {
        (self.a == *x && self.b == *y) || (self.a == *y && self.b == *x)
    }
}

impl PartialEq for WarState {
    fn eq(&self, other: &Self) -> bool {
        self.a == other.a && self.b == other.b
    }
}

impl Eq for WarState {}

impl Ord for WarState {
    fn cmp(&self, other: &Self) -> Ordering {
        self.a.cmp(&other.a).then_with(|| self.b.cmp(&other.b))
    }
}

impl PartialOrd for WarState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> FactionId {
        FactionId::new(s)
    }

    #[test]
    fn pair_is_canonical_and_identity_ignores_start_tick() {
        let w1 = WarState::between(id("zeta"), id("alpha"), 3).unwrap();
        let w2 = WarState::between(id("alpha"), id("zeta"), 9).unwrap();
        assert_eq!(w1.a(), &id("alpha"));
        assert_eq!(w1.b(), &id("zeta"));
        assert_eq!(w1, w2, "same unordered pair is the same war");
        assert_eq!(w1.since_tick(), 3);
        assert!(w1.involves(&id("zeta")) && !w1.involves(&id("beta")));
        assert!(w1.is_between(&id("zeta"), &id("alpha")));
    }

    #[test]
    fn self_war_and_negative_tick_are_rejected() {
        assert!(WarState::between(id("a"), id("a"), 0).is_err());
        assert!(WarState::between(id("a"), id("b"), -1).is_err());
    }

    #[test]
    fn deserialisation_normalises_and_validates() {
        let w: WarState = serde_json::from_str(r#"{"a":"z","b":"a","sinceTick":3}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&w).unwrap(),
            r#"{"a":"a","b":"z","sinceTick":3}"#
        );
        assert!(serde_json::from_str::<WarState>(r#"{"a":"z","b":"z","sinceTick":3}"#).is_err());
    }
}
