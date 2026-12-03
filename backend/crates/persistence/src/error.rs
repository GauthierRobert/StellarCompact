//! Typed persistence errors.

use stellar_engine::state::GameStatus;
use uuid::Uuid;

use crate::model::SnapshotKind;

/// Result alias used across the crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// SQLSTATE raised by the append-only / immutable-row guards.
pub const SQLSTATE_APPEND_ONLY: &str = "SC001";
/// SQLSTATE raised when a `tick_log` insert is not the next consecutive tick.
pub const SQLSTATE_TICK_ORDER: &str = "SC002";

const SQLSTATE_UNIQUE_VIOLATION: &str = "23505";
const SQLSTATE_SERIALIZATION_FAILURE: &str = "40001";
const SQLSTATE_DEADLOCK_DETECTED: &str = "40P01";
const SQLSTATE_LOCK_NOT_AVAILABLE: &str = "55P03";

/// Everything a repository call can fail with.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The addressed row does not exist.
    #[error("{0} not found")]
    NotFound(Entity),
    /// The write lost against the current stored state; nothing was changed.
    #[error("conflict: {0}")]
    Conflict(#[from] Conflict),
    /// Stored data failed verification on load.
    #[error("corrupt {kind} snapshot of game {game_id} at tick {tick}: {reason}")]
    Corrupt {
        /// Game the snapshot belongs to.
        game_id: Uuid,
        /// Which snapshot.
        kind: SnapshotKind,
        /// The row's tick.
        tick: i64,
        /// What failed.
        reason: CorruptReason,
    },
    /// The caller passed data that can never be stored (a caller bug).
    #[error("invalid input: {0}")]
    Invalid(#[from] Invalid),
    /// The database (or the connection to it) failed.
    #[error("database error: {0}")]
    Database(#[source] sqlx::Error),
    /// Applying the embedded migrations failed.
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

/// What a [`Error::NotFound`] refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Entity {
    /// A `game` row.
    Game(Uuid),
    /// A `game_snapshot` row of the given kind.
    Snapshot {
        /// Game looked up.
        game_id: Uuid,
        /// Snapshot kind looked up.
        kind: SnapshotKind,
    },
    /// A `faction_config` row.
    Seat {
        /// Game looked up.
        game_id: Uuid,
        /// Seat looked up.
        seat_id: String,
    },
}

impl std::fmt::Display for Entity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Game(id) => write!(f, "game {id}"),
            Self::Snapshot { game_id, kind } => write!(f, "{kind} snapshot of game {game_id}"),
            Self::Seat { game_id, seat_id } => write!(f, "seat {seat_id} of game {game_id}"),
        }
    }
}

/// Why a write was refused. In every case the transaction was rolled back and
/// the store is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Conflict {
    /// A game with this id already exists.
    #[error("game {0} already exists")]
    GameExists(Uuid),
    /// This tick (or a later one) is already committed — e.g. a retried commit.
    #[error("game {game_id}: tick {tick} is already committed (next expected tick is {expected})")]
    TickAlreadyCommitted {
        /// Game.
        game_id: Uuid,
        /// The tick that was offered.
        tick: i64,
        /// The only tick that can be committed next.
        expected: i64,
    },
    /// The offered tick skips ahead of the next consecutive tick.
    #[error("game {game_id}: tick {tick} leaves a gap (next expected tick is {expected})")]
    TickGap {
        /// Game.
        game_id: Uuid,
        /// The tick that was offered.
        tick: i64,
        /// The only tick that can be committed next.
        expected: i64,
    },
    /// Optimistic lock lost: the game row changed since `expected` was read.
    #[error("game {game_id}: version is {actual}, expected {expected}")]
    VersionMismatch {
        /// Game.
        game_id: Uuid,
        /// Version the caller based its write on.
        expected: i64,
        /// Version currently stored.
        actual: i64,
    },
    /// The lifecycle state machine does not allow this status change.
    #[error("game {game_id}: illegal lifecycle transition {from} -> {to}")]
    IllegalTransition {
        /// Game.
        game_id: Uuid,
        /// Stored status.
        from: GameStatus,
        /// Requested status.
        to: GameStatus,
    },
    /// Ticks can only be committed to a `RUNNING` game.
    #[error("game {game_id}: cannot commit a tick while {status}")]
    NotRunning {
        /// Game.
        game_id: Uuid,
        /// Stored status.
        status: GameStatus,
    },
    /// The seat is already bound to a different principal.
    #[error("seat {seat_id} of game {game_id} is owned by another principal")]
    SeatOwned {
        /// Game.
        game_id: Uuid,
        /// Seat.
        seat_id: String,
    },
    /// Another seat of the game already carries this display name.
    #[error("game {game_id}: the display name is taken by another seat")]
    DisplayNameTaken {
        /// Game.
        game_id: Uuid,
    },
}

/// Why a stored snapshot failed verification.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CorruptReason {
    /// The state no longer hashes to the hash stored with it.
    #[error("state hash mismatch (stored {stored}, computed {computed})")]
    HashMismatch {
        /// Hash stored in the row.
        stored: String,
        /// Hash of the state that was read.
        computed: String,
    },
    /// The stored JSON is not a valid `GameState`.
    #[error("state does not decode: {0}")]
    Undecodable(String),
    /// The row's tick column disagrees with the state it holds.
    #[error("row tick does not match state tick {state_tick}")]
    TickMismatch {
        /// `tick` inside the stored state.
        state_tick: i64,
    },
}

/// Input that can never be persisted.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Invalid {
    /// A value could not be serialised to JSON (e.g. a non-finite float).
    #[error("{what} is not serialisable: {source}")]
    Encode {
        /// Which input.
        what: &'static str,
        /// The serialiser's error.
        #[source]
        source: serde_json::Error,
    },
    /// The snapshot offered for a tick was taken at a different tick.
    #[error("commit is for tick {commit_tick} but the state is at tick {state_tick}")]
    StateTickMismatch {
        /// `TickCommit::tick`.
        commit_tick: i64,
        /// `state.tick`.
        state_tick: i64,
    },
    /// Event `seq` values must be `>= 0` and strictly increasing.
    #[error("event at index {index} has seq {seq}, which is negative or not increasing")]
    EventSeq {
        /// Position in the offered slice.
        index: usize,
        /// The offending seq.
        seq: i32,
    },
    /// More events than a single tick may carry.
    #[error("{count} events in one tick exceeds the maximum of {max}")]
    TooManyEvents {
        /// Offered.
        count: usize,
        /// [`crate::MAX_EVENTS_PER_TICK`].
        max: usize,
    },
    /// A required text field is blank.
    #[error("{0} must not be blank")]
    Blank(&'static str),
    /// A stored value is outside the vocabulary this build understands.
    #[error("stored {what} {value:?} is not recognised")]
    Unrecognised {
        /// Which column.
        what: &'static str,
        /// The stored text.
        value: String,
    },
}

impl Error {
    /// True for failures worth retrying unchanged after a short back-off:
    /// serialization failures, deadlocks, lock/pool timeouts and connection
    /// loss. Every write in this crate is a single transaction, so a retry can
    /// never double-apply; a commit that did land surfaces on retry as
    /// [`Conflict::TickAlreadyCommitted`].
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Database(sqlx::Error::Database(db)) => matches!(
                db.code().as_deref(),
                Some(
                    SQLSTATE_SERIALIZATION_FAILURE
                        | SQLSTATE_DEADLOCK_DETECTED
                        | SQLSTATE_LOCK_NOT_AVAILABLE
                )
            ),
            Self::Database(
                sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) | sqlx::Error::WorkerCrashed,
            ) => true,
            _ => false,
        }
    }

    /// The PostgreSQL SQLSTATE behind a [`Error::Database`], if any.
    #[must_use]
    pub fn sqlstate(&self) -> Option<String> {
        match self {
            Self::Database(e) => sqlstate(e),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        Self::Database(e)
    }
}

pub(crate) fn sqlstate(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|db| db.code().map(std::borrow::Cow::into_owned))
}

pub(crate) fn is_unique_violation(e: &sqlx::Error) -> bool {
    sqlstate(e).as_deref() == Some(SQLSTATE_UNIQUE_VIOLATION)
}

pub(crate) fn is_tick_order_violation(e: &sqlx::Error) -> bool {
    sqlstate(e).as_deref() == Some(SQLSTATE_TICK_ORDER)
}
