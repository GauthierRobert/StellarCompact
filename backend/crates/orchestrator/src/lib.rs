//! Stellar Compact orchestrator — everything between the pure rules engine and
//! the server: who the players are, what each may see, and how a tick is run.
//!
//! | module | contents |
//! |---|---|
//! | [`view`] | [`WorldView`] and the fog-of-war [`WorldViewBuilder`] (the security boundary), [`SystemAdjacency`], the negotiation [`Inbox`] |
//! | [`sovereign`] | the [`Sovereign`] trait and the deterministic bots ([`ScriptedSovereign`], [`AggressiveScriptedSovereign`]) |
//! | [`tick`] | [`TickOrchestrator`]: async four-phase tick with per-phase deadlines; [`Seat`], [`ScriptedSeat`], [`LlmSeat`] |
//! | [`matches`] | [`HeadlessMatchRunner`], [`MatchRecord`], [`MatchReplay`] — synchronous, replayable bot matches |
//! | [`bootstrap`] | the opening state and static scene of a match, pure in `(seed, shape, factionCount, profile, size)` — what the server creates and what the balance simulation plays |
//! | [`promotion`] | [`PromotionService`], [`SystemAddress`]: procedural star ↔ active system |
//! | [`telemetry`] | metric names |
//!
//! # Invariants
//!
//! * **Engine authority.** Agents never touch [`GameState`]: they see a
//!   [`WorldView`] and return proposals; only actions the engine validator
//!   accepts against the authoritative state are submitted, and only the engine
//!   resolver changes state.
//! * **Fog is default-deny.** A view contains another faction's data only where
//!   a rule in [`view`] grants it. What is not in the view cannot leak through a
//!   prompt or a client.
//! * **The galaxy never waits on one brain.** A seat that is slow, failing or
//!   panicking holds for that phase; the tick proceeds at its deadline.
//! * **Determinism boundary.** Concurrency and wall-clock live only in [`tick`]'s
//!   gathering. The batch handed to the resolver is ordered by faction id and
//!   submission order, and the resolver runs once. [`view`], [`sovereign`],
//!   [`matches`], [`bootstrap`] and [`promotion`] are synchronous and pure.
//! * **Provider neutrality.** No model or vendor is named here; an [`LlmSeat`]
//!   names a tier and the agent crate's registry does the rest.
//!
//! [`GameState`]: stellar_engine::state::GameState

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod bootstrap;
pub mod matches;
pub mod promotion;
pub mod sovereign;
pub mod telemetry;
pub mod tick;
pub mod view;

pub use matches::{HeadlessMatchRunner, MatchRecord, MatchReplay};
pub use promotion::{PromotionService, SystemAddress};
pub use sovereign::{AggressiveScriptedSovereign, ScriptedSovereign, Sovereign};
pub use tick::{
    LlmSeat, ScriptedSeat, Seat, SeatDecision, SeatHandle, TickContext, TickOrchestrator,
    TickProperties, TickResult,
};
pub use view::{Inbox, InboxLimits, SystemAdjacency, WorldView, WorldViewBuilder};
