//! Re-resolving a recorded match into a seekable timeline.

use stellar_engine::config::BalanceProfile;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{PublicEvent, Resolver};
use stellar_engine::state::GameState;

use super::{MatchRecord, advance};

/// A replay did not reproduce the recorded match.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplayError {
    /// A re-derived state hash differs from the recorded witness: the log, the
    /// starting snapshot, the profile or the lane network is not the one the
    /// match ran with.
    #[error("replay diverged at tick {tick}:\n  recorded = {recorded}\n  replay   = {replayed}")]
    Diverged {
        /// The first diverging tick.
        tick: i64,
        /// The recorded hash.
        recorded: String,
        /// The hash the replay produced.
        replayed: String,
    },
}

/// One resolved tick of a replay.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// The absolute tick.
    pub tick: i64,
    /// The post-resolution snapshot at that tick.
    pub state: GameState,
    /// The events the tick emitted, in order.
    pub events: Vec<PublicEvent>,
    /// Canonical hash of `state` (equal to the recorded witness).
    pub state_hash: String,
}

/// A recorded match folded once into per-tick [`Frame`]s, so any tick can be
/// looked up directly. Building it re-runs only the resolver — no bots, no
/// views, no validation — and verifies every recorded hash.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchReplay {
    game_seed: i64,
    frames: Vec<Frame>,
}

impl MatchReplay {
    /// Folds `record` from `initial_state` (the snapshot the live run started
    /// from) under the same profile and lane network.
    ///
    /// # Errors
    /// [`ReplayError::Diverged`] at the first tick whose hash does not match.
    pub fn build(
        record: &MatchRecord,
        initial_state: GameState,
        profile: &BalanceProfile,
        network: &LaneNetwork,
    ) -> Result<Self, ReplayError> {
        let mut frames = Vec::with_capacity(record.tick_count());
        let mut state = initial_state;
        for tick_record in &record.ticks {
            let resolved = Resolver::resolve_result(
                state,
                &tick_record.actions,
                profile,
                record.game_seed,
                network,
            );
            let state_hash = sha256_hex(&resolved.state);
            if state_hash != tick_record.state_hash {
                return Err(ReplayError::Diverged {
                    tick: tick_record.tick,
                    recorded: tick_record.state_hash.clone(),
                    replayed: state_hash,
                });
            }
            state = advance(resolved.state.clone(), tick_record.tick);
            frames.push(Frame {
                tick: tick_record.tick,
                state: resolved.state,
                events: resolved.events,
                state_hash,
            });
        }
        Ok(Self {
            game_seed: record.game_seed,
            frames,
        })
    }

    /// The match seed.
    #[must_use]
    pub const fn game_seed(&self) -> i64 {
        self.game_seed
    }

    /// Number of frames.
    #[must_use]
    pub fn tick_count(&self) -> usize {
        self.frames.len()
    }

    /// Tick of the first frame; `None` for an empty timeline.
    #[must_use]
    pub fn first_tick(&self) -> Option<i64> {
        self.frames.first().map(|f| f.tick)
    }

    /// Tick of the last frame; `None` for an empty timeline.
    #[must_use]
    pub fn last_tick(&self) -> Option<i64> {
        self.frames.last().map(|f| f.tick)
    }

    /// All frames, in tick order.
    #[must_use]
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    /// The frame for `tick`, clamped into `[first_tick, last_tick]`; if the
    /// ticks have gaps, the latest frame at or before it. `None` only for an
    /// empty timeline.
    #[must_use]
    pub fn seek(&self, tick: i64) -> Option<&Frame> {
        let (first, last) = (self.first_tick()?, self.last_tick()?);
        let clamped = tick.clamp(first, last);
        let after = self.frames.partition_point(|f| f.tick <= clamped);
        self.frames.get(after.saturating_sub(1))
    }
}
