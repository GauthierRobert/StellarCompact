//! [`MatchStore`] in process memory — the default when no `database.url` is configured.
//!
//! Semantics mirror the PostgreSQL store: the same conflict errors, optimistic versioning,
//! lifecycle guard, events cursor contract, keyframes and replay log. It is bounded: at most
//! `max_games` matches (the oldest finished match is dropped to make room; when none is
//! finished, creation is refused) and at most [`MAX_TICKS_PER_GAME`] ticks per match.
//! Nothing survives a restart.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use stellar_engine::{
    hash::sha256_hex,
    state::{GameState, GameStatus, lifecycle},
};
use uuid::Uuid;

use super::{
    CommitOutcome, EventsPage, FactionConfig, GameSummary, LoadedSnapshot, MAX_EVENTS_PAGE,
    MAX_GAMES_PAGE, MAX_SEATS_PAGE, MAX_TICK_LOG_PAGE, MatchStore, NewMatch, ReplayBase, SeatName,
    SeatRef, SeatWrite, SnapshotKind, StateSnapshot, StoreConflict, StoreError, StoreResult,
    StoredEvent, TickCommitRequest, TickLogEntry,
};

/// Most ticks one match may commit to the in-memory store. A match reaching it can no longer
/// commit and is paused by its actor; use PostgreSQL for long-running matches.
pub const MAX_TICKS_PER_GAME: usize = 50_000;

/// Most public events one tick may commit (as in the PostgreSQL store).
const MAX_EVENTS_PER_TICK: usize = stellar_persistence::MAX_EVENTS_PER_TICK;

#[derive(Debug)]
struct Game {
    /// Creation order (newest-first listing).
    seq: u64,
    summary: GameSummary,
    initial: Arc<StateSnapshot>,
    latest: Arc<StateSnapshot>,
    keyframes: BTreeMap<i64, Arc<StateSnapshot>>,
    /// Index `i` holds tick `first_tick + i`.
    ticks: Vec<TickLogEntry>,
    /// Ordered by `(tick, seq)`.
    events: Vec<StoredEvent>,
    seats: BTreeMap<String, FactionConfig>,
    /// Comparison key of each named seat's display name (the unique index of the
    /// PostgreSQL store).
    name_keys: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
struct Inner {
    games: HashMap<Uuid, Game>,
    next_seq: u64,
}

/// The in-memory store. Cheap to clone (shared state).
#[derive(Debug, Clone)]
pub struct MemoryStore {
    inner: Arc<Mutex<Inner>>,
    max_games: usize,
    keyframe_interval: u32,
}

impl MemoryStore {
    /// A store holding at most `max_games` matches (at least 1), with a keyframe every
    /// `keyframe_interval` ticks (`0` = never).
    #[must_use]
    pub fn new(max_games: usize, keyframe_interval: u32) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            max_games: max_games.max(1),
            keyframe_interval,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Number of matches held (tests, metrics).
    #[must_use]
    pub fn game_count(&self) -> usize {
        self.lock().games.len()
    }

    fn keyframe_due(&self, tick: i64, first_tick: i64) -> bool {
        self.keyframe_interval > 0
            && tick > first_tick
            && tick % i64::from(self.keyframe_interval) == 0
    }
}

fn not_found(id: Uuid) -> StoreError {
    StoreError::NotFound(format!("game {id}"))
}

fn seat_not_found(id: Uuid, seat_id: &str) -> StoreError {
    StoreError::NotFound(format!("seat {seat_id} of game {id}"))
}

fn non_blank(what: &str, value: &str) -> StoreResult<()> {
    if value.trim().is_empty() {
        Err(StoreError::Invalid(format!("{what} must be non-blank")))
    } else {
        Ok(())
    }
}

fn clamp(limit: u32, max: u32) -> usize {
    limit.clamp(1, max) as usize
}

/// Decodes and hash-verifies a stored snapshot on the blocking pool (CPU-bound).
async fn verify(
    snapshot: Arc<StateSnapshot>,
    tick: i64,
    kind: SnapshotKind,
) -> StoreResult<LoadedSnapshot> {
    let joined = tokio::task::spawn_blocking(move || {
        let state: GameState = serde_json::from_str(snapshot.json())
            .map_err(|e| StoreError::Corrupt(format!("{kind} snapshot does not decode: {e}")))?;
        let computed = sha256_hex(&state);
        if computed != snapshot.hash() {
            return Err(StoreError::Corrupt(format!(
                "{kind} snapshot at tick {tick} no longer matches its hash"
            )));
        }
        Ok(LoadedSnapshot {
            state,
            tick,
            state_hash: snapshot.hash().to_owned(),
            kind,
        })
    })
    .await;
    match joined {
        Ok(result) => result,
        Err(join) => Err(StoreError::Unavailable {
            transient: true,
            message: format!("snapshot verification did not complete: {join}"),
        }),
    }
}

#[async_trait]
impl MatchStore for MemoryStore {
    fn kind(&self) -> &'static str {
        "memory"
    }

    async fn ping(&self) -> StoreResult<()> {
        Ok(())
    }

    async fn create_match(&self, new: NewMatch) -> StoreResult<GameSummary> {
        let initial = &new.initial;
        non_blank("balance profile", initial.balance_profile())?;
        for seat in &new.seats {
            non_blank("seat id", &seat.seat_id)?;
            non_blank("model tier", &seat.model_tier)?;
            non_blank("seat type", &seat.seat_type)?;
        }
        let mut inner = self.lock();
        if inner.games.contains_key(&new.id) {
            return Err(StoreConflict::GameExists.into());
        }
        if inner.games.len() >= self.max_games {
            let victim = inner
                .games
                .values()
                .filter(|g| {
                    matches!(
                        g.summary.status,
                        GameStatus::Concluded | GameStatus::Archived
                    )
                })
                .min_by_key(|g| g.seq)
                .map(|g| g.summary.id);
            match victim {
                Some(id) => {
                    inner.games.remove(&id);
                }
                None => {
                    return Err(StoreError::Full(format!(
                        "the in-memory store holds {} unfinished matches",
                        self.max_games
                    )));
                }
            }
        }
        let now = Utc::now();
        let summary = GameSummary {
            id: new.id,
            seed: initial.seed(),
            status: initial.status(),
            tick: initial.tick(),
            first_tick: initial.tick(),
            committed_ticks: 0,
            balance_profile: initial.balance_profile().to_owned(),
            params: new.params,
            created_at: now,
            updated_at: now,
            version: 0,
        };
        let seats = new
            .seats
            .into_iter()
            .map(|seat| {
                (
                    seat.seat_id.clone(),
                    FactionConfig {
                        game_id: new.id,
                        seat_id: seat.seat_id,
                        owner_principal: None,
                        persona: String::new(),
                        goals: serde_json::Value::Array(Vec::new()),
                        hard_constraints: serde_json::Value::Array(Vec::new()),
                        model_tier: seat.model_tier,
                        seat_type: seat.seat_type,
                        display_name: None,
                        updated_at: now,
                    },
                )
            })
            .collect();
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.games.insert(
            new.id,
            Game {
                seq,
                summary: summary.clone(),
                initial: Arc::clone(&new.initial),
                latest: new.initial,
                keyframes: BTreeMap::new(),
                ticks: Vec::new(),
                events: Vec::new(),
                seats,
                name_keys: BTreeMap::new(),
            },
        );
        Ok(summary)
    }

    async fn get(&self, id: Uuid) -> StoreResult<GameSummary> {
        self.lock()
            .games
            .get(&id)
            .map(|g| g.summary.clone())
            .ok_or_else(|| not_found(id))
    }

    async fn list(&self, status: Option<GameStatus>, limit: u32) -> StoreResult<Vec<GameSummary>> {
        let limit = clamp(limit, MAX_GAMES_PAGE);
        let inner = self.lock();
        let mut games: Vec<&Game> = inner
            .games
            .values()
            .filter(|g| status.is_none_or(|s| g.summary.status == s))
            .collect();
        games.sort_by_key(|g| std::cmp::Reverse(g.seq));
        Ok(games
            .into_iter()
            .take(limit)
            .map(|g| g.summary.clone())
            .collect())
    }

    async fn list_resumable(
        &self,
        after: Option<Uuid>,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>> {
        let limit = clamp(limit, MAX_GAMES_PAGE);
        let inner = self.lock();
        let mut games: Vec<&GameSummary> = inner
            .games
            .values()
            .map(|g| &g.summary)
            .filter(|s| matches!(s.status, GameStatus::Running | GameStatus::Paused))
            .filter(|s| after.is_none_or(|a| s.id > a))
            .collect();
        games.sort_by_key(|s| s.id);
        Ok(games.into_iter().take(limit).cloned().collect())
    }

    async fn unfinished_created_by(
        &self,
        principal: &str,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>> {
        let limit = clamp(limit, MAX_GAMES_PAGE);
        let inner = self.lock();
        let mut games: Vec<&Game> = inner
            .games
            .values()
            .filter(|g| {
                !matches!(
                    g.summary.status,
                    GameStatus::Concluded | GameStatus::Archived
                ) && g.summary.params.get("createdBy").and_then(Value::as_str) == Some(principal)
            })
            .collect();
        games.sort_by_key(|g| std::cmp::Reverse(g.seq));
        Ok(games
            .into_iter()
            .take(limit)
            .map(|g| g.summary.clone())
            .collect())
    }

    async fn list_idle(&self, before: DateTime<Utc>, limit: u32) -> StoreResult<Vec<GameSummary>> {
        let limit = clamp(limit, MAX_GAMES_PAGE);
        let inner = self.lock();
        let mut games: Vec<&GameSummary> = inner
            .games
            .values()
            .map(|g| &g.summary)
            .filter(|s| {
                matches!(
                    s.status,
                    GameStatus::Created | GameStatus::Lobby | GameStatus::Paused
                ) && s.updated_at < before
            })
            .collect();
        games.sort_by_key(|s| (s.updated_at, s.id));
        Ok(games.into_iter().take(limit).cloned().collect())
    }

    async fn delete_match(&self, id: Uuid) -> StoreResult<()> {
        self.lock()
            .games
            .remove(&id)
            .map(|_| ())
            .ok_or_else(|| not_found(id))
    }

    async fn update_status(
        &self,
        id: Uuid,
        to: GameStatus,
        expected_version: i64,
    ) -> StoreResult<GameSummary> {
        let mut inner = self.lock();
        let game = inner.games.get_mut(&id).ok_or_else(|| not_found(id))?;
        let head = &mut game.summary;
        if head.version != expected_version {
            return Err(StoreConflict::VersionMismatch {
                expected: expected_version,
                actual: head.version,
            }
            .into());
        }
        if !lifecycle::can_transition(head.status, to) {
            return Err(StoreConflict::IllegalTransition {
                from: head.status,
                to,
            }
            .into());
        }
        head.status = to;
        head.version += 1;
        head.updated_at = Utc::now();
        Ok(head.clone())
    }

    async fn commit_tick(&self, commit: &TickCommitRequest) -> StoreResult<CommitOutcome> {
        let started = Instant::now();
        if commit.events.len() > MAX_EVENTS_PER_TICK {
            return Err(StoreError::Invalid(format!(
                "a tick may commit at most {MAX_EVENTS_PER_TICK} events"
            )));
        }
        for (index, event) in commit.events.iter().enumerate() {
            if usize::try_from(event.seq).ok() != Some(index) {
                return Err(StoreError::Invalid(
                    "event seq must ascend from 0 without gaps".to_owned(),
                ));
            }
            non_blank("event type", &event.event_type)?;
        }
        if commit.state.tick() != commit.tick {
            return Err(StoreError::Invalid(format!(
                "commit is for tick {} but the state is at tick {}",
                commit.tick,
                commit.state.tick()
            )));
        }
        let mut inner = self.lock();
        let game = inner
            .games
            .get_mut(&commit.game_id)
            .ok_or_else(|| not_found(commit.game_id))?;
        let head = &game.summary;
        let expected = head.first_tick + head.committed_ticks;
        if commit.tick < expected {
            return Err(StoreConflict::TickAlreadyCommitted {
                tick: commit.tick,
                expected,
            }
            .into());
        }
        if commit.tick > expected {
            return Err(StoreConflict::TickGap {
                tick: commit.tick,
                expected,
            }
            .into());
        }
        if let Some(expected_version) = commit.expected_version
            && expected_version != head.version
        {
            return Err(StoreConflict::VersionMismatch {
                expected: expected_version,
                actual: head.version,
            }
            .into());
        }
        if head.status != GameStatus::Running {
            return Err(StoreConflict::NotRunning {
                status: head.status,
            }
            .into());
        }
        if commit.status != GameStatus::Running
            && !lifecycle::can_transition(GameStatus::Running, commit.status)
        {
            return Err(StoreConflict::IllegalTransition {
                from: GameStatus::Running,
                to: commit.status,
            }
            .into());
        }
        if game.ticks.len() >= MAX_TICKS_PER_GAME {
            return Err(StoreError::Full(format!(
                "a match may commit at most {MAX_TICKS_PER_GAME} ticks to the in-memory store"
            )));
        }

        let now = Utc::now();
        let events_inserted = commit.events.len() as u64;
        game.ticks.push(TickLogEntry {
            tick: commit.tick,
            actions: commit.actions.clone(),
            messages: commit.messages.clone(),
            state_hash: commit.state.hash().to_owned(),
            event_count: i32::try_from(commit.events.len()).unwrap_or(i32::MAX),
            committed_at: now,
        });
        game.events
            .extend(commit.events.iter().map(|e| StoredEvent {
                tick: commit.tick,
                seq: e.seq,
                event_type: e.event_type.clone(),
                payload: e.payload.clone(),
            }));
        let keyframe_written = self.keyframe_due(commit.tick, game.summary.first_tick);
        if keyframe_written {
            game.keyframes
                .insert(commit.tick, Arc::clone(&commit.state));
        }
        let state_bytes = commit.state.json().len();
        game.latest = Arc::clone(&commit.state);
        let head = &mut game.summary;
        head.tick = commit.tick;
        head.committed_ticks += 1;
        head.status = commit.status;
        head.version += 1;
        head.updated_at = now;
        Ok(CommitOutcome {
            tick: commit.tick,
            version: head.version,
            status: commit.status,
            events_inserted,
            keyframe_written,
            state_bytes,
            elapsed: started.elapsed(),
        })
    }

    async fn load_latest(&self, id: Uuid) -> StoreResult<LoadedSnapshot> {
        let (snapshot, tick) = {
            let inner = self.lock();
            let game = inner.games.get(&id).ok_or_else(|| not_found(id))?;
            (Arc::clone(&game.latest), game.latest.tick())
        };
        verify(snapshot, tick, SnapshotKind::Latest).await
    }

    async fn load_replay_base(&self, id: Uuid, target_tick: i64) -> StoreResult<ReplayBase> {
        let (snapshot, kind) = {
            let inner = self.lock();
            let game = inner.games.get(&id).ok_or_else(|| not_found(id))?;
            match game.keyframes.range(..=target_tick).next_back() {
                Some((_, keyframe)) => (Arc::clone(keyframe), SnapshotKind::Keyframe),
                None => (Arc::clone(&game.initial), SnapshotKind::Initial),
            }
        };
        let tick = snapshot.tick();
        let snapshot = verify(snapshot, tick, kind).await?;
        let replay_from_tick = match kind {
            SnapshotKind::Keyframe => tick + 1,
            SnapshotKind::Initial | SnapshotKind::Latest => tick,
        };
        Ok(ReplayBase {
            snapshot,
            replay_from_tick,
        })
    }

    async fn tick_log_range(
        &self,
        id: Uuid,
        from_tick: i64,
        to_tick: i64,
        limit: u32,
    ) -> StoreResult<Vec<TickLogEntry>> {
        let limit = clamp(limit, MAX_TICK_LOG_PAGE);
        let inner = self.lock();
        let Some(game) = inner.games.get(&id) else {
            return Ok(Vec::new());
        };
        let start = game.ticks.partition_point(|t| t.tick < from_tick);
        Ok(game.ticks[start..]
            .iter()
            .take_while(|t| t.tick <= to_tick)
            .take(limit)
            .cloned()
            .collect())
    }

    async fn events_page(&self, id: Uuid, from_tick: i64, limit: u32) -> StoreResult<EventsPage> {
        let limit = clamp(limit, MAX_EVENTS_PAGE);
        let inner = self.lock();
        let Some(game) = inner.games.get(&id) else {
            return Ok(EventsPage {
                events: Vec::new(),
                next_from_tick: -1,
            });
        };
        let from_tick = from_tick.max(0);
        let start = game.events.partition_point(|e| e.tick < from_tick);
        let rest = &game.events[start..];
        if rest.len() <= limit {
            return Ok(EventsPage {
                events: rest.to_vec(),
                next_from_tick: -1,
            });
        }
        // There is at least one event beyond the page.
        let overflow_tick = rest[limit].tick;
        let last_tick = rest[limit - 1].tick;
        if overflow_tick != last_tick {
            return Ok(EventsPage {
                events: rest[..limit].to_vec(),
                next_from_tick: last_tick + 1,
            });
        }
        // The limit falls inside `last_tick`: leave that tick whole for the next page…
        let whole_ticks = rest[..limit].partition_point(|e| e.tick < last_tick);
        if whole_ticks > 0 {
            return Ok(EventsPage {
                events: rest[..whole_ticks].to_vec(),
                next_from_tick: last_tick,
            });
        }
        // …unless the page *is* that single oversized tick: return all of it.
        let end = rest.partition_point(|e| e.tick <= last_tick);
        Ok(EventsPage {
            events: rest[..end].to_vec(),
            next_from_tick: if end < rest.len() { last_tick + 1 } else { -1 },
        })
    }

    async fn seats(&self, id: Uuid) -> StoreResult<Vec<FactionConfig>> {
        let inner = self.lock();
        Ok(inner
            .games
            .get(&id)
            .map(|g| {
                g.seats
                    .values()
                    .take(MAX_SEATS_PAGE as usize)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn seat(&self, id: Uuid, seat_id: &str) -> StoreResult<Option<FactionConfig>> {
        let inner = self.lock();
        Ok(inner
            .games
            .get(&id)
            .and_then(|g| g.seats.get(seat_id))
            .cloned())
    }

    async fn upsert_seat(&self, write: SeatWrite) -> StoreResult<FactionConfig> {
        non_blank("seat id", &write.seat_id)?;
        non_blank("model tier", &write.model_tier)?;
        non_blank("seat type", &write.seat_type)?;
        let mut inner = self.lock();
        let game = inner
            .games
            .get_mut(&write.game_id)
            .ok_or_else(|| not_found(write.game_id))?;
        let previous = game.seats.get(&write.seat_id);
        let owner = previous.and_then(|s| s.owner_principal.clone());
        let display_name = previous.and_then(|s| s.display_name.clone());
        let config = FactionConfig {
            game_id: write.game_id,
            seat_id: write.seat_id.clone(),
            owner_principal: owner,
            persona: write.persona,
            goals: write.goals,
            hard_constraints: write.hard_constraints,
            model_tier: write.model_tier,
            seat_type: write.seat_type,
            display_name,
            updated_at: Utc::now(),
        };
        game.seats.insert(write.seat_id, config.clone());
        Ok(config)
    }

    async fn set_display_name(
        &self,
        id: Uuid,
        seat_id: &str,
        name: Option<SeatName>,
    ) -> StoreResult<FactionConfig> {
        if let Some(name) = &name {
            non_blank("display name", &name.name)?;
            non_blank("display name key", &name.key)?;
        }
        let mut inner = self.lock();
        let game = inner.games.get_mut(&id).ok_or_else(|| not_found(id))?;
        if !game.seats.contains_key(seat_id) {
            return Err(seat_not_found(id, seat_id));
        }
        if let Some(name) = &name
            && game
                .name_keys
                .iter()
                .any(|(seat, key)| seat != seat_id && *key == name.key)
        {
            return Err(StoreConflict::DisplayNameTaken.into());
        }
        let seat = game
            .seats
            .get_mut(seat_id)
            .ok_or_else(|| seat_not_found(id, seat_id))?;
        match name {
            Some(name) => {
                game.name_keys.insert(seat_id.to_owned(), name.key);
                seat.display_name = Some(name.name);
            }
            None => {
                game.name_keys.remove(seat_id);
                seat.display_name = None;
            }
        }
        seat.updated_at = Utc::now();
        Ok(seat.clone())
    }

    async fn bind_owner(
        &self,
        id: Uuid,
        seat_id: &str,
        principal: &str,
    ) -> StoreResult<FactionConfig> {
        non_blank("owner principal", principal)?;
        let mut inner = self.lock();
        let seat = inner
            .games
            .get_mut(&id)
            .and_then(|g| g.seats.get_mut(seat_id))
            .ok_or_else(|| seat_not_found(id, seat_id))?;
        match seat.owner_principal.as_deref() {
            Some(owner) if owner != principal => Err(StoreConflict::SeatOwned.into()),
            _ => {
                seat.owner_principal = Some(principal.to_owned());
                seat.updated_at = Utc::now();
                Ok(seat.clone())
            }
        }
    }

    async fn claim_free_seat(
        &self,
        id: Uuid,
        principal: &str,
        seat_type: Option<&str>,
    ) -> StoreResult<Option<FactionConfig>> {
        non_blank("owner principal", principal)?;
        let mut inner = self.lock();
        let game = inner.games.get_mut(&id).ok_or_else(|| not_found(id))?;
        if let Some(owned) = game
            .seats
            .values()
            .find(|s| s.owner_principal.as_deref() == Some(principal))
        {
            return Ok(Some(owned.clone()));
        }
        let free = game
            .seats
            .values_mut()
            .filter(|s| s.owner_principal.is_none())
            .filter(|s| seat_type.is_none_or(|t| s.seat_type == t))
            .min_by(|a, b| (a.seat_id.len(), &a.seat_id).cmp(&(b.seat_id.len(), &b.seat_id)));
        Ok(free.map(|seat| {
            seat.owner_principal = Some(principal.to_owned());
            seat.updated_at = Utc::now();
            seat.clone()
        }))
    }

    async fn seats_owned_by(&self, principal: &str, limit: u32) -> StoreResult<Vec<SeatRef>> {
        let limit = if limit == 0 {
            MAX_SEATS_PAGE
        } else {
            limit.min(MAX_SEATS_PAGE)
        } as usize;
        let inner = self.lock();
        let mut seats: Vec<SeatRef> = inner
            .games
            .values()
            .flat_map(|g| g.seats.values())
            .filter(|s| s.owner_principal.as_deref() == Some(principal))
            .map(|s| SeatRef {
                game_id: s.game_id,
                seat_id: s.seat_id.clone(),
                display_name: s.display_name.clone(),
            })
            .collect();
        seats.sort_by(|a, b| (a.game_id, &a.seat_id).cmp(&(b.game_id, &b.seat_id)));
        seats.truncate(limit);
        Ok(seats)
    }
}
