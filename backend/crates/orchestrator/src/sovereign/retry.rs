//! Backing off from actions that evidently did nothing.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use stellar_engine::action::Action;

/// What a bot remembers about one action it keeps wanting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
    /// The tick it was last submitted on.
    tick: i64,
    /// The first tick it may be submitted again.
    retry_at: i64,
    /// How many times in a row it has come back unchanged.
    streak: u32,
}

/// A bot's memory of the one-shot actions it has asked for, so it stops asking
/// for the ones that do nothing.
///
/// A bot never learns the validator's verdict: it only sees the next view. So
/// the rule is observational. Every action passed to [`admit`](Self::admit) is
/// *one-shot* — if it takes effect, the next view no longer calls for it (a
/// queued building fills its slot, a launched fleet is en route, a declared war
/// is in the view). An action the ladder wants *again*, identically, on a later
/// tick therefore had no effect: it was rejected, or it lost a resource race in
/// resolution. It is retried once on the very next tick and then after 2, 4, 8…
/// ticks, capped at [`MAX_BACKOFF_TICKS`](Self::MAX_BACKOFF_TICKS).
///
/// Within one tick the book is idempotent: a bot is asked once per negotiation
/// round and once more for the action phase with the same view, and must answer
/// the same every time.
///
/// Bounded by construction: an entry lives only while the ladder still wants
/// its action, so the book never holds more than one tick's worth of actions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RetryBook {
    asked: BTreeMap<String, Asked>,
}

impl RetryBook {
    /// The longest a bot waits before trying a so-far futile action again.
    pub const MAX_BACKOFF_TICKS: i64 = 32;

    /// An empty book.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            asked: BTreeMap::new(),
        }
    }

    /// True iff nothing is being tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.asked.is_empty()
    }

    /// Filters this tick's one-shot `wanted` actions down to those worth
    /// submitting on `tick`, in their original order, and forgets every action
    /// that is no longer wanted.
    pub fn admit(&mut self, tick: i64, wanted: Vec<Action>) -> Vec<Action> {
        let mut still_wanted = BTreeSet::new();
        let mut admitted = Vec::with_capacity(wanted.len());
        for action in wanted {
            // An `Action` is plain data with string keys: it always serialises.
            let Ok(key) = serde_json::to_string(&action) else {
                continue;
            };
            let submit = match self.asked.get_mut(&key) {
                None => {
                    self.asked.insert(
                        key.clone(),
                        Asked {
                            tick,
                            retry_at: tick.saturating_add(1),
                            streak: 0,
                        },
                    );
                    true
                }
                // Asked again for the same tick: same answer.
                Some(asked) if asked.tick == tick => true,
                Some(asked) if tick < asked.retry_at => false,
                Some(asked) => {
                    asked.streak = asked.streak.saturating_add(1);
                    let wait = 1i64
                        .checked_shl(asked.streak)
                        .map_or(Self::MAX_BACKOFF_TICKS, |w| {
                            w.clamp(1, Self::MAX_BACKOFF_TICKS)
                        });
                    asked.tick = tick;
                    asked.retry_at = tick.saturating_add(wait);
                    true
                }
            };
            still_wanted.insert(key);
            if submit {
                admitted.push(action);
            }
        }
        self.asked.retain(|key, _| still_wanted.contains(key));
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stellar_engine::state::FactionId;

    fn war(on: &str) -> Action {
        Action::DeclareWar {
            target: FactionId::new(on),
        }
    }

    fn submitted_ticks(ticks: std::ops::Range<i64>) -> Vec<i64> {
        let mut book = RetryBook::new();
        ticks
            .filter(|&tick| !book.admit(tick, vec![war("x")]).is_empty())
            .collect()
    }

    #[test]
    fn a_futile_action_is_retried_ever_more_rarely_up_to_the_cap() {
        assert_eq!(
            submitted_ticks(0..140),
            [0, 1, 3, 7, 15, 31, 63, 95, 127],
            "immediately, then after 2, 4, 8, 16 and at most 32 ticks"
        );
    }

    #[test]
    fn the_same_tick_always_gets_the_same_answer() {
        let mut book = RetryBook::new();
        for tick in 0..40 {
            let first = book.admit(tick, vec![war("x"), war("y")]);
            let memory = book.clone();
            assert_eq!(book.admit(tick, vec![war("x"), war("y")]), first);
            assert_eq!(book, memory, "re-deciding a tick leaves the memory alone");
        }
    }

    #[test]
    fn an_action_that_stops_being_wanted_is_forgotten() {
        let mut book = RetryBook::new();
        for tick in 0..10 {
            book.admit(tick, vec![war("x")]);
        }
        assert!(book.admit(10, Vec::new()).is_empty());
        assert!(book.is_empty());
        // Wanted afresh later: submitted at once.
        assert_eq!(book.admit(11, vec![war("x")]), [war("x")]);
    }

    #[test]
    fn the_book_survives_a_snapshot() {
        let mut book = RetryBook::new();
        for tick in 0..5 {
            book.admit(tick, vec![war("x")]);
        }
        let stored = serde_json::to_string(&book).unwrap();
        let mut loaded: RetryBook = serde_json::from_str(&stored).unwrap();
        assert_eq!(loaded, book);
        for tick in 5..40 {
            assert_eq!(
                loaded.admit(tick, vec![war("x")]),
                book.admit(tick, vec![war("x")])
            );
        }
    }
}
