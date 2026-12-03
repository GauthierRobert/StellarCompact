//! The match service: storage seam, deterministic bootstrap, one actor per live match, seats,
//! replay and the game REST API (`docs/specs/rest-api.md`, `docs/architecture/04-rust-backend.md`).
//!
//! * [`store`] — [`MatchStore`] with a Postgres and a bounded in-memory implementation;
//! * [`bootstrap`] — the opening state, deterministic in `(seed, factionCount, profile)`;
//! * [`actor`] — the tick loop: resolve → commit in one transaction → publish;
//! * [`service`] — the registry, lifecycle, boot resume and shutdown;
//! * [`model`] — published read snapshots and wire DTOs;
//! * [`names`] — validation of Sovereign display names;
//! * [`spectator`] — the spectator delay: the public snapshot and the ticks queued behind it;
//! * [`api`] — the REST handlers; [`live`] — the STOMP and tile seams.

pub mod actor;
pub mod api;
pub mod bootstrap;
pub mod factions;
pub mod live;
pub mod llm;
pub mod model;
pub mod names;
pub mod replay;
pub mod seats;
pub mod service;
pub mod spectator;
pub mod store;
pub mod telemetry;

pub use seats::{AgentRuntime, SeatType};
pub use service::{Caller, CreateMatch, Deps, LiveMatch, MatchService};
pub use store::{MatchStore, MemoryStore, PostgresStore, StoreError};
