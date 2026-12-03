//! The Sovereign contract and the deterministic, model-free bots.
//!
//! A Sovereign plays one faction seat. Conceptually it is a function
//! `WorldView -> AgentResponse`; it never sees or mutates
//! [`GameState`](stellar_engine::state::GameState). Whatever it returns is a
//! *proposal*: the engine validator decides what reaches the resolver.
//!
//! The bots here ([`ScriptedSovereign`], [`AggressiveScriptedSovereign`]) fill
//! empty seats and drive tests and headless matches. They use no clock and no
//! randomness: the same sequence of views always yields the same sequence of
//! responses.
//!
//! # Asking once
//!
//! A bot is asked `1 + negotiation_rounds` times per tick with the same view and
//! must give the same answer each time, so every decision is a function of the
//! view and of memory keyed by the view's tick. Neither bot keeps proposing an
//! action that does nothing: rungs are conditioned on the view, and the
//! [`RetryBook`] backs off from anything that still comes back unchanged.
//!
//! # Memory and resuming a match
//!
//! A bot may keep state between ticks (hence `&mut self`). That state lives only
//! in the bot — never in the engine — and must be serialisable so a match can be
//! stopped and resumed with identical behaviour: [`Sovereign::snapshot`] returns
//! it as JSON and [`Sovereign::restore`] loads it into a freshly constructed bot
//! of the same kind and configuration. Stateless bots use the defaults.

mod aggressive;
mod retry;
mod scripted;

use stellar_engine::action::AgentResponse;
use stellar_engine::state::FactionId;

use crate::view::WorldView;

pub use aggressive::AggressiveScriptedSovereign;
pub use retry::RetryBook;
pub use scripted::{Phase, PlanMemory, ScriptedSovereign};

/// A bot configuration value is out of range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SovereignConfigError(pub(crate) &'static str);

/// A memory snapshot does not fit the bot it is being restored into.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot restore sovereign memory: {0}")]
pub struct RestoreError(pub(crate) String);

/// One agent playing one faction seat.
pub trait Sovereign: Send {
    /// The seat this Sovereign plays.
    fn faction_id(&self) -> &FactionId;

    /// Decides this tick's messages and actions from the faction's own view.
    /// Must not panic on any well-formed view; returning
    /// [`AgentResponse::hold`] is always legal.
    fn decide(&mut self, view: &WorldView) -> AgentResponse;

    /// The memory carried between ticks, as JSON (`null` for a stateless bot).
    fn snapshot(&self) -> serde_json::Value {
        serde_json::Value::Null
    }

    /// Replaces the carried memory with a [`snapshot`](Self::snapshot) taken
    /// from a bot of the same kind.
    ///
    /// # Errors
    /// [`RestoreError`] if the snapshot is not one this bot produces.
    fn restore(&mut self, snapshot: &serde_json::Value) -> Result<(), RestoreError> {
        if snapshot.is_null() {
            Ok(())
        } else {
            Err(RestoreError(
                "this sovereign keeps no memory, but the snapshot is not null".to_owned(),
            ))
        }
    }
}

impl<S: Sovereign + ?Sized> Sovereign for Box<S> {
    fn faction_id(&self) -> &FactionId {
        (**self).faction_id()
    }

    fn decide(&mut self, view: &WorldView) -> AgentResponse {
        (**self).decide(view)
    }

    fn snapshot(&self) -> serde_json::Value {
        (**self).snapshot()
    }

    fn restore(&mut self, snapshot: &serde_json::Value) -> Result<(), RestoreError> {
        (**self).restore(snapshot)
    }
}
