//! Headless matches: run bots to a recorded, replayable log, and replay it.
//!
//! Everything here is synchronous, single-threaded and pure — no tokio, no
//! clock. A match is reproducible from `(initial state, game seed, action log)`:
//! [`HeadlessMatchRunner::run`] records the validated batch and the canonical
//! state hash of every tick in a [`MatchRecord`]; [`HeadlessMatchRunner::replay`]
//! and [`MatchReplay`] fold that log back through the same resolver and check
//! every hash.
//!
//! All three share one fold: resolve with the constant game seed (the resolver
//! mixes the tick in itself), then advance the tick by one — except that a
//! concluded match is not advanced past its final tick.

mod record;
mod replay;
mod runner;

pub use record::{MatchRecord, Outcome, TickRecord};
pub use replay::{Frame, MatchReplay, ReplayError};
pub use runner::{HeadlessMatchRunner, MatchError};

use stellar_engine::state::{GameState, GameStatus};

/// The snapshot the next tick starts from: `resolved` advanced to `tick + 1`,
/// or `resolved` itself once the match has concluded.
pub(crate) fn advance(resolved: GameState, tick: i64) -> GameState {
    if resolved.status == GameStatus::Concluded {
        resolved
    } else {
        resolved.with_tick(tick + 1)
    }
}
