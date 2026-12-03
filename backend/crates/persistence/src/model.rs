//! Plain data types exchanged with the repositories.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use stellar_engine::hash::sha256_hex;
use stellar_engine::state::{GameState, GameStatus};
use uuid::Uuid;

use crate::error::{CorruptReason, Invalid, Result};

/// Which snapshot of a game a `game_snapshot` row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnapshotKind {
    /// The state the match was created with, before its first tick resolved.
    /// Immutable; the base every replay folds from.
    Initial,
    /// The post-resolution state of the last committed tick (the resume point).
    Latest,
    /// A retained post-resolution state every N ticks, so replay can seek.
    Keyframe,
}

impl SnapshotKind {
    /// The stored spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "INITIAL",
            Self::Latest => "LATEST",
            Self::Keyframe => "KEYFRAME",
        }
    }
}

impl std::fmt::Display for SnapshotKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A [`GameState`] serialised and hashed once, ready to be written.
///
/// Encoding is CPU work proportional to the state size; build it where the
/// tick was resolved (the blocking pool) rather than on an async worker. The
/// hash is always computed here, from the same value that is serialised, so a
/// snapshot can never be stored with a hash that does not belong to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateSnapshot {
    json: String,
    hash: String,
    tick: i64,
    seed: i64,
    status: GameStatus,
    balance_profile: String,
}

impl StateSnapshot {
    /// Serialises `state` and computes its canonical hash.
    ///
    /// # Errors
    /// [`Invalid::Encode`] if the state cannot be serialised.
    pub fn encode(state: &GameState) -> Result<Self> {
        let json = serde_json::to_string(state).map_err(|source| Invalid::Encode {
            what: "state",
            source,
        })?;
        Ok(Self {
            json,
            hash: sha256_hex(state),
            tick: state.tick,
            seed: state.game_seed,
            status: state.status,
            balance_profile: state.balance_profile_name.clone(),
        })
    }

    /// The serialised state.
    #[must_use]
    pub fn json(&self) -> &str {
        &self.json
    }

    /// `sha256_hex` of the state's canonical form.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// `state.tick`.
    #[must_use]
    pub fn tick(&self) -> i64 {
        self.tick
    }

    /// `state.game_seed`.
    #[must_use]
    pub fn seed(&self) -> i64 {
        self.seed
    }

    /// `state.status`.
    #[must_use]
    pub fn status(&self) -> GameStatus {
        self.status
    }

    /// `state.balance_profile_name`.
    #[must_use]
    pub fn balance_profile(&self) -> &str {
        &self.balance_profile
    }
}

/// A snapshot read back from the store, already verified against its hash.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSnapshot {
    /// The decoded state.
    pub state: GameState,
    /// `state.tick` (equal to the row's tick).
    pub tick: i64,
    /// The stored hash, verified equal to `sha256_hex(&state)`.
    pub state_hash: String,
    /// Which snapshot this is.
    pub kind: SnapshotKind,
}

/// Decodes and verifies a stored snapshot (CPU-bound; call off the async worker).
pub(crate) fn verify_snapshot(
    kind: SnapshotKind,
    row_tick: i64,
    json: &str,
    stored_hash: String,
) -> std::result::Result<LoadedSnapshot, CorruptReason> {
    let state: GameState =
        serde_json::from_str(json).map_err(|e| CorruptReason::Undecodable(e.to_string()))?;
    if state.tick != row_tick {
        return Err(CorruptReason::TickMismatch {
            state_tick: state.tick,
        });
    }
    let computed = sha256_hex(&state);
    if computed != stored_hash {
        return Err(CorruptReason::HashMismatch {
            stored: stored_hash,
            computed,
        });
    }
    Ok(LoadedSnapshot {
        state,
        tick: row_tick,
        state_hash: stored_hash,
        kind,
    })
}

/// Input of [`crate::GameRepository::create`].
#[derive(Debug, Clone, Copy)]
pub struct NewGame<'a> {
    /// Id of the new match (chosen by the caller, so creation is retry-safe).
    pub id: Uuid,
    /// The state the match starts from. Seed, status, balance profile and the
    /// first tick are taken from it.
    pub initial: &'a StateSnapshot,
    /// Creation parameters (faction count, seat types, tick config, ...).
    pub params: &'a Value,
}

/// The `game` row: everything about a match except its state.
#[derive(Debug, Clone, PartialEq)]
pub struct GameSummary {
    /// Match id.
    pub id: Uuid,
    /// Root seed.
    pub seed: i64,
    /// Authoritative lifecycle status. (The status embedded in a stored snapshot
    /// is the one the state had when it was resolved; pause/resume change only
    /// this column.)
    pub status: GameStatus,
    /// Tick of the latest snapshot: `first_tick` until the first commit, then
    /// the last committed tick.
    pub tick: i64,
    /// Tick of the initial snapshot — the first tick resolved.
    pub first_tick: i64,
    /// Number of committed ticks.
    pub committed_ticks: i64,
    /// Balance profile name.
    pub balance_profile: String,
    /// Creation parameters.
    pub params: Value,
    /// Row creation time.
    pub created_at: DateTime<Utc>,
    /// Last status change or tick commit.
    pub updated_at: DateTime<Utc>,
    /// Optimistic-concurrency counter.
    pub version: i64,
}

impl GameSummary {
    /// The only tick [`crate::GameRepository::commit_tick`] will accept next.
    #[must_use]
    pub fn next_tick(&self) -> i64 {
        self.first_tick + self.committed_ticks
    }
}

/// Keyset cursor of the game listing (newest first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameCursor {
    /// `created_at` of the last row of the previous page.
    pub created_at: DateTime<Utc>,
    /// `id` of the last row of the previous page.
    pub id: Uuid,
}

/// Filter and page of [`crate::GameRepository::list`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ListGames {
    /// Only games in this status.
    pub status: Option<GameStatus>,
    /// Page size; clamped to `1..=`[`crate::MAX_GAMES_PAGE`]. `0` means the maximum.
    pub limit: u32,
    /// Resume after this row (`None` = first page).
    pub after: Option<GameCursor>,
}

/// One page of games.
#[derive(Debug, Clone, PartialEq)]
pub struct GamesPage {
    /// The rows, newest first.
    pub games: Vec<GameSummary>,
    /// Cursor for the next page; `None` when this was the last one.
    pub next: Option<GameCursor>,
}

/// One public event of a tick, as offered to a commit.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRecord {
    /// Resolver emission order within the tick: `>= 0`, strictly increasing.
    pub seq: i32,
    /// Event kind (free text: new kinds need no migration). Non-blank.
    pub event_type: String,
    /// The event's wire payload.
    pub payload: Value,
}

impl EventRecord {
    /// Builds a record, serialising `payload`.
    ///
    /// # Errors
    /// [`Invalid::Encode`] if `payload` cannot be serialised.
    pub fn new<T: Serialize + ?Sized>(
        seq: i32,
        event_type: impl Into<String>,
        payload: &T,
    ) -> Result<Self> {
        Ok(Self {
            seq,
            event_type: event_type.into(),
            payload: to_json("event payload", payload)?,
        })
    }
}

/// One public event read back from the log.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    /// Tick the event belongs to.
    pub tick: i64,
    /// Emission order within the tick.
    pub seq: i32,
    /// Event kind.
    pub event_type: String,
    /// The event's wire payload.
    pub payload: Value,
}

/// A page of the public event log (`GET /api/games/{id}/events`).
#[derive(Debug, Clone, PartialEq)]
pub struct EventsPage {
    /// Events with `tick >= from_tick`, ordered by `(tick, seq)`. A page always
    /// ends on a tick boundary: a tick's events are never split across pages.
    pub events: Vec<StoredEvent>,
    /// The `fromTick` of the next page, or `-1` at the end of the log.
    pub next_from_tick: i64,
}

/// Everything one resolved tick persists, written in a single transaction.
#[derive(Debug, Clone, Copy)]
pub struct TickCommit<'a> {
    /// Match.
    pub game_id: Uuid,
    /// The tick that was resolved. Must be the game's next consecutive tick and
    /// equal to `state.tick()`.
    pub tick: i64,
    /// The post-resolution state (its hash becomes the tick's witness).
    pub state: &'a StateSnapshot,
    /// Lifecycle status after this tick: `RUNNING`, or a legal move out of it
    /// (`CONCLUDED` when a victory fired, `PAUSED`).
    pub status: GameStatus,
    /// When set, the commit is refused unless the game row is at this version.
    pub expected_version: Option<i64>,
    /// The validated action batch the resolver consumed (the replay input).
    pub actions: &'a Value,
    /// The tick's negotiation messages (audit only).
    pub messages: &'a Value,
    /// The tick's public events, in emission order.
    pub events: &'a [EventRecord],
}

/// What a successful [`crate::GameRepository::commit_tick`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitOutcome {
    /// The committed tick.
    pub tick: i64,
    /// The game row's version after the commit.
    pub version: i64,
    /// The game's status after the commit.
    pub status: GameStatus,
    /// Rows appended to `event_log`.
    pub events_inserted: u64,
    /// Whether a `KEYFRAME` snapshot was written for this tick.
    pub keyframe_written: bool,
    /// Serialised state size in bytes.
    pub state_bytes: usize,
    /// Wall time of the whole transaction (for metrics; never an engine input).
    pub elapsed: Duration,
}

/// One row of the append-only tick log.
#[derive(Debug, Clone, PartialEq)]
pub struct TickLogEntry {
    /// The tick.
    pub tick: i64,
    /// The validated action batch, exactly as committed.
    pub actions: Value,
    /// The negotiation messages.
    pub messages: Value,
    /// Hash of the post-resolution state.
    pub state_hash: String,
    /// Number of public events the tick emitted.
    pub event_count: i32,
    /// Commit time.
    pub committed_at: DateTime<Utc>,
}

/// Scrub-bar metadata of a match (`GET /api/games/{id}/replay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayManifest {
    /// Match.
    pub game_id: Uuid,
    /// Reproducibility root.
    pub game_seed: i64,
    /// Balance profile name.
    pub balance_profile: String,
    /// Current lifecycle status.
    pub status: GameStatus,
    /// First replayable tick.
    pub first_tick: i64,
    /// Last replayable tick. Meaningful only when `tick_count > 0`.
    pub last_tick: i64,
    /// Number of replayable ticks; `0` means nothing was resolved yet.
    pub tick_count: i64,
}

/// Where to start folding from to reach a target tick.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayBase {
    /// The verified base snapshot (`KEYFRAME`, or `INITIAL` when no keyframe is
    /// at or before the target).
    pub snapshot: LoadedSnapshot,
    /// First tick whose logged actions must be re-resolved on top of the
    /// snapshot. For an `INITIAL` base this is the snapshot's own tick (it is a
    /// pre-resolution state); for a `KEYFRAME` it is the tick after it. When it
    /// is greater than the target, the snapshot already *is* the target state.
    pub replay_from_tick: i64,
}

/// Sovereign configuration of one seat, plus who owns it.
#[derive(Debug, Clone, PartialEq)]
pub struct FactionConfig {
    /// Match.
    pub game_id: Uuid,
    /// Seat (the engine faction id, e.g. `faction-1`).
    pub seat_id: String,
    /// Verified principal owning the seat; `None` = unclaimed.
    pub owner_principal: Option<String>,
    /// Persona text.
    pub persona: String,
    /// Goals (a JSON array).
    pub goals: Value,
    /// Hard constraints (a JSON array).
    pub hard_constraints: Value,
    /// Orchestration tier.
    pub model_tier: String,
    /// Which Sovereign sits the seat.
    pub seat_type: String,
    /// The owner's display name for the Sovereign (`None` = the default name).
    /// Presentation only: never engine state.
    pub display_name: Option<String>,
    /// Last change.
    pub updated_at: DateTime<Utc>,
}

/// Input of [`crate::FactionConfigRepository::upsert`]. Ownership is not part
/// of it: an upsert never changes who owns a seat.
#[derive(Debug, Clone, Copy)]
pub struct FactionConfigUpsert<'a> {
    /// Match.
    pub game_id: Uuid,
    /// Seat.
    pub seat_id: &'a str,
    /// Persona text.
    pub persona: &'a str,
    /// Goals.
    pub goals: &'a Value,
    /// Hard constraints.
    pub hard_constraints: &'a Value,
    /// Orchestration tier (non-blank).
    pub model_tier: &'a str,
    /// Sovereign kind (non-blank).
    pub seat_type: &'a str,
}

/// A seat reference.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SeatRef {
    /// Match.
    pub game_id: Uuid,
    /// Seat.
    pub seat_id: String,
    /// The owner's display name of the seat (`None` = its default name).
    pub display_name: Option<String>,
}

/// Serialises any value to a JSON tree, preserving floats exactly.
///
/// # Errors
/// [`Invalid::Encode`] if `value` cannot be serialised.
pub fn to_json<T: Serialize + ?Sized>(what: &'static str, value: &T) -> Result<Value> {
    Ok(serde_json::to_value(value).map_err(|source| Invalid::Encode { what, source })?)
}

#[cfg(test)]
mod tests {
    use stellar_engine::testkit::samples;

    use super::*;

    #[test]
    fn snapshot_carries_the_engine_hash_and_head_fields() {
        let state = samples::game_state();
        let snapshot = StateSnapshot::encode(&state).unwrap();
        assert_eq!(snapshot.hash(), sha256_hex(&state));
        assert_eq!(snapshot.tick(), state.tick);
        assert_eq!(snapshot.seed(), state.game_seed);
        assert_eq!(snapshot.status(), state.status);
        assert_eq!(snapshot.balance_profile(), state.balance_profile_name);
        let decoded: GameState = serde_json::from_str(snapshot.json()).unwrap();
        assert_eq!(decoded, state);
    }

    #[test]
    fn verification_accepts_an_intact_snapshot_and_names_each_defect() {
        let state = samples::game_state();
        let snapshot = StateSnapshot::encode(&state).unwrap();
        let verify = |tick, json: &str, hash: &str| {
            verify_snapshot(SnapshotKind::Latest, tick, json, hash.to_owned())
        };

        let loaded = verify(state.tick, snapshot.json(), snapshot.hash()).unwrap();
        assert_eq!(loaded.state, state);
        assert_eq!(loaded.state_hash, snapshot.hash());

        assert_eq!(
            verify(state.tick + 1, snapshot.json(), snapshot.hash()),
            Err(CorruptReason::TickMismatch {
                state_tick: state.tick
            })
        );
        let wrong = "0".repeat(64);
        assert_eq!(
            verify(state.tick, snapshot.json(), &wrong),
            Err(CorruptReason::HashMismatch {
                stored: wrong.clone(),
                computed: snapshot.hash().to_owned()
            })
        );
        assert!(matches!(
            verify(state.tick, "{", snapshot.hash()),
            Err(CorruptReason::Undecodable(_))
        ));
        // A sign flip on a zero is a different state: the hash must notice.
        let mut flipped = state.clone();
        let faction = flipped.factions.values_mut().next().unwrap();
        faction.stockpiles.tech = 0.0;
        let zero = StateSnapshot::encode(&flipped).unwrap();
        flipped
            .factions
            .values_mut()
            .next()
            .unwrap()
            .stockpiles
            .tech = -0.0;
        let negative_zero = StateSnapshot::encode(&flipped).unwrap();
        assert_ne!(zero.hash(), negative_zero.hash());
        assert!(matches!(
            verify(state.tick, zero.json(), negative_zero.hash()),
            Err(CorruptReason::HashMismatch { .. })
        ));
    }

    #[test]
    fn snapshot_kinds_use_the_stored_spelling() {
        let kinds = [
            SnapshotKind::Initial,
            SnapshotKind::Latest,
            SnapshotKind::Keyframe,
        ];
        assert_eq!(
            kinds.map(SnapshotKind::as_str),
            ["INITIAL", "LATEST", "KEYFRAME"]
        );
        assert_eq!(SnapshotKind::Keyframe.to_string(), "KEYFRAME");
    }
}
