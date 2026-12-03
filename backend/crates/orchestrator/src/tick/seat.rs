//! Seats: what the orchestrator drives each phase.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use stellar_engine::state::FactionId;
use stellar_engine::validation::validator::validate;

use crate::sovereign::{RestoreError, Sovereign};
use crate::view::{ViewError, WorldViewBuilder};

use super::{PhaseCall, SeatDecision, TickContext};

/// A seat could not decide. The orchestrator turns this into a Hold.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SeatError {
    /// The seat's fog view could not be built.
    #[error(transparent)]
    View(#[from] ViewError),
    /// The prompt could not be assembled (over budget or not serialisable).
    #[error("prompt: {0}")]
    Prompt(String),
    /// Any other failure of a custom seat.
    #[error("{0}")]
    Other(String),
}

/// One occupied faction seat: turns a [`TickContext`] into a clean,
/// engine-validated [`SeatDecision`] for one phase.
///
/// # Contract
///
/// * `decide` runs on its own task and **may be dropped at any await point**
///   when the phase deadline passes. It must be cancel-safe: after a drop the
///   seat must still be usable next phase.
/// * It must not block the thread. Anything slow belongs behind an `.await`.
/// * Every action it returns must already have passed the engine validator
///   against `ctx.state`; the orchestrator does not validate again.
/// * It is called once per negotiation round and once for the action phase, so
///   `1 + negotiation_rounds` times per tick.
#[async_trait]
pub trait Seat: Send {
    /// The faction this seat plays.
    fn faction_id(&self) -> &FactionId;

    /// Decides for one phase.
    async fn decide(
        &mut self,
        ctx: &TickContext,
        call: PhaseCall,
    ) -> Result<SeatDecision, SeatError>;

    /// The seat's memory between ticks as JSON (`null` if it has none).
    fn snapshot(&self) -> serde_json::Value {
        serde_json::Value::Null
    }

    /// Restores memory from a [`snapshot`](Self::snapshot) of a seat of the
    /// same kind.
    ///
    /// # Errors
    /// [`RestoreError`] if the snapshot does not fit this seat.
    fn restore(&mut self, snapshot: &serde_json::Value) -> Result<(), RestoreError> {
        if snapshot.is_null() {
            Ok(())
        } else {
            Err(RestoreError(
                "this seat keeps no memory, but the snapshot is not null".to_owned(),
            ))
        }
    }
}

/// A shared, lockable seat. The match owner keeps the handles for the whole
/// match; each phase task locks its seat for the duration of one `decide`. An
/// aborted task releases the lock, so the seat is intact for the next phase.
#[derive(Clone)]
pub struct SeatHandle {
    faction_id: FactionId,
    seat: Arc<Mutex<Box<dyn Seat>>>,
}

impl SeatHandle {
    /// Wraps a seat.
    #[must_use]
    pub fn new(seat: impl Seat + 'static) -> Self {
        Self::from_boxed(Box::new(seat))
    }

    /// Wraps an already boxed seat.
    #[must_use]
    pub fn from_boxed(seat: Box<dyn Seat>) -> Self {
        Self {
            faction_id: seat.faction_id().clone(),
            seat: Arc::new(Mutex::new(seat)),
        }
    }

    /// A [`ScriptedSeat`] for `sovereign`.
    #[must_use]
    pub fn scripted(sovereign: impl Sovereign + 'static) -> Self {
        Self::new(ScriptedSeat::new(sovereign))
    }

    /// The faction this seat plays.
    #[must_use]
    pub const fn faction_id(&self) -> &FactionId {
        &self.faction_id
    }

    /// The seat's memory (waits for a running `decide` to finish or be aborted).
    pub async fn snapshot(&self) -> serde_json::Value {
        self.seat.lock().await.snapshot()
    }

    /// Restores the seat's memory.
    ///
    /// # Errors
    /// [`RestoreError`] if the snapshot does not fit the seat.
    pub async fn restore(&self, snapshot: &serde_json::Value) -> Result<(), RestoreError> {
        self.seat.lock().await.restore(snapshot)
    }

    pub(super) async fn decide(
        &self,
        ctx: &TickContext,
        call: PhaseCall,
    ) -> Result<SeatDecision, SeatError> {
        self.seat.lock().await.decide(ctx, call).await
    }
}

impl fmt::Debug for SeatHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeatHandle")
            .field("faction_id", &self.faction_id)
            .finish_non_exhaustive()
    }
}

/// A seat played by a synchronous [`Sovereign`] (a scripted bot): build the fog
/// view, ask the bot, keep only the actions the engine validator accepts.
///
/// The bot is asked in every phase; its messages count in negotiation rounds and
/// its actions in the action phase. `Sovereign::decide` runs inline on the phase
/// task, so it must be fast — a Sovereign that blocks cannot be cancelled.
pub struct ScriptedSeat {
    sovereign: Box<dyn Sovereign>,
}

impl ScriptedSeat {
    /// A seat for `sovereign`.
    #[must_use]
    pub fn new(sovereign: impl Sovereign + 'static) -> Self {
        Self {
            sovereign: Box::new(sovereign),
        }
    }

    /// The bot.
    #[must_use]
    pub fn sovereign(&self) -> &dyn Sovereign {
        &*self.sovereign
    }
}

impl fmt::Debug for ScriptedSeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptedSeat")
            .field("faction_id", self.sovereign.faction_id())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Seat for ScriptedSeat {
    fn faction_id(&self) -> &FactionId {
        self.sovereign.faction_id()
    }

    async fn decide(
        &mut self,
        ctx: &TickContext,
        _call: PhaseCall,
    ) -> Result<SeatDecision, SeatError> {
        let actor = self.sovereign.faction_id().clone();
        let view = WorldViewBuilder::build_with_profile(
            &ctx.state,
            &ctx.adjacency,
            &actor,
            ctx.inbox.for_recipient(&actor),
            &ctx.profile,
        )?;
        let response = self.sovereign.decide(&view);
        let valid_actions = response
            .actions
            .into_iter()
            .filter(|action| {
                validate(&ctx.state, &actor, action, &ctx.profile, &ctx.network).is_valid()
            })
            .collect();
        Ok(SeatDecision::new(valid_actions, response.messages))
    }

    fn snapshot(&self) -> serde_json::Value {
        self.sovereign.snapshot()
    }

    fn restore(&mut self, snapshot: &serde_json::Value) -> Result<(), RestoreError> {
        self.sovereign.restore(snapshot)
    }
}
