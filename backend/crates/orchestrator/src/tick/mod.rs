//! One real-time tick: perception → negotiation → action → resolution.
//!
//! [`TickOrchestrator::run_tick`] drives every seat through the agent-calling
//! phases concurrently and then resolves the gathered actions exactly once:
//!
//! 1. **Perception** — each [`Seat`] builds its own fog-filtered view from the
//!    authoritative state in the [`TickContext`].
//! 2. **Negotiation** — [`TickProperties::negotiation_rounds`] rounds. Each round
//!    fans out to all seats; the messages a round produces are routed into the
//!    inbox the next round (and the action phase) perceives. Nothing here touches
//!    game state.
//! 3. **Action** — one more fan-out; each seat contributes its engine-validated
//!    actions. Anything it says here (free-text messages, validated
//!    `SendMessage` actions) is routed into [`TickResult::outbox`] for the next
//!    tick.
//! 4. **Resolution** — the batch, ordered by faction id then submission order,
//!    goes through the pure resolver once, on the blocking pool.
//!
//! # Deadlines
//!
//! Every fan-out runs one tokio task per seat under one shared deadline. When it
//! passes, unfinished tasks are aborted and their seats contribute nothing — a
//! Hold. So does a seat that errors or panics. The galaxy never waits on one
//! brain, and a tick takes about the sum of its phase deadlines at most.
//!
//! # Determinism
//!
//! Concurrency ends where the batch is assembled. The order in which seats
//! finish never reaches the resolver: the same state and the same decisions
//! always produce the same resolved state.

mod llm;
mod orchestrator;
mod seat;

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use stellar_engine::action::{Action, Message};
use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{PublicEvent, SubmittedAction};
use stellar_engine::state::{FactionId, GameState};

use crate::view::{Inbox, InboxLimits, SystemAdjacency};

pub use llm::LlmSeat;
pub use orchestrator::{TickError, TickOrchestrator};
pub use seat::{ScriptedSeat, Seat, SeatError, SeatHandle};

/// Tick pacing. All values are configuration, never constants in code.
///
/// Deserialises from the server's configuration (snake_case keys, durations
/// such as `"750ms"` or `"3s"`); a missing key keeps its default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TickProperties {
    /// Cadence between ticks (used by the caller's loop, not by `run_tick`).
    #[serde(with = "humantime_serde")]
    pub interval: Duration,
    /// Shared deadline of each negotiation round.
    #[serde(with = "humantime_serde")]
    pub negotiation_timeout: Duration,
    /// Shared deadline of the action phase.
    #[serde(with = "humantime_serde")]
    pub action_timeout: Duration,
    /// Negotiation rounds per tick; `0` skips negotiation.
    pub negotiation_rounds: u32,
    /// Bounds on the per-recipient negotiation inbox.
    pub inbox_limits: InboxLimits,
}

impl TickProperties {
    /// Default cadence between ticks.
    pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);
    /// Default deadline of a negotiation round.
    pub const DEFAULT_NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(3);
    /// Default deadline of the action phase.
    pub const DEFAULT_ACTION_TIMEOUT: Duration = Duration::from_secs(8);
    /// Default number of negotiation rounds.
    pub const DEFAULT_NEGOTIATION_ROUNDS: u32 = 1;

    /// Explicit timings with the default inbox limits.
    #[must_use]
    pub fn new(
        interval: Duration,
        negotiation_timeout: Duration,
        action_timeout: Duration,
        negotiation_rounds: u32,
    ) -> Self {
        Self {
            interval,
            negotiation_timeout,
            action_timeout,
            negotiation_rounds,
            inbox_limits: InboxLimits::default(),
        }
    }
}

impl Default for TickProperties {
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_INTERVAL,
            Self::DEFAULT_NEGOTIATION_TIMEOUT,
            Self::DEFAULT_ACTION_TIMEOUT,
            Self::DEFAULT_NEGOTIATION_ROUNDS,
        )
    }
}

/// Everything a tick reads: the authoritative snapshot, the match's static
/// inputs and the inbox carried in from the previous tick. Cheap to clone.
#[derive(Debug, Clone)]
pub struct TickContext {
    /// The authoritative snapshot this tick resolves from.
    pub state: Arc<GameState>,
    /// The active balance profile.
    pub profile: Arc<BalanceProfile>,
    /// The active-region lane graph (validation and resolution).
    pub network: Arc<LaneNetwork>,
    /// Lane adjacency for fog-of-war sensor range.
    pub adjacency: SystemAdjacency,
    /// Negotiation messages delivered before this phase.
    pub inbox: Arc<Inbox>,
}

impl TickContext {
    /// A context with an empty inbox.
    #[must_use]
    pub fn new(
        state: impl Into<Arc<GameState>>,
        profile: impl Into<Arc<BalanceProfile>>,
        network: impl Into<Arc<LaneNetwork>>,
        adjacency: SystemAdjacency,
    ) -> Self {
        Self {
            state: state.into(),
            profile: profile.into(),
            network: network.into(),
            adjacency,
            inbox: Arc::new(Inbox::empty()),
        }
    }

    /// This context with `inbox` delivered (normally the previous tick's
    /// [`TickResult::outbox`]).
    #[must_use]
    pub fn with_inbox(mut self, inbox: impl Into<Arc<Inbox>>) -> Self {
        self.inbox = inbox.into();
        self
    }
}

/// Which agent-calling phase a seat is being asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TickPhase {
    /// A negotiation round (0-based). Only the seat's messages are used.
    Negotiation {
        /// Round index within the tick.
        round: u32,
    },
    /// The action phase. Only the seat's validated actions are used.
    Action,
}

impl TickPhase {
    /// The metric / log label: `negotiation` or `action`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Negotiation { .. } => "negotiation",
            Self::Action => "action",
        }
    }
}

/// One phase call to a seat: which phase, and when its answer stops counting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseCall {
    /// The phase.
    pub phase: TickPhase,
    /// The shared deadline; an answer after it is discarded.
    pub deadline: Instant,
}

/// What one seat contributes to one phase. Empty actions are a Hold.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SeatDecision {
    /// Engine-validated actions, in submission order.
    pub valid_actions: Vec<Action>,
    /// Free-text negotiation messages (non-binding).
    pub messages: Vec<Message>,
}

impl SeatDecision {
    /// The empty decision: no actions, no messages.
    pub const HOLD: Self = Self {
        valid_actions: Vec::new(),
        messages: Vec::new(),
    };

    /// A decision.
    #[must_use]
    pub const fn new(valid_actions: Vec<Action>, messages: Vec<Message>) -> Self {
        Self {
            valid_actions,
            messages,
        }
    }

    /// True iff the seat contributes no action.
    #[must_use]
    pub fn holds(&self) -> bool {
        self.valid_actions.is_empty()
    }
}

/// Why a seat contributed nothing to a phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoldCause {
    /// It had not answered when the phase deadline passed.
    Timeout,
    /// It returned an error.
    Error,
    /// It panicked.
    Panic,
}

impl HoldCause {
    /// The metric label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Error => "error",
            Self::Panic => "panic",
        }
    }
}

/// A seat that failed a phase and therefore held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatHold {
    /// The seat.
    pub faction: FactionId,
    /// The phase it failed.
    pub phase: TickPhase,
    /// Why.
    pub cause: HoldCause,
}

/// The outcome of one tick.
#[derive(Debug, Clone, PartialEq)]
pub struct TickResult {
    /// The tick that was resolved.
    pub tick: i64,
    /// The post-resolution snapshot. Its tick number is unchanged: the caller
    /// advances it (`with_tick(tick + 1)`) after committing.
    pub resolved_state: GameState,
    /// The validated batch handed to the resolver — the replay log entry.
    pub submitted: Vec<SubmittedAction>,
    /// The tick's public events, in emission order.
    pub events: Vec<PublicEvent>,
    /// Every message sent this tick, without its sender: negotiation rounds
    /// first (by round, then sender id), then the action phase (by sender id).
    ///
    /// Superseded by [`outbox`](Self::outbox), which carries the same messages
    /// *with* their senders and with the inbox limits applied. Kept for
    /// existing callers; new code should read `outbox`.
    pub messages: Vec<Message>,
    /// The single sender-attributed carrier of everything said this tick,
    /// routed per recipient: negotiation messages, action-phase messages and
    /// validated `SendMessage` actions.
    ///
    /// **The caller must thread it forward**: pass it to the next tick with
    /// [`TickContext::with_inbox`], or nothing said in the action phase (and
    /// nothing said in the last negotiation round) is ever read. The orchestrator
    /// keeps no state between ticks, so mail the caller drops is lost; mail it
    /// passes on is delivered once, because each tick's outbox starts empty.
    pub outbox: Inbox,
    /// Seats that timed out, errored or panicked, in phase order.
    pub holds: Vec<SeatHold>,
}
