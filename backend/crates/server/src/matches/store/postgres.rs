//! [`MatchStore`] over PostgreSQL (the `stellar-persistence` repositories).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use stellar_engine::state::GameStatus;
use stellar_persistence::{
    Conflict, Database, Error as DbError, FactionConfigRepository, FactionConfigUpsert,
    GameRepository, ListGames, NewGame, TickCommit,
};
use uuid::Uuid;

use super::{
    CommitOutcome, EventsPage, FactionConfig, GameSummary, LoadedSnapshot, MatchStore, NewMatch,
    ReplayBase, SeatName, SeatRef, SeatWrite, StoreConflict, StoreError, StoreResult, TickCommitRequest,
    TickLogEntry,
};

/// The durable store. Cheap to clone (a connection pool).
#[derive(Debug, Clone)]
pub struct PostgresStore {
    db: Database,
    games: GameRepository,
    seats: FactionConfigRepository,
}

impl PostgresStore {
    /// A store on an already connected (and migrated) database, writing a replay keyframe
    /// every `keyframe_interval` ticks (`0` = never).
    #[must_use]
    pub fn new(db: Database, keyframe_interval: u32) -> Self {
        Self {
            games: GameRepository::new(&db).with_keyframe_interval(keyframe_interval),
            seats: FactionConfigRepository::new(&db),
            db,
        }
    }

    /// Connects, applies the embedded migrations and returns the store.
    ///
    /// # Errors
    /// [`StoreError::Unavailable`] when the database cannot be reached or migrated.
    pub async fn connect(
        url: &str,
        max_connections: u32,
        keyframe_interval: u32,
    ) -> StoreResult<Self> {
        let db = Database::connect(url, max_connections).await.map_err(map)?;
        db.migrate().await.map_err(map)?;
        Ok(Self::new(db, keyframe_interval))
    }

    /// The underlying database handle.
    #[must_use]
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Closes the pool (graceful shutdown).
    pub async fn close(&self) {
        self.db.close().await;
    }
}

fn map(error: DbError) -> StoreError {
    let transient = error.is_transient();
    match error {
        DbError::NotFound(entity) => StoreError::NotFound(entity.to_string()),
        DbError::Conflict(conflict) => StoreError::Conflict(match conflict {
            Conflict::GameExists(_) => StoreConflict::GameExists,
            Conflict::SeatOwned { .. } => StoreConflict::SeatOwned,
            Conflict::DisplayNameTaken { .. } => StoreConflict::DisplayNameTaken,
            Conflict::TickAlreadyCommitted { tick, expected, .. } => {
                StoreConflict::TickAlreadyCommitted { tick, expected }
            }
            Conflict::TickGap { tick, expected, .. } => StoreConflict::TickGap { tick, expected },
            Conflict::VersionMismatch {
                expected, actual, ..
            } => StoreConflict::VersionMismatch { expected, actual },
            Conflict::IllegalTransition { from, to, .. } => {
                StoreConflict::IllegalTransition { from, to }
            }
            Conflict::NotRunning { status, .. } => StoreConflict::NotRunning { status },
            // `Conflict` is non-exhaustive: an unknown conflict is still "nothing changed".
            other => {
                return StoreError::Unavailable {
                    transient: false,
                    message: other.to_string(),
                };
            }
        }),
        corrupt @ DbError::Corrupt { .. } => StoreError::Corrupt(corrupt.to_string()),
        DbError::Invalid(invalid) => StoreError::Invalid(invalid.to_string()),
        other => StoreError::Unavailable {
            transient,
            message: other.to_string(),
        },
    }
}

#[async_trait]
impl MatchStore for PostgresStore {
    fn kind(&self) -> &'static str {
        "postgres"
    }

    async fn ping(&self) -> StoreResult<()> {
        self.db.ping().await.map_err(map)
    }

    async fn create_match(&self, new: NewMatch) -> StoreResult<GameSummary> {
        let summary = self
            .games
            .create(NewGame {
                id: new.id,
                initial: &new.initial,
                params: &new.params,
            })
            .await
            .map_err(map)?;
        let empty = serde_json::Value::Array(Vec::new());
        for seat in &new.seats {
            let written = self
                .seats
                .upsert(FactionConfigUpsert {
                    game_id: new.id,
                    seat_id: &seat.seat_id,
                    persona: "",
                    goals: &empty,
                    hard_constraints: &empty,
                    model_tier: &seat.model_tier,
                    seat_type: &seat.seat_type,
                })
                .await;
            if let Err(error) = written {
                // A match without its seat rows is unusable: take it back out. The seat
                // types also live in the game params, so even a failed clean-up cannot
                // produce a match that seats the wrong bots.
                if let Err(cleanup) = self.games.delete(new.id).await {
                    tracing::error!(game_id = %new.id, error = %cleanup, "could not remove a half-created match");
                }
                return Err(map(error));
            }
        }
        Ok(summary)
    }

    async fn get(&self, id: Uuid) -> StoreResult<GameSummary> {
        self.games.get(id).await.map_err(map)
    }

    async fn list(&self, status: Option<GameStatus>, limit: u32) -> StoreResult<Vec<GameSummary>> {
        self.games
            .list(ListGames {
                status,
                limit,
                after: None,
            })
            .await
            .map(|page| page.games)
            .map_err(map)
    }

    async fn list_resumable(
        &self,
        after: Option<Uuid>,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>> {
        self.games.list_resumable(after, limit).await.map_err(map)
    }

    async fn unfinished_created_by(
        &self,
        principal: &str,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>> {
        self.games
            .list_unfinished_by_creator(principal, limit)
            .await
            .map_err(map)
    }

    async fn list_idle(&self, before: DateTime<Utc>, limit: u32) -> StoreResult<Vec<GameSummary>> {
        self.games.list_idle(before, limit).await.map_err(map)
    }

    async fn delete_match(&self, id: Uuid) -> StoreResult<()> {
        self.games.delete(id).await.map_err(map)
    }

    async fn update_status(
        &self,
        id: Uuid,
        to: GameStatus,
        expected_version: i64,
    ) -> StoreResult<GameSummary> {
        self.games
            .update_status(id, to, expected_version)
            .await
            .map_err(map)
    }

    async fn commit_tick(&self, commit: &TickCommitRequest) -> StoreResult<CommitOutcome> {
        self.games
            .commit_tick(TickCommit {
                game_id: commit.game_id,
                tick: commit.tick,
                state: &commit.state,
                status: commit.status,
                expected_version: commit.expected_version,
                actions: &commit.actions,
                messages: &commit.messages,
                events: &commit.events,
            })
            .await
            .map_err(map)
    }

    async fn load_latest(&self, id: Uuid) -> StoreResult<LoadedSnapshot> {
        self.games.load_latest(id).await.map_err(map)
    }

    async fn load_replay_base(&self, id: Uuid, target_tick: i64) -> StoreResult<ReplayBase> {
        self.games
            .load_replay_base(id, target_tick)
            .await
            .map_err(map)
    }

    async fn tick_log_range(
        &self,
        id: Uuid,
        from_tick: i64,
        to_tick: i64,
        limit: u32,
    ) -> StoreResult<Vec<TickLogEntry>> {
        self.games
            .tick_log_range(id, from_tick, to_tick, limit)
            .await
            .map_err(map)
    }

    async fn events_page(&self, id: Uuid, from_tick: i64, limit: u32) -> StoreResult<EventsPage> {
        self.games
            .events_page(id, from_tick, limit)
            .await
            .map_err(map)
    }

    async fn seats(&self, id: Uuid) -> StoreResult<Vec<FactionConfig>> {
        self.seats.list_by_game(id).await.map_err(map)
    }

    async fn seat(&self, id: Uuid, seat_id: &str) -> StoreResult<Option<FactionConfig>> {
        self.seats.get(id, seat_id).await.map_err(map)
    }

    async fn upsert_seat(&self, write: SeatWrite) -> StoreResult<FactionConfig> {
        self.seats
            .upsert(FactionConfigUpsert {
                game_id: write.game_id,
                seat_id: &write.seat_id,
                persona: &write.persona,
                goals: &write.goals,
                hard_constraints: &write.hard_constraints,
                model_tier: &write.model_tier,
                seat_type: &write.seat_type,
            })
            .await
            .map_err(map)
    }

    async fn set_display_name(
        &self,
        id: Uuid,
        seat_id: &str,
        name: Option<SeatName>,
    ) -> StoreResult<FactionConfig> {
        let name = name.as_ref().map(|n| (n.name.as_str(), n.key.as_str()));
        self.seats
            .set_display_name(id, seat_id, name)
            .await
            .map_err(map)
    }

    async fn bind_owner(
        &self,
        id: Uuid,
        seat_id: &str,
        principal: &str,
    ) -> StoreResult<FactionConfig> {
        self.seats
            .bind_owner(id, seat_id, principal)
            .await
            .map_err(map)
    }

    async fn claim_free_seat(
        &self,
        id: Uuid,
        principal: &str,
        seat_type: Option<&str>,
    ) -> StoreResult<Option<FactionConfig>> {
        self.seats
            .claim_free_seat(id, principal, seat_type)
            .await
            .map_err(map)
    }

    async fn seats_owned_by(&self, principal: &str, limit: u32) -> StoreResult<Vec<SeatRef>> {
        self.seats
            .seats_owned_by(principal, limit)
            .await
            .map_err(map)
    }
}
