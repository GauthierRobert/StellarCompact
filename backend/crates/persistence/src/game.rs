//! Matches: the `game` row, state snapshots, the tick log and the event log.

use std::time::Instant;

use futures_util::stream::{self, Stream, TryStreamExt};
use serde_json::Value;
use sqlx::postgres::{PgPool, PgRow};
use sqlx::types::Json;
use sqlx::{Postgres, Row, Transaction};
use stellar_engine::state::{GameStatus, lifecycle};
use uuid::Uuid;

use crate::db::Database;
use crate::error::{
    Conflict, Entity, Error, Invalid, Result, is_tick_order_violation, is_unique_violation,
};
use crate::model::{
    CommitOutcome, EventRecord, EventsPage, GameCursor, GameSummary, GamesPage, ListGames,
    LoadedSnapshot, NewGame, ReplayBase, ReplayManifest, SnapshotKind, StoredEvent, TickCommit,
    TickLogEntry, verify_snapshot,
};

/// Largest page of [`GameRepository::list`] / [`GameRepository::list_resumable`].
pub const MAX_GAMES_PAGE: u32 = 200;
/// Largest `limit` of [`GameRepository::events_page`] (the REST maximum).
pub const MAX_EVENTS_PAGE: u32 = 1000;
/// Most public events one tick may commit. Bounds every per-tick read.
pub const MAX_EVENTS_PER_TICK: usize = 10_000;
/// Largest page of [`GameRepository::tick_log_range`].
pub const MAX_TICK_LOG_PAGE: u32 = 256;
/// Default spacing of `KEYFRAME` snapshots, in ticks.
pub const DEFAULT_KEYFRAME_INTERVAL: u32 = 64;

/// Rows fetched per round trip by [`GameRepository::tick_log_stream`].
const TICK_LOG_STREAM_PAGE: u32 = 64;

const GAME_COLS: &str = "id, seed, status, tick, first_tick, committed_ticks, balance_profile, \
                         params, created_at, updated_at, version";

/// Repository of matches and their logs. Cheap to clone.
#[derive(Debug, Clone)]
pub struct GameRepository {
    pool: PgPool,
    keyframe_interval: u32,
}

impl GameRepository {
    /// A repository on `db` writing a keyframe every
    /// [`DEFAULT_KEYFRAME_INTERVAL`] ticks.
    #[must_use]
    pub fn new(db: &Database) -> Self {
        Self {
            pool: db.pool().clone(),
            keyframe_interval: DEFAULT_KEYFRAME_INTERVAL,
        }
    }

    /// Writes a `KEYFRAME` snapshot for every committed tick divisible by
    /// `interval` (`0` disables keyframes). Smaller = cheaper replay seeks,
    /// more storage (one full state per keyframe).
    #[must_use]
    pub fn with_keyframe_interval(mut self, interval: u32) -> Self {
        self.keyframe_interval = interval;
        self
    }

    /// The configured keyframe spacing (`0` = disabled).
    #[must_use]
    pub fn keyframe_interval(&self) -> u32 {
        self.keyframe_interval
    }

    // ---- game row -----------------------------------------------------------

    /// Creates a match: the `game` row plus its `INITIAL` and `LATEST`
    /// snapshots, in one transaction.
    ///
    /// # Errors
    /// [`Conflict::GameExists`] if the id is taken (nothing is changed, so a
    /// retried create is safe); [`Invalid::Blank`] for a blank balance profile.
    #[tracing::instrument(name = "db.game.create", skip_all, fields(game_id = %new.id), err(level = "warn"))]
    pub async fn create(&self, new: NewGame<'_>) -> Result<GameSummary> {
        let initial = new.initial;
        if initial.balance_profile().trim().is_empty() {
            return Err(Invalid::Blank("balance profile").into());
        }
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "INSERT INTO game (id, seed, status, tick, first_tick, balance_profile, params) \
             VALUES ($1, $2, $3, $4, $4, $5, $6) \
             ON CONFLICT (id) DO NOTHING RETURNING {GAME_COLS}"
        );
        let row = sqlx::query(&sql)
            .bind(new.id)
            .bind(initial.seed())
            .bind(initial.status().name())
            .bind(initial.tick())
            .bind(initial.balance_profile())
            .bind(Json(new.params))
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Conflict::GameExists(new.id))?;
        let summary = game_from_row(&row)?;

        sqlx::query(
            "INSERT INTO game_snapshot (game_id, kind, tick, state, state_hash) \
             SELECT $1, k, $2, $3::json, $4 FROM unnest(ARRAY['INITIAL', 'LATEST']) AS k",
        )
        .bind(new.id)
        .bind(initial.tick())
        .bind(initial.json())
        .bind(initial.hash())
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(summary)
    }

    /// Reads one match.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no such game.
    #[tracing::instrument(name = "db.game.get", skip_all, fields(game_id = %id), err(level = "debug"))]
    pub async fn get(&self, id: Uuid) -> Result<GameSummary> {
        let sql = format!("SELECT {GAME_COLS} FROM game WHERE id = $1");
        let row = sqlx::query(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(Error::NotFound(Entity::Game(id)))?;
        game_from_row(&row)
    }

    /// Lists matches, newest first, one bounded page at a time.
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.game.list", skip_all, err)]
    pub async fn list(&self, request: ListGames) -> Result<GamesPage> {
        let limit = clamp_limit(request.limit, MAX_GAMES_PAGE);
        let sql = format!(
            "SELECT {GAME_COLS} FROM game \
             WHERE ($1::text IS NULL OR status = $1) \
               AND ($2::timestamptz IS NULL OR (created_at, id) < ($2, $3)) \
             ORDER BY created_at DESC, id DESC LIMIT $4"
        );
        let rows = sqlx::query(&sql)
            .bind(request.status.map(GameStatus::name))
            .bind(request.after.map(|c| c.created_at))
            .bind(request.after.map(|c| c.id))
            .bind(i64::from(limit) + 1)
            .fetch_all(&self.pool)
            .await?;
        let mut games = rows.iter().map(game_from_row).collect::<Result<Vec<_>>>()?;
        let has_more = games.len() > limit as usize;
        games.truncate(limit as usize);
        let next = match games.last() {
            Some(last) if has_more => Some(GameCursor {
                created_at: last.created_at,
                id: last.id,
            }),
            _ => None,
        };
        Ok(GamesPage { games, next })
    }

    /// The boot-time resume scan: matches that are `RUNNING` or `PAUSED`,
    /// ordered by id. Pass the last id of the previous page as `after` and
    /// repeat until fewer than `limit` rows come back.
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.game.list_resumable", skip_all, err)]
    pub async fn list_resumable(
        &self,
        after: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<GameSummary>> {
        let limit = clamp_limit(limit, MAX_GAMES_PAGE);
        let sql = format!(
            "SELECT {GAME_COLS} FROM game \
             WHERE status IN ('RUNNING', 'PAUSED') AND ($1::uuid IS NULL OR id > $1) \
             ORDER BY id LIMIT $2"
        );
        let rows = sqlx::query(&sql)
            .bind(after)
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(game_from_row).collect()
    }

    /// The unfinished matches (`CREATED`, `LOBBY`, `RUNNING`, `PAUSED`) whose creation
    /// parameters record `creator` as `createdBy`, newest first. Quota accounting: callers
    /// pass their cap plus one as `limit`.
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.game.list_unfinished_by_creator", skip_all, err)]
    pub async fn list_unfinished_by_creator(
        &self,
        creator: &str,
        limit: u32,
    ) -> Result<Vec<GameSummary>> {
        let limit = clamp_limit(limit, MAX_GAMES_PAGE);
        let sql = format!(
            "SELECT {GAME_COLS} FROM game \
             WHERE status IN ('CREATED', 'LOBBY', 'RUNNING', 'PAUSED') \
               AND params->>'createdBy' = $1 \
             ORDER BY created_at DESC, id DESC LIMIT $2"
        );
        let rows = sqlx::query(&sql)
            .bind(creator)
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(game_from_row).collect()
    }

    /// Matches that are not ticking (`CREATED`, `LOBBY`, `PAUSED`) and were last touched
    /// before `before`, least recently touched first (the idle-match sweep).
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.game.list_idle", skip_all, err)]
    pub async fn list_idle(
        &self,
        before: chrono::DateTime<chrono::Utc>,
        limit: u32,
    ) -> Result<Vec<GameSummary>> {
        let limit = clamp_limit(limit, MAX_GAMES_PAGE);
        let sql = format!(
            "SELECT {GAME_COLS} FROM game \
             WHERE status IN ('CREATED', 'LOBBY', 'PAUSED') AND updated_at < $1 \
             ORDER BY updated_at, id LIMIT $2"
        );
        let rows = sqlx::query(&sql)
            .bind(before)
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(game_from_row).collect()
    }

    /// Moves a match to `to` under an optimistic lock, bumping its version.
    /// Only the `game` row changes; the stored snapshots keep the status they
    /// were resolved with.
    ///
    /// # Errors
    /// [`Error::NotFound`]; [`Conflict::VersionMismatch`] if the row is not at
    /// `expected_version`; [`Conflict::IllegalTransition`] if the engine's
    /// lifecycle state machine forbids the move.
    #[tracing::instrument(name = "db.game.update_status", skip_all, fields(game_id = %id, to = %to), err(level = "warn"))]
    pub async fn update_status(
        &self,
        id: Uuid,
        to: GameStatus,
        expected_version: i64,
    ) -> Result<GameSummary> {
        let mut tx = self.pool.begin().await?;
        let head = lock_game(&mut tx, id).await?;
        if head.version != expected_version {
            return Err(Conflict::VersionMismatch {
                game_id: id,
                expected: expected_version,
                actual: head.version,
            }
            .into());
        }
        if !lifecycle::can_transition(head.status, to) {
            return Err(Conflict::IllegalTransition {
                game_id: id,
                from: head.status,
                to,
            }
            .into());
        }
        let sql = format!(
            "UPDATE game SET status = $2, version = version + 1, updated_at = now() \
             WHERE id = $1 RETURNING {GAME_COLS}"
        );
        let row = sqlx::query(&sql)
            .bind(id)
            .bind(to.name())
            .fetch_one(&mut *tx)
            .await?;
        let summary = game_from_row(&row)?;
        tx.commit().await?;
        Ok(summary)
    }

    /// Deletes a match and, by cascade, its snapshots, logs and seat
    /// configuration. This is the only way log rows ever disappear.
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no such game.
    #[tracing::instrument(name = "db.game.delete", skip_all, fields(game_id = %id), err(level = "warn"))]
    pub async fn delete(&self, id: Uuid) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        // A long match cascades over a large log; do not let the session's
        // statement timeout abort a legitimate delete half-way (it would only
        // roll back, but it could never succeed).
        sqlx::query("SET LOCAL statement_timeout = 0")
            .execute(&mut *tx)
            .await?;
        let deleted = sqlx::query("DELETE FROM game WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if deleted == 0 {
            return Err(Error::NotFound(Entity::Game(id)));
        }
        tx.commit().await?;
        Ok(())
    }

    // ---- tick commit --------------------------------------------------------

    /// Persists one resolved tick atomically: the tick-log row, its public
    /// events, the `LATEST` snapshot (and a `KEYFRAME` when due) and the game
    /// row's tick/status/version — all or nothing.
    ///
    /// The game row is locked for the duration, so commits to one game are
    /// serialised while commits to different games run in parallel. Call this
    /// **before** publishing the tick.
    ///
    /// # Errors
    /// Nothing is persisted on any error.
    /// * [`Error::NotFound`] — no such game.
    /// * [`Conflict::TickAlreadyCommitted`] — `tick` is at or behind the last
    ///   committed tick (e.g. a retry of a commit that did land).
    /// * [`Conflict::TickGap`] — `tick` is ahead of the next consecutive tick.
    /// * [`Conflict::VersionMismatch`] — `expected_version` was given and is stale.
    /// * [`Conflict::NotRunning`] — the game is not `RUNNING`.
    /// * [`Conflict::IllegalTransition`] — `status` is neither `RUNNING` nor a
    ///   legal move out of it.
    /// * [`Error::Invalid`] — malformed input (state at another tick, bad event
    ///   `seq`s, blank event type, too many events, unserialisable JSON).
    #[tracing::instrument(
        name = "db.game.commit_tick",
        skip_all,
        fields(game_id = %commit.game_id, tick = commit.tick, events = commit.events.len()),
        err(level = "warn")
    )]
    pub async fn commit_tick(&self, commit: TickCommit<'_>) -> Result<CommitOutcome> {
        let started = Instant::now();
        let game_id = commit.game_id;
        let events = EncodedEvents::encode(commit.events)?;
        if commit.state.tick() != commit.tick {
            return Err(Invalid::StateTickMismatch {
                commit_tick: commit.tick,
                state_tick: commit.state.tick(),
            }
            .into());
        }
        let actions = encode("actions", commit.actions)?;

        let mut tx = self.pool.begin().await?;
        let head = lock_game(&mut tx, game_id).await?;

        let expected = head.first_tick + head.committed_ticks;
        if commit.tick < expected {
            return Err(Conflict::TickAlreadyCommitted {
                game_id,
                tick: commit.tick,
                expected,
            }
            .into());
        }
        if commit.tick > expected {
            return Err(Conflict::TickGap {
                game_id,
                tick: commit.tick,
                expected,
            }
            .into());
        }
        if let Some(expected_version) = commit.expected_version
            && expected_version != head.version
        {
            return Err(Conflict::VersionMismatch {
                game_id,
                expected: expected_version,
                actual: head.version,
            }
            .into());
        }
        if head.status != GameStatus::Running {
            return Err(Conflict::NotRunning {
                game_id,
                status: head.status,
            }
            .into());
        }
        if commit.status != GameStatus::Running
            && !lifecycle::can_transition(GameStatus::Running, commit.status)
        {
            return Err(Conflict::IllegalTransition {
                game_id,
                from: GameStatus::Running,
                to: commit.status,
            }
            .into());
        }

        // 1. The tick-log row (the replay input + hash witness).
        sqlx::query(
            "INSERT INTO tick_log (game_id, tick, actions, messages, state_hash, event_count) \
             VALUES ($1, $2, $3::json, $4, $5, $6)",
        )
        .bind(game_id)
        .bind(commit.tick)
        .bind(&actions)
        .bind(Json(commit.messages))
        .bind(commit.state.hash())
        .bind(events.len_i32())
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            // Backstops: the row lock + cursor check above make these unreachable
            // through this method, but the constraints are the last word.
            if is_unique_violation(&e) {
                Conflict::TickAlreadyCommitted {
                    game_id,
                    tick: commit.tick,
                    expected,
                }
                .into()
            } else if is_tick_order_violation(&e) {
                Conflict::TickGap {
                    game_id,
                    tick: commit.tick,
                    expected,
                }
                .into()
            } else {
                Error::Database(e)
            }
        })?;

        // 2. The tick's public events, in one round trip.
        let events_inserted = if events.is_empty() {
            0
        } else {
            sqlx::query(
                "INSERT INTO event_log (game_id, tick, seq, event_type, payload) \
                 SELECT $1, $2, e.seq, e.event_type, e.payload::jsonb \
                 FROM UNNEST($3::int4[], $4::text[], $5::text[]) AS e(seq, event_type, payload)",
            )
            .bind(game_id)
            .bind(commit.tick)
            .bind(&events.seqs)
            .bind(&events.types)
            .bind(&events.payloads)
            .execute(&mut *tx)
            .await?
            .rows_affected()
        };

        // 3. The resume point.
        let updated = sqlx::query(
            "UPDATE game_snapshot SET tick = $2, state = $3::json, state_hash = $4, \
                    written_at = now() \
             WHERE game_id = $1 AND kind = 'LATEST'",
        )
        .bind(game_id)
        .bind(commit.tick)
        .bind(commit.state.json())
        .bind(commit.state.hash())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated == 0 {
            insert_snapshot(&mut tx, game_id, SnapshotKind::Latest, &commit).await?;
        }

        // 4. A keyframe, when due.
        let keyframe_written = self.keyframe_due(commit.tick, head.first_tick);
        if keyframe_written {
            insert_snapshot(&mut tx, game_id, SnapshotKind::Keyframe, &commit).await?;
        }

        // 5. Advance the game row.
        let version: i64 = sqlx::query_scalar(
            "UPDATE game SET tick = $2, committed_ticks = committed_ticks + 1, status = $3, \
                    version = version + 1, updated_at = now() \
             WHERE id = $1 RETURNING version",
        )
        .bind(game_id)
        .bind(commit.tick)
        .bind(commit.status.name())
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(CommitOutcome {
            tick: commit.tick,
            version,
            status: commit.status,
            events_inserted,
            keyframe_written,
            state_bytes: commit.state.json().len(),
            elapsed: started.elapsed(),
        })
    }

    fn keyframe_due(&self, tick: i64, first_tick: i64) -> bool {
        self.keyframe_interval > 0
            && tick > first_tick
            && tick % i64::from(self.keyframe_interval) == 0
    }

    // ---- snapshots ----------------------------------------------------------

    /// Loads the resume point: the post-resolution state of the last committed
    /// tick (or the initial state if no tick was committed), verified against
    /// its stored hash.
    ///
    /// # Errors
    /// [`Error::NotFound`]; [`Error::Corrupt`] if the stored state does not
    /// decode or no longer matches its hash.
    #[tracing::instrument(name = "db.snapshot.load_latest", skip_all, fields(game_id = %game_id), err)]
    pub async fn load_latest(&self, game_id: Uuid) -> Result<LoadedSnapshot> {
        self.load_required(game_id, SnapshotKind::Latest).await
    }

    /// Loads the immutable state the match was created with (the replay base).
    ///
    /// # Errors
    /// As [`GameRepository::load_latest`].
    #[tracing::instrument(name = "db.snapshot.load_initial", skip_all, fields(game_id = %game_id), err)]
    pub async fn load_initial(&self, game_id: Uuid) -> Result<LoadedSnapshot> {
        self.load_required(game_id, SnapshotKind::Initial).await
    }

    /// Loads the newest `KEYFRAME` at or before `tick`, if any.
    ///
    /// # Errors
    /// [`Error::Corrupt`] if the keyframe fails verification.
    #[tracing::instrument(name = "db.snapshot.load_keyframe", skip_all, fields(game_id = %game_id, tick), err)]
    pub async fn load_keyframe_at_or_before(
        &self,
        game_id: Uuid,
        tick: i64,
    ) -> Result<Option<LoadedSnapshot>> {
        self.load_snapshot(game_id, SnapshotKind::Keyframe, Some(tick))
            .await
    }

    /// Picks the cheapest verified base for replaying up to `target_tick`: the
    /// newest keyframe at or before it, else the initial snapshot.
    ///
    /// # Errors
    /// As [`GameRepository::load_latest`].
    #[tracing::instrument(name = "db.snapshot.load_replay_base", skip_all, fields(game_id = %game_id, target_tick), err)]
    pub async fn load_replay_base(&self, game_id: Uuid, target_tick: i64) -> Result<ReplayBase> {
        if let Some(snapshot) = self
            .load_keyframe_at_or_before(game_id, target_tick)
            .await?
        {
            let replay_from_tick = snapshot.tick + 1;
            return Ok(ReplayBase {
                snapshot,
                replay_from_tick,
            });
        }
        let snapshot = self.load_initial(game_id).await?;
        let replay_from_tick = snapshot.tick;
        Ok(ReplayBase {
            snapshot,
            replay_from_tick,
        })
    }

    async fn load_required(&self, game_id: Uuid, kind: SnapshotKind) -> Result<LoadedSnapshot> {
        if let Some(snapshot) = self.load_snapshot(game_id, kind, None).await? {
            return Ok(snapshot);
        }
        let game_exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM game WHERE id = $1)")
                .bind(game_id)
                .fetch_one(&self.pool)
                .await?;
        Err(Error::NotFound(if game_exists {
            Entity::Snapshot { game_id, kind }
        } else {
            Entity::Game(game_id)
        }))
    }

    async fn load_snapshot(
        &self,
        game_id: Uuid,
        kind: SnapshotKind,
        at_or_before: Option<i64>,
    ) -> Result<Option<LoadedSnapshot>> {
        let row = sqlx::query(
            "SELECT tick, state::text AS state, state_hash FROM game_snapshot \
             WHERE game_id = $1 AND kind = $2 AND ($3::bigint IS NULL OR tick <= $3) \
             ORDER BY tick DESC LIMIT 1",
        )
        .bind(game_id)
        .bind(kind.as_str())
        .bind(at_or_before)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let tick: i64 = row.try_get("tick")?;
        let json: String = row.try_get("state")?;
        let stored_hash: String = row.try_get("state_hash")?;

        // Decoding and hashing a whole state is CPU-bound: keep it off the
        // async workers.
        let verified =
            tokio::task::spawn_blocking(move || verify_snapshot(kind, tick, &json, stored_hash))
                .await
                .unwrap_or_else(|join| std::panic::resume_unwind(join.into_panic()));
        match verified {
            Ok(snapshot) => Ok(Some(snapshot)),
            Err(reason) => Err(Error::Corrupt {
                game_id,
                kind,
                tick,
                reason,
            }),
        }
    }

    // ---- tick log -----------------------------------------------------------

    /// Reads up to `limit` tick-log rows with `from_tick <= tick <= to_tick`,
    /// in tick order. `limit` is clamped to `1..=`[`MAX_TICK_LOG_PAGE`]; to
    /// continue, call again with `from_tick = last.tick + 1`.
    ///
    /// # Errors
    /// [`Error::Database`] on failure. An unknown game yields an empty page.
    #[tracing::instrument(name = "db.tick_log.range", skip_all, fields(game_id = %game_id, from_tick, to_tick), err)]
    pub async fn tick_log_range(
        &self,
        game_id: Uuid,
        from_tick: i64,
        to_tick: i64,
        limit: u32,
    ) -> Result<Vec<TickLogEntry>> {
        let limit = clamp_limit(limit, MAX_TICK_LOG_PAGE);
        let rows = sqlx::query(
            "SELECT tick, actions, messages, state_hash, event_count, committed_at \
             FROM tick_log WHERE game_id = $1 AND tick >= $2 AND tick <= $3 \
             ORDER BY tick LIMIT $4",
        )
        .bind(game_id)
        .bind(from_tick)
        .bind(to_tick)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(TickLogEntry {
                    tick: row.try_get("tick")?,
                    actions: row.try_get("actions")?,
                    messages: row.try_get("messages")?,
                    state_hash: row.try_get("state_hash")?,
                    event_count: row.try_get("event_count")?,
                    committed_at: row.try_get("committed_at")?,
                })
            })
            .collect()
    }

    /// Streams the tick log over `from_tick..=to_tick` in tick order with
    /// bounded memory (a small page is fetched at a time, on demand). This is
    /// the input of a replay fold.
    pub fn tick_log_stream(
        &self,
        game_id: Uuid,
        from_tick: i64,
        to_tick: i64,
    ) -> impl Stream<Item = Result<TickLogEntry>> + Send + 'static {
        let repo = self.clone();
        stream::try_unfold(Some(from_tick), move |next| {
            let repo = repo.clone();
            async move {
                let Some(from) = next else {
                    return Ok(None);
                };
                let page = repo
                    .tick_log_range(game_id, from, to_tick, TICK_LOG_STREAM_PAGE)
                    .await?;
                let next = match page.last() {
                    Some(last) if page.len() == TICK_LOG_STREAM_PAGE as usize => {
                        Some(last.tick + 1)
                    }
                    _ => None,
                };
                if page.is_empty() {
                    return Ok(None);
                }
                Ok::<_, Error>(Some((stream::iter(page.into_iter().map(Ok)), next)))
            }
        })
        .try_flatten()
    }

    /// Scrub-bar metadata of a match. `tick_count == 0` means no tick has been
    /// resolved (the REST layer answers `404` for that).
    ///
    /// # Errors
    /// [`Error::NotFound`] if there is no such game.
    #[tracing::instrument(name = "db.game.replay_manifest", skip_all, fields(game_id = %game_id), err(level = "debug"))]
    pub async fn replay_manifest(&self, game_id: Uuid) -> Result<ReplayManifest> {
        let game = self.get(game_id).await?;
        Ok(ReplayManifest {
            game_id,
            game_seed: game.seed,
            balance_profile: game.balance_profile,
            status: game.status,
            first_tick: game.first_tick,
            last_tick: game.tick,
            tick_count: game.committed_ticks,
        })
    }

    // ---- event log ----------------------------------------------------------

    /// Pages the public event log.
    ///
    /// **Cursor contract.** The cursor is a tick number, so a page always ends
    /// on a tick boundary:
    /// * Returned events all have `tick >= from_tick` (negative = from the
    ///   start), ordered by `(tick, seq)`; `limit` is clamped to
    ///   `1..=`[`MAX_EVENTS_PAGE`].
    /// * The page holds every event of each tick it contains. If `limit` would
    ///   cut a tick in two, that tick is left whole for the next page and
    ///   `next_from_tick` is that tick. If the *first* tick alone has more than
    ///   `limit` events, the page is that entire tick (the only case a page
    ///   exceeds `limit`; bounded by [`MAX_EVENTS_PER_TICK`]) — otherwise the
    ///   cursor could never advance past it.
    /// * `next_from_tick` is otherwise the tick after the last returned one,
    ///   and `-1` when the log has no events beyond this page.
    ///
    /// Following `next_from_tick` until `-1` therefore yields every event
    /// exactly once, in order. Ticks committed while paging appear at the end.
    ///
    /// # Errors
    /// [`Error::Database`] on failure. An unknown game yields an empty page.
    #[tracing::instrument(name = "db.event_log.page", skip_all, fields(game_id = %game_id, from_tick, limit), err)]
    pub async fn events_page(
        &self,
        game_id: Uuid,
        from_tick: i64,
        limit: u32,
    ) -> Result<EventsPage> {
        let limit = clamp_limit(limit, MAX_EVENTS_PAGE) as usize;
        let rows = sqlx::query(
            "SELECT tick, seq, event_type, payload FROM event_log \
             WHERE game_id = $1 AND tick >= $2 ORDER BY tick, seq LIMIT $3",
        )
        .bind(game_id)
        .bind(from_tick.max(0))
        .bind(limit as i64 + 1)
        .fetch_all(&self.pool)
        .await?;
        let mut events = rows
            .iter()
            .map(event_from_row)
            .collect::<Result<Vec<_>>>()?;

        if events.len() <= limit {
            return Ok(EventsPage {
                events,
                next_from_tick: -1,
            });
        }
        // There is at least one event beyond the page.
        let overflow_tick = events[limit].tick;
        events.truncate(limit);
        let last_tick = events[limit - 1].tick;
        if overflow_tick != last_tick {
            return Ok(EventsPage {
                events,
                next_from_tick: last_tick + 1,
            });
        }
        // The limit falls inside `last_tick`.
        let whole_ticks = events.partition_point(|e| e.tick < last_tick);
        if whole_ticks > 0 {
            events.truncate(whole_ticks);
            return Ok(EventsPage {
                events,
                next_from_tick: last_tick,
            });
        }
        // The page is a single tick larger than the limit: return all of it.
        let last_seq = events[limit - 1].seq;
        let rest = sqlx::query(
            "SELECT tick, seq, event_type, payload FROM event_log \
             WHERE game_id = $1 AND tick = $2 AND seq > $3 ORDER BY seq LIMIT $4",
        )
        .bind(game_id)
        .bind(last_tick)
        .bind(last_seq)
        .bind(MAX_EVENTS_PER_TICK as i64)
        .fetch_all(&self.pool)
        .await?;
        for row in &rest {
            events.push(event_from_row(row)?);
        }
        let more: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM event_log WHERE game_id = $1 AND tick > $2)",
        )
        .bind(game_id)
        .bind(last_tick)
        .fetch_one(&self.pool)
        .await?;
        Ok(EventsPage {
            events,
            next_from_tick: if more { last_tick + 1 } else { -1 },
        })
    }

    /// All public events of one tick, in emission order (a replay frame).
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.event_log.tick", skip_all, fields(game_id = %game_id, tick), err)]
    pub async fn events_for_tick(&self, game_id: Uuid, tick: i64) -> Result<Vec<StoredEvent>> {
        let rows = sqlx::query(
            "SELECT tick, seq, event_type, payload FROM event_log \
             WHERE game_id = $1 AND tick = $2 ORDER BY seq LIMIT $3",
        )
        .bind(game_id)
        .bind(tick)
        .bind(MAX_EVENTS_PER_TICK as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(event_from_row).collect()
    }
}

// ---- helpers ----------------------------------------------------------------

/// The columns of `game` a write decides on, read under `FOR UPDATE`.
struct GameHead {
    status: GameStatus,
    first_tick: i64,
    committed_ticks: i64,
    version: i64,
}

async fn lock_game(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<GameHead> {
    let row = sqlx::query(
        "SELECT status, first_tick, committed_ticks, version FROM game WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound(Entity::Game(id)))?;
    Ok(GameHead {
        status: parse_status(row.try_get("status")?)?,
        first_tick: row.try_get("first_tick")?,
        committed_ticks: row.try_get("committed_ticks")?,
        version: row.try_get("version")?,
    })
}

async fn insert_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    game_id: Uuid,
    kind: SnapshotKind,
    commit: &TickCommit<'_>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO game_snapshot (game_id, kind, tick, state, state_hash) \
         VALUES ($1, $2, $3, $4::json, $5)",
    )
    .bind(game_id)
    .bind(kind.as_str())
    .bind(commit.tick)
    .bind(commit.state.json())
    .bind(commit.state.hash())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// A tick's events validated and laid out as the three UNNEST arrays.
struct EncodedEvents {
    seqs: Vec<i32>,
    types: Vec<String>,
    payloads: Vec<String>,
}

impl EncodedEvents {
    fn encode(events: &[EventRecord]) -> Result<Self> {
        if events.len() > MAX_EVENTS_PER_TICK {
            return Err(Invalid::TooManyEvents {
                count: events.len(),
                max: MAX_EVENTS_PER_TICK,
            }
            .into());
        }
        let mut encoded = Self {
            seqs: Vec::with_capacity(events.len()),
            types: Vec::with_capacity(events.len()),
            payloads: Vec::with_capacity(events.len()),
        };
        let mut previous = -1;
        for (index, event) in events.iter().enumerate() {
            if event.seq <= previous {
                return Err(Invalid::EventSeq {
                    index,
                    seq: event.seq,
                }
                .into());
            }
            previous = event.seq;
            if event.event_type.trim().is_empty() {
                return Err(Invalid::Blank("event type").into());
            }
            encoded.seqs.push(event.seq);
            encoded.types.push(event.event_type.clone());
            encoded
                .payloads
                .push(encode("event payload", &event.payload)?);
        }
        Ok(encoded)
    }

    fn is_empty(&self) -> bool {
        self.seqs.is_empty()
    }

    fn len_i32(&self) -> i32 {
        // Bounded by MAX_EVENTS_PER_TICK.
        i32::try_from(self.seqs.len()).unwrap_or(i32::MAX)
    }
}

fn encode(what: &'static str, value: &Value) -> Result<String> {
    Ok(serde_json::to_string(value).map_err(|source| Invalid::Encode { what, source })?)
}

fn clamp_limit(limit: u32, max: u32) -> u32 {
    if limit == 0 { max } else { limit.min(max) }
}

fn parse_status(text: String) -> Result<GameStatus> {
    match GameStatus::from_name(&text) {
        Some(status) => Ok(status),
        None => Err(Invalid::Unrecognised {
            what: "game status",
            value: text,
        }
        .into()),
    }
}

fn game_from_row(row: &PgRow) -> Result<GameSummary> {
    let params: Json<Value> = row.try_get("params")?;
    Ok(GameSummary {
        id: row.try_get("id")?,
        seed: row.try_get("seed")?,
        status: parse_status(row.try_get("status")?)?,
        tick: row.try_get("tick")?,
        first_tick: row.try_get("first_tick")?,
        committed_ticks: row.try_get("committed_ticks")?,
        balance_profile: row.try_get("balance_profile")?,
        params: params.0,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        version: row.try_get("version")?,
    })
}

fn event_from_row(row: &PgRow) -> Result<StoredEvent> {
    Ok(StoredEvent {
        tick: row.try_get("tick")?,
        seq: row.try_get("seq")?,
        event_type: row.try_get("event_type")?,
        payload: row.try_get("payload")?,
    })
}
