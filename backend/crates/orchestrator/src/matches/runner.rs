//! The synchronous bot-vs-bot match loop.

use stellar_engine::config::BalanceProfile;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SubmittedAction};
use stellar_engine::state::{FactionId, GameState, GameStatus};
use stellar_engine::validation::validator::validate;

use crate::sovereign::Sovereign;
use crate::view::{SystemAdjacency, ViewError, WorldViewBuilder};

use super::{MatchRecord, Outcome, ReplayError, TickRecord, advance};

/// A headless match could not be run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MatchError {
    /// No bots were seated.
    #[error("a match needs at least one sovereign")]
    NoSovereigns,
    /// The tick budget is zero.
    #[error("max_ticks must be > 0")]
    NoTickBudget,
    /// Two bots play the same faction.
    #[error("two sovereigns play faction '{0}'")]
    DuplicateSeat(FactionId),
    /// A bot's faction is not in the state.
    #[error(transparent)]
    View(#[from] ViewError),
}

/// Runs and replays bot-only matches without any runtime.
#[derive(Debug, Clone, Copy)]
pub struct HeadlessMatchRunner;

impl HeadlessMatchRunner {
    /// Plays `sovereigns` from `initial_state` until a victory concludes the
    /// match or `max_ticks` ticks have resolved.
    ///
    /// Each tick: for every bot in ascending faction-id order, build its fog
    /// view, ask it to decide, keep the actions the validator accepts (numbered
    /// per faction from 0); resolve the batch with the state's game seed; record
    /// batch, state hash and events; advance the tick.
    ///
    /// The bots are borrowed mutably and keep their memory, so a caller can
    /// snapshot them afterwards or continue the match with another call.
    ///
    /// # Errors
    /// [`MatchError`] for an empty or duplicate seating, a zero budget, or a bot
    /// whose faction is not in the state.
    pub fn run(
        initial_state: GameState,
        sovereigns: &mut [Box<dyn Sovereign>],
        profile: &BalanceProfile,
        network: &LaneNetwork,
        adjacency: &SystemAdjacency,
        max_ticks: usize,
    ) -> Result<MatchRecord, MatchError> {
        if sovereigns.is_empty() {
            return Err(MatchError::NoSovereigns);
        }
        if max_ticks == 0 {
            return Err(MatchError::NoTickBudget);
        }
        let mut ordered: Vec<&mut Box<dyn Sovereign>> = sovereigns.iter_mut().collect();
        ordered.sort_by(|a, b| a.faction_id().cmp(b.faction_id()));
        if let Some(pair) = ordered
            .windows(2)
            .find(|pair| pair[0].faction_id() == pair[1].faction_id())
        {
            return Err(MatchError::DuplicateSeat(pair[0].faction_id().clone()));
        }

        let game_seed = initial_state.game_seed;
        let mut ticks = Vec::with_capacity(max_ticks.min(4096));
        let mut state = initial_state;
        let mut outcome = Outcome::TickLimit;
        for _ in 0..max_ticks {
            let tick = state.tick;
            let batch = Self::gather(&state, &mut ordered, profile, network, adjacency)?;
            let resolved = Resolver::resolve_result(state, &batch, profile, game_seed, network);
            ticks.push(TickRecord {
                tick,
                actions: batch,
                state_hash: sha256_hex(&resolved.state),
                events: resolved.events,
            });
            let concluded = resolved.state.status == GameStatus::Concluded;
            state = advance(resolved.state, tick);
            if concluded {
                outcome = Outcome::Victory;
                break;
            }
        }
        Ok(MatchRecord {
            game_seed,
            profile_name: profile.name.clone(),
            ticks,
            final_state: state,
            outcome,
        })
    }

    /// Replays `record` from `initial_state` and returns the re-derived per-tick
    /// hashes (equal to the recorded ones). Uses only the action log.
    ///
    /// # Errors
    /// [`ReplayError::Diverged`] at the first tick whose hash does not match.
    pub fn replay(
        record: &MatchRecord,
        initial_state: GameState,
        profile: &BalanceProfile,
        network: &LaneNetwork,
    ) -> Result<Vec<String>, ReplayError> {
        let mut hashes = Vec::with_capacity(record.tick_count());
        let mut state = initial_state;
        for tick_record in &record.ticks {
            let resolved = Resolver::resolve(
                state,
                &tick_record.actions,
                profile,
                record.game_seed,
                network,
            );
            let hash = sha256_hex(&resolved);
            if hash != tick_record.state_hash {
                return Err(ReplayError::Diverged {
                    tick: tick_record.tick,
                    recorded: tick_record.state_hash.clone(),
                    replayed: hash,
                });
            }
            hashes.push(hash);
            state = advance(resolved, tick_record.tick);
        }
        Ok(hashes)
    }

    /// One tick's perceive → decide → validate pass over bots already sorted by
    /// faction id.
    fn gather(
        state: &GameState,
        ordered: &mut [&mut Box<dyn Sovereign>],
        profile: &BalanceProfile,
        network: &LaneNetwork,
        adjacency: &SystemAdjacency,
    ) -> Result<Vec<SubmittedAction>, MatchError> {
        let mut batch = Vec::new();
        for sovereign in ordered.iter_mut() {
            let actor = sovereign.faction_id().clone();
            let view =
                WorldViewBuilder::build_with_profile(state, adjacency, &actor, &[], profile)?;
            let response = sovereign.decide(&view);
            let valid = response
                .actions
                .into_iter()
                .filter(|action| validate(state, &actor, action, profile, network).is_valid());
            for (order, action) in (0u32..).zip(valid) {
                batch.push(SubmittedAction::new(actor.clone(), action, order));
            }
        }
        Ok(batch)
    }
}
