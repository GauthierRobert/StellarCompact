//! Stellar Compact persistence — the PostgreSQL store behind the match service.
//!
//! The store is **event-sourced with snapshots** (`docs/specs/data-model.md`):
//!
//! * the authoritative [`GameState`](stellar_engine::state::GameState) is kept
//!   as a JSON snapshot (`INITIAL`, `LATEST`, and a `KEYFRAME` every N ticks),
//!   each stored with — and verified on load against — the engine's canonical
//!   state hash;
//! * every resolved tick appends one row to the `tick_log` (the validated
//!   action batch: the replay input, plus the post-resolution hash witness) and
//!   its public events to the `event_log`. Both logs are append-only.
//!
//! A tick is persisted by [`GameRepository::commit_tick`] in **one
//! transaction**; a match resumes from [`GameRepository::load_latest`]; replay
//! folds [`GameRepository::tick_log_stream`] over
//! [`GameRepository::load_replay_base`].
//!
//! ```no_run
//! # async fn boot() -> stellar_persistence::Result<()> {
//! use stellar_persistence::{Database, GameRepository};
//!
//! let db = Database::connect("postgres://stellar:stellar@localhost/stellar", 10).await?;
//! db.migrate().await?; // once, on boot
//! let games = GameRepository::new(&db).with_keyframe_interval(64);
//! for game in games.list_resumable(None, 100).await? {
//!     let resume_point = games.load_latest(game.id).await?;
//!     // hand `resume_point.state` to the match actor; next tick = game.next_tick()
//! #   let _ = resume_point;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! All SQL is runtime-checked (`sqlx::query`), so building this crate needs no
//! database. The engine never sees this crate: it stays pure.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod db;
mod error;
mod faction;
mod game;
mod model;

pub use db::{Database, DatabaseConfig};
pub use error::{
    Conflict, CorruptReason, Entity, Error, Invalid, Result, SQLSTATE_APPEND_ONLY,
    SQLSTATE_TICK_ORDER,
};
pub use faction::{FactionConfigRepository, MAX_SEATS_PAGE};
pub use game::{
    DEFAULT_KEYFRAME_INTERVAL, GameRepository, MAX_EVENTS_PAGE, MAX_EVENTS_PER_TICK,
    MAX_GAMES_PAGE, MAX_TICK_LOG_PAGE,
};
pub use model::{
    CommitOutcome, EventRecord, EventsPage, FactionConfig, FactionConfigUpsert, GameCursor,
    GameSummary, GamesPage, ListGames, LoadedSnapshot, NewGame, ReplayBase, ReplayManifest,
    SeatRef, SnapshotKind, StateSnapshot, StoredEvent, TickCommit, TickLogEntry, to_json,
};
