//! The storage seam of the match service.
//!
//! Everything above this trait — the match actor, the registry, the REST handlers — is
//! storage-agnostic. Two implementations exist:
//!
//! * [`PostgresStore`] wraps the `stellar-persistence` repositories (used when
//!   `database.url` is set);
//! * [`MemoryStore`] is a bounded in-process equivalent with the same semantics, including
//!   the conflict errors, the events cursor contract and the replay log.
//!
//! The data types are the persistence crate's own, so both stores speak one vocabulary.

mod memory;
mod postgres;

use std::{fmt, sync::Arc};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use stellar_engine::state::GameStatus;
use uuid::Uuid;

pub use memory::MemoryStore;
pub use postgres::PostgresStore;
pub use stellar_persistence::{
    CommitOutcome, EventRecord, EventsPage, FactionConfig, GameSummary, LoadedSnapshot, ReplayBase,
    SeatRef, SnapshotKind, StateSnapshot, StoredEvent, TickLogEntry,
};

/// Largest page of [`MatchStore::list`] / [`MatchStore::list_resumable`].
pub const MAX_GAMES_PAGE: u32 = stellar_persistence::MAX_GAMES_PAGE;
/// Largest `limit` of [`MatchStore::events_page`].
pub const MAX_EVENTS_PAGE: u32 = stellar_persistence::MAX_EVENTS_PAGE;
/// Largest page of [`MatchStore::tick_log_range`].
pub const MAX_TICK_LOG_PAGE: u32 = stellar_persistence::MAX_TICK_LOG_PAGE;
/// Most seats listed per principal.
pub const MAX_SEATS_PAGE: u32 = stellar_persistence::MAX_SEATS_PAGE;

/// Result alias of the store.
pub type StoreResult<T> = Result<T, StoreError>;

/// A write that lost against the stored state. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreConflict {
    /// The game id is taken.
    #[error("the game already exists")]
    GameExists,
    /// The tick is at or behind the last committed one.
    #[error("tick {tick} is already committed (next expected tick is {expected})")]
    TickAlreadyCommitted {
        /// The tick offered.
        tick: i64,
        /// The next tick the store expects.
        expected: i64,
    },
    /// The tick is ahead of the next consecutive one.
    #[error("tick {tick} leaves a gap (next expected tick is {expected})")]
    TickGap {
        /// The tick offered.
        tick: i64,
        /// The next tick the store expects.
        expected: i64,
    },
    /// The optimistic lock failed.
    #[error("version is {actual}, expected {expected}")]
    VersionMismatch {
        /// The version the caller held.
        expected: i64,
        /// The stored version.
        actual: i64,
    },
    /// The lifecycle state machine forbids the move.
    #[error("illegal lifecycle transition {from} -> {to}")]
    IllegalTransition {
        /// Stored status.
        from: GameStatus,
        /// Requested status.
        to: GameStatus,
    },
    /// A tick was offered for a game that is not `RUNNING`.
    #[error("cannot commit a tick while {status}")]
    NotRunning {
        /// Stored status.
        status: GameStatus,
    },
    /// Another principal owns the seat.
    #[error("the seat is owned by another principal")]
    SeatOwned,
    /// Another seat of the match already carries the display name.
    #[error("the display name is taken by another seat of this match")]
    DisplayNameTaken,
}

/// Everything a store call can fail with.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// The addressed game / seat / snapshot does not exist.
    #[error("{0} not found")]
    NotFound(String),
    /// The write lost against the stored state; nothing was changed.
    #[error("conflict: {0}")]
    Conflict(#[from] StoreConflict),
    /// Stored data failed verification on load.
    #[error("corrupt stored data: {0}")]
    Corrupt(String),
    /// The caller passed data that can never be stored (a bug in the caller).
    #[error("invalid input: {0}")]
    Invalid(String),
    /// A bound of the store was reached (in-memory capacity).
    #[error("store capacity reached: {0}")]
    Full(String),
    /// The backend failed. `transient` failures are safe to retry: a commit that did land
    /// surfaces on retry as [`StoreConflict::TickAlreadyCommitted`].
    #[error("store unavailable: {message}")]
    Unavailable {
        /// Whether a retry may succeed.
        transient: bool,
        /// Server-side detail (never sent to a client).
        message: String,
    },
}

impl StoreError {
    /// Whether retrying the same call may succeed.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Unavailable {
                transient: true,
                ..
            }
        )
    }

    /// Whether this is a not-found.
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound(_))
    }
}

/// One seat of a match being created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSeat {
    /// The engine faction id (`faction-1`, …).
    pub seat_id: String,
    /// `SCRIPTED` | `AGGRESSIVE` | `LLM`.
    pub seat_type: String,
    /// The orchestration tier recorded for the seat.
    pub model_tier: String,
}

/// A match to create: the game row, its `INITIAL`/`LATEST` snapshots and one row per seat.
#[derive(Debug, Clone)]
pub struct NewMatch {
    /// The game id.
    pub id: Uuid,
    /// The encoded initial state.
    pub initial: Arc<StateSnapshot>,
    /// Creation parameters (faction count, seats, size, tick interval, creator…).
    pub params: Value,
    /// The seats, in seat order.
    pub seats: Vec<NewSeat>,
}

/// One resolved tick to persist atomically.
#[derive(Debug, Clone)]
pub struct TickCommitRequest {
    /// The game.
    pub game_id: Uuid,
    /// The resolved tick (must equal `state.tick()`).
    pub tick: i64,
    /// The encoded post-resolution state.
    pub state: Arc<StateSnapshot>,
    /// `RUNNING`, or a legal move out of it (`CONCLUDED`, `PAUSED`).
    pub status: GameStatus,
    /// Optimistic lock on the game row.
    pub expected_version: Option<i64>,
    /// The validated action batch (the replay input).
    pub actions: Value,
    /// The tick envelope: sender-attributed messages, the next inbox and the seats' memory.
    pub messages: Value,
    /// The tick's public events, `seq` ascending from 0.
    pub events: Vec<EventRecord>,
}

/// A seat configuration to create or replace (never changes the owner).
#[derive(Debug, Clone, PartialEq)]
pub struct SeatWrite {
    /// The game.
    pub game_id: Uuid,
    /// The seat.
    pub seat_id: String,
    /// Persona text.
    pub persona: String,
    /// Goals (a JSON array of strings).
    pub goals: Value,
    /// Hard constraints (a JSON array of strings).
    pub hard_constraints: Value,
    /// Orchestration tier.
    pub model_tier: String,
    /// Seat type.
    pub seat_type: String,
}

/// A validated display name with its comparison key (see `matches::names`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatName {
    /// The name as shown.
    pub name: String,
    /// Its comparison key: two names with the same key are the same name.
    pub key: String,
}

/// Durable storage of matches, their logs and their seats.
#[async_trait]
pub trait MatchStore: Send + Sync + fmt::Debug {
    /// `"memory"` or `"postgres"` (logs and the info endpoint).
    fn kind(&self) -> &'static str;

    /// Cheap liveness probe (the readiness check).
    async fn ping(&self) -> StoreResult<()>;

    /// Creates a match with its seats.
    async fn create_match(&self, new: NewMatch) -> StoreResult<GameSummary>;

    /// Reads one match head.
    async fn get(&self, id: Uuid) -> StoreResult<GameSummary>;

    /// Lists matches, newest first (`limit` clamped to `1..=`[`MAX_GAMES_PAGE`]).
    async fn list(&self, status: Option<GameStatus>, limit: u32) -> StoreResult<Vec<GameSummary>>;

    /// `RUNNING`/`PAUSED` matches ordered by id, after `after`.
    async fn list_resumable(
        &self,
        after: Option<Uuid>,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>>;

    /// The unfinished matches (`CREATED`/`LOBBY`/`RUNNING`/`PAUSED`) created by `principal`
    /// (quota accounting; `limit` is the cap plus one).
    async fn unfinished_created_by(
        &self,
        principal: &str,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>>;

    /// Matches that are not ticking (`CREATED`/`LOBBY`/`PAUSED`) and were last touched before
    /// `before`, least recently touched first.
    async fn list_idle(&self, before: DateTime<Utc>, limit: u32) -> StoreResult<Vec<GameSummary>>;

    /// Deletes a match with everything it owns (a match that never resolved a tick has no
    /// history worth archiving).
    async fn delete_match(&self, id: Uuid) -> StoreResult<()>;

    /// Moves a match to `to` under an optimistic lock.
    async fn update_status(
        &self,
        id: Uuid,
        to: GameStatus,
        expected_version: i64,
    ) -> StoreResult<GameSummary>;

    /// Persists one resolved tick atomically (log row, events, `LATEST` snapshot, keyframe
    /// when due, game head). Nothing is persisted on error.
    async fn commit_tick(&self, commit: &TickCommitRequest) -> StoreResult<CommitOutcome>;

    /// The resume point: the post-resolution state of the last committed tick, or the initial
    /// state when no tick was committed. Hash-verified.
    async fn load_latest(&self, id: Uuid) -> StoreResult<LoadedSnapshot>;

    /// The cheapest verified base for replaying up to `target_tick`.
    async fn load_replay_base(&self, id: Uuid, target_tick: i64) -> StoreResult<ReplayBase>;

    /// Tick-log rows with `from_tick <= tick <= to_tick`, in order (`limit` clamped to
    /// `1..=`[`MAX_TICK_LOG_PAGE`]).
    async fn tick_log_range(
        &self,
        id: Uuid,
        from_tick: i64,
        to_tick: i64,
        limit: u32,
    ) -> StoreResult<Vec<TickLogEntry>>;

    /// One page of the public event log. Cursor contract: pages end on a tick boundary; a
    /// tick is never split; `next_from_tick` is `-1` at the end (see
    /// `stellar_persistence::GameRepository::events_page`).
    async fn events_page(&self, id: Uuid, from_tick: i64, limit: u32) -> StoreResult<EventsPage>;

    /// The seats of a game, ordered by seat id.
    async fn seats(&self, id: Uuid) -> StoreResult<Vec<FactionConfig>>;

    /// One seat.
    async fn seat(&self, id: Uuid, seat_id: &str) -> StoreResult<Option<FactionConfig>>;

    /// Creates or replaces a seat's configuration (never its owner).
    async fn upsert_seat(&self, write: SeatWrite) -> StoreResult<FactionConfig>;

    /// Sets (`Some`) or clears (`None`) a seat's display name; never its configuration or
    /// owner. The key is the name's comparison form: unique within the match
    /// ([`StoreConflict::DisplayNameTaken`] otherwise).
    async fn set_display_name(
        &self,
        id: Uuid,
        seat_id: &str,
        name: Option<SeatName>,
    ) -> StoreResult<FactionConfig>;

    /// Binds `principal` as the owner of a seat. Idempotent; never steals.
    async fn bind_owner(
        &self,
        id: Uuid,
        seat_id: &str,
        principal: &str,
    ) -> StoreResult<FactionConfig>;

    /// Returns the seat `principal` already owns in the game, else atomically claims the first
    /// free one (optionally only of `seat_type`). `None` when no seat is free.
    async fn claim_free_seat(
        &self,
        id: Uuid,
        principal: &str,
        seat_type: Option<&str>,
    ) -> StoreResult<Option<FactionConfig>>;

    /// The seats a principal owns across games, ordered by `(game_id, seat_id)`.
    async fn seats_owned_by(&self, principal: &str, limit: u32) -> StoreResult<Vec<SeatRef>>;
}
