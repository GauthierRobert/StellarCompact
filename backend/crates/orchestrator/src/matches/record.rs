//! The replayable record of a match.

use serde::{Deserialize, Serialize};

use stellar_engine::resolve::{PublicEvent, SubmittedAction};
use stellar_engine::state::GameState;

/// Why a match ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Outcome {
    /// A victory condition fired and the resolver concluded the match.
    Victory,
    /// The tick budget ran out first.
    TickLimit,
}

/// One resolved tick: the replay input (`actions`) and its witnesses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TickRecord {
    /// The absolute tick the batch resolved on.
    pub tick: i64,
    /// The validated actions submitted that tick, by faction id then submission
    /// order. Empty when every faction held.
    pub actions: Vec<SubmittedAction>,
    /// Canonical SHA-256 of the post-resolution state.
    pub state_hash: String,
    /// The public events the tick emitted, in order.
    pub events: Vec<PublicEvent>,
}

/// `(game seed, per-tick action log)` plus the hash and event witnesses and the
/// snapshot the run ended on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchRecord {
    /// The match seed; replay must use the same value.
    pub game_seed: i64,
    /// Name of the balance profile the match ran under.
    pub profile_name: String,
    /// One record per resolved tick, in tick order.
    pub ticks: Vec<TickRecord>,
    /// The snapshot the run ended on.
    pub final_state: GameState,
    /// Why it ended.
    pub outcome: Outcome,
}

impl MatchRecord {
    /// Number of resolved ticks.
    #[must_use]
    pub fn tick_count(&self) -> usize {
        self.ticks.len()
    }

    /// The per-tick state hashes, in tick order.
    pub fn per_tick_hashes(&self) -> impl Iterator<Item = &str> + '_ {
        self.ticks.iter().map(|t| t.state_hash.as_str())
    }

    /// The action log: one validated batch per tick, in tick order.
    pub fn action_log(&self) -> impl Iterator<Item = &[SubmittedAction]> + '_ {
        self.ticks.iter().map(|t| t.actions.as_slice())
    }

    /// Every event of the match, in tick then emission order.
    pub fn event_log(&self) -> impl Iterator<Item = &PublicEvent> + '_ {
        self.ticks.iter().flat_map(|t| t.events.iter())
    }
}
