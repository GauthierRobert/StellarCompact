//! The match service: the registry of matches held in memory, their lifecycle, creation,
//! loading from the store, resume on boot, the demo match and eviction.
//!
//! * REST reads never talk to an actor: they read the immutable [`PublishedMatch`] of a
//!   [`LiveMatch`] (a `watch` channel the actor replaces after each committed tick).
//! * Lifecycle operations are serialised per match by the match's control lock and run in
//!   their own task, so a dropped HTTP request cannot leave one half-done.
//! * The game row in the store is the lifecycle authority. An actor is always started from a
//!   fresh read of the store — a pause/resume and a crash/restart take the same path.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fmt,
    future::Future,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use serde_json::{Value, json};
use stellar_engine::{
    config::BalanceProfile,
    state::{GameState, GameStatus},
};
use stellar_galaxy::GalaxyShape;
use stellar_orchestrator::{Inbox, SeatHandle};
use tokio::sync::{mpsc, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

use super::{
    actor::{Actor, ActorInit, Command, Exit, STOP_TIMEOUT, advance},
    bootstrap::{self, GalaxySize, MAX_FACTIONS, MIN_FACTIONS},
    model::{
        CreatedMatchDto, GalaxyDto, GameSummaryDto, Head, JoinPolicy, MatchAccessDto, MatchMeta,
        MatchParams, PublishedMatch, delayed_public_tick, public_tick, reported_delay,
    },
    replay::ReplayCache,
    seats::{AgentRuntime, SeatType, build_seat, parse_seats},
    spectator::{DelayedViews, PendingTick, is_finished, publish_released},
    store::{
        FactionConfig, GameSummary, MAX_GAMES_PAGE, MatchStore, NewMatch, NewSeat, StateSnapshot,
        StoreConflict, StoreError,
    },
    telemetry,
};
use crate::{
    clock::Clock,
    config::{MAX_SAFE_SEED, Settings},
    error::ApiError,
    ownership::OwnershipRegistry,
    ratelimit::KeyedLimiter,
    stomp::{Delivery, Hub, topics},
};

/// The balance profile of a match that names none.
pub const DEFAULT_BALANCE_PROFILE: &str = "small-default";
/// Factions of a match that names no count.
pub const DEFAULT_FACTION_COUNT: usize = 2;
/// How often idle matches are swept from memory.
const JANITOR_PERIOD: Duration = Duration::from_secs(30);
/// Idle matches retired per janitor pass.
const RETIRE_BATCH: u32 = 64;
/// Distinct creation rate-limit keys remembered at once (see [`KeyedLimiter`]: a full table
/// recycles its least recently seen bucket, it never refuses a key).
const MAX_LIMITER_KEYS: usize = 10_000;

/// The collaborators every part of the match service shares.
pub struct Deps {
    /// Validated configuration.
    pub settings: Arc<Settings>,
    /// Durable storage.
    pub store: Arc<dyn MatchStore>,
    /// The live-stream broker.
    pub hub: Hub,
    /// The write-through seat-ownership index the STOMP gate reads.
    pub ownership: Arc<dyn OwnershipRegistry>,
    /// Wall clock (server edge only).
    pub clock: Arc<dyn Clock>,
    /// The shared model runtime of LLM seats.
    pub agents: AgentRuntime,
    /// Cancelled once on shutdown.
    pub shutdown: CancellationToken,
}

impl fmt::Debug for Deps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Deps")
            .field("store", &self.store.kind())
            .finish_non_exhaustive()
    }
}

struct ActorHandle {
    commands: mpsc::Sender<Command>,
    task: tokio::task::JoinHandle<Exit>,
}

/// The control state of a match, guarded by its control lock.
#[derive(Default)]
pub(super) struct Control {
    actor: Option<ActorHandle>,
    /// Set (under the lock) when the entry was removed from the registry: an operation that
    /// then acquires the lock must look the match up again.
    evicted: bool,
}

impl Control {
    fn actor_alive(&self) -> bool {
        self.actor.as_ref().is_some_and(|a| !a.task.is_finished())
    }
}

/// The read snapshots of a match after (re)loading it from the store.
pub(super) enum Views {
    /// The store holds the head this process already has in memory: only the authoritative
    /// snapshot is restated; the public snapshot and the queue behind it stay.
    Kept(PublishedMatch),
    /// Everything derived anew.
    Fresh(DelayedViews),
}

/// A match held in memory: its static metadata plus its read snapshots.
///
/// There are two (see [`super::spectator`]): the authoritative one, which only the actor and
/// owner-only views read, and the public one, which is what every spectator surface serves
/// and lags by `spectator.delay_ticks` while the match is unfinished.
pub struct LiveMatch {
    /// Immutable facts of the match.
    pub meta: Arc<MatchMeta>,
    /// The authoritative snapshot (server-internal and owner views only).
    published: watch::Sender<Arc<PublishedMatch>>,
    /// The snapshot spectators see.
    public: watch::Sender<Arc<PublishedMatch>>,
    /// Committed ticks not public yet, oldest first. Its lock also orders every swap of
    /// the two snapshots.
    pending: std::sync::Mutex<VecDeque<PendingTick>>,
    delay_ticks: u32,
    /// Display names of the seats that have one, by seat id (presentation metadata; a
    /// write-through copy of the stored seat rows).
    names: RwLock<BTreeMap<String, String>>,
    control: Arc<tokio::sync::Mutex<Control>>,
    stale: AtomicBool,
    last_access_ms: AtomicU64,
}

impl fmt::Debug for LiveMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveMatch")
            .field("game_id", &self.meta.game_id)
            .finish_non_exhaustive()
    }
}

impl LiveMatch {
    /// The snapshot every public read is served from: the match as spectators may see it
    /// (`spectator.delay_ticks` behind the authoritative state while it is unfinished).
    #[must_use]
    pub fn public(&self) -> Arc<PublishedMatch> {
        Arc::clone(&self.public.borrow())
    }

    /// The authoritative snapshot. Never serve a public read from it: it is for the actor
    /// and for owner-only views (a fogged `WorldView`).
    pub(super) fn authoritative(&self) -> Arc<PublishedMatch> {
        Arc::clone(&self.published.borrow())
    }

    /// A receiver that observes every swap of the public snapshot (tests, waiters).
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<Arc<PublishedMatch>> {
        self.public.subscribe()
    }

    /// The name a seat is shown under: its owner's display name, else its default
    /// (`Sovereign-N`).
    #[must_use]
    pub fn seat_name(&self, seat: &super::model::SeatMeta) -> String {
        self.names
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(seat.faction.as_str())
            .cloned()
            .unwrap_or_else(|| seat.name.clone())
    }

    /// Records the display name of a seat (`None`: back to its default).
    pub(super) fn set_seat_name(&self, seat_id: &str, name: Option<String>) {
        let mut names = self.names.write().unwrap_or_else(|e| e.into_inner());
        match name {
            Some(name) => names.insert(seat_id.to_owned(), name),
            None => names.remove(seat_id),
        };
    }

    /// Replaces every display name with what the stored seat rows say.
    fn hydrate_names(&self, seats: &[FactionConfig]) {
        let stored = seats
            .iter()
            .filter_map(|seat| Some((seat.seat_id.clone(), seat.display_name.clone()?)))
            .collect();
        *self.names.write().unwrap_or_else(|e| e.into_inner()) = stored;
    }

    /// The spectator delay this match is served with.
    #[must_use]
    pub fn spectator_delay_ticks(&self) -> u32 {
        self.delay_ticks
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, VecDeque<PendingTick>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records a committed tick: it becomes the authoritative snapshot at once and joins the
    /// queue of ticks awaiting publication. Returns the ticks that are public as of now,
    /// oldest first — the one that left the delay window, or every queued tick when the
    /// match just concluded. The caller publishes them on the public topics.
    pub(super) fn commit(
        &self,
        snapshot: PublishedMatch,
        started_at_ms: u64,
        event_frames: Vec<bytes::Bytes>,
        changed_systems: Vec<String>,
    ) -> Vec<PendingTick> {
        let snapshot = Arc::new(snapshot);
        let keep = if is_finished(snapshot.status) {
            0
        } else {
            usize::try_from(self.delay_ticks).unwrap_or(usize::MAX)
        };
        let mut pending = self.pending();
        self.published.send_replace(Arc::clone(&snapshot));
        pending.push_back(PendingTick {
            snapshot,
            started_at_ms,
            event_frames,
            changed_systems,
        });
        let mut released = Vec::new();
        while pending.len() > keep {
            released.extend(pending.pop_front());
        }
        if let Some(newest) = released.last() {
            self.public.send_replace(Arc::clone(&newest.snapshot));
        }
        released
    }

    /// Restates the lifecycle status of both snapshots (pause, resume, a failed tick) without
    /// making anything public. Returns the public snapshot.
    pub(super) fn set_status(&self, status: GameStatus, version: i64) -> Arc<PublishedMatch> {
        let pending = self.pending();
        let authoritative = Arc::new(self.authoritative().with_status(status, version));
        let public = if pending.is_empty() {
            Arc::clone(&authoritative)
        } else {
            Arc::new(self.public().with_status(status, version))
        };
        self.published.send_replace(authoritative);
        self.public.send_replace(Arc::clone(&public));
        public
    }

    /// Ends the delay: the authoritative snapshot, under `status`, becomes the public one.
    /// Returns the ticks that were still queued, oldest first, for publication.
    pub(super) fn flush(&self, status: GameStatus, version: i64) -> Vec<PendingTick> {
        let mut pending = self.pending();
        let released: Vec<PendingTick> = pending.drain(..).collect();
        let snapshot = Arc::new(self.authoritative().with_status(status, version));
        self.published.send_replace(Arc::clone(&snapshot));
        self.public.send_replace(snapshot);
        released
    }

    /// Installs snapshots (re)derived from the store.
    fn install(&self, views: Views) {
        let mut pending = self.pending();
        match views {
            Views::Fresh(views) => {
                *pending = views.pending;
                self.published.send_replace(views.authoritative);
                self.public.send_replace(views.public);
            }
            Views::Kept(snapshot) => {
                let (status, version) = (snapshot.status, snapshot.version);
                let authoritative = Arc::new(snapshot);
                if is_finished(status) {
                    pending.clear();
                }
                let public = if pending.is_empty() {
                    Arc::clone(&authoritative)
                } else {
                    Arc::new(self.public().with_status(status, version))
                };
                self.published.send_replace(authoritative);
                self.public.send_replace(public);
            }
        }
    }

    pub(super) fn mark_stale(&self) {
        self.stale.store(true, Ordering::Release);
    }
}

/// A claimed slot under `matches.max_running`; released when dropped.
struct RunningSlot(Arc<AtomicUsize>);

impl Drop for RunningSlot {
    fn drop(&mut self) {
        let now = self.0.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
        metrics::gauge!(telemetry::MATCHES_RUNNING).set(now as f64);
    }
}

/// A validated request to create a match.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateMatch {
    /// The seed, or `None` to derive one from the OS random source.
    pub seed: Option<i64>,
    /// Requested faction count (clamped to `2..=8`).
    pub faction_count: Option<i64>,
    /// Balance profile name.
    pub balance_profile: Option<String>,
    /// Neutral-space size name.
    pub size: Option<String>,
    /// Galaxy shape name (`small` | `medium` | `large` | `colossal`); `None` is `small`.
    pub galaxy_shape: Option<String>,
    /// Tick cadence in milliseconds (clamped to the configured bounds).
    pub tick_interval_ms: Option<i64>,
    /// Informational.
    pub victory_condition: Option<String>,
    /// Requested seat types.
    pub seats: Vec<String>,
    /// The authenticated creator, if any.
    pub created_by: Option<String>,
    /// Whether this is the demo match.
    pub demo: bool,
    /// Join policy name (`open` | `invite`); `None` is `invite`.
    pub join_policy: Option<String>,
}

struct Inner {
    deps: Arc<Deps>,
    live: RwLock<HashMap<Uuid, Arc<LiveMatch>>>,
    load_lock: tokio::sync::Mutex<()>,
    running: Arc<AtomicUsize>,
    tasks: TaskTracker,
    limiter: KeyedLimiter<String>,
    /// Serialises the per-creator quota checks with the writes they guard.
    quota: tokio::sync::Mutex<()>,
    replay: ReplayCache,
    booted: AtomicBool,
    epoch: Instant,
}

/// The match service handle. Cloning is cheap.
#[derive(Clone)]
pub struct MatchService {
    inner: Arc<Inner>,
}

impl fmt::Debug for MatchService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MatchService")
            .field("store", &self.inner.deps.store.kind())
            .field("loaded", &self.loaded_count())
            .field("running", &self.running_count())
            .finish()
    }
}

/// What the store holds for a match, decoded.
pub(super) struct Stored {
    pub(super) head: GameSummary,
    pub(super) meta: Arc<MatchMeta>,
    /// The state the next tick resolves from (or the concluded / initial state).
    pub(super) state: Arc<GameState>,
    pub(super) state_hash: String,
    pub(super) inbox: Arc<Inbox>,
    seat_memory: BTreeMap<String, Value>,
    seats: Vec<FactionConfig>,
}

/// Maps a store failure onto the API's error vocabulary.
pub(super) fn store_error(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound(_) => ApiError::not_found("no such match"),
        StoreError::Conflict(StoreConflict::SeatOwned) => {
            ApiError::forbidden("the seat is owned by another principal")
        }
        StoreError::Conflict(conflict) => ApiError::conflict(conflict.to_string()),
        StoreError::Full(reason) => ApiError::too_many_requests(reason),
        StoreError::Unavailable { message, .. } => {
            tracing::warn!(error = %message, "the match store is unavailable");
            ApiError::unavailable("the match store is unavailable; retry shortly")
        }
        other @ (StoreError::Corrupt(_) | StoreError::Invalid(_)) => ApiError::internal(other),
    }
}

/// Runs `operation` in its own task so that dropping the caller (a timed-out or aborted
/// request) cannot interrupt it half-way.
async fn detached<T, F>(operation: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: Future<Output = Result<T, ApiError>> + Send + 'static,
{
    match tokio::spawn(operation).await {
        Ok(result) => result,
        Err(join) => Err(ApiError::internal(join)),
    }
}

/// Runs CPU-bound work on the blocking pool.
pub(super) async fn blocking<T, F>(work: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(ApiError::internal)
}

/// A seed from the operating system's random source, within ±(2^53 − 1). Never wall-clock.
fn derive_seed() -> i64 {
    let bits = Uuid::new_v4().as_u128();
    let magnitude = (bits as u64) & MAX_SAFE_SEED;
    i64::try_from(magnitude).unwrap_or(0)
}

impl MatchService {
    /// Assembles the service. Nothing is read or spawned until [`MatchService::boot`].
    #[must_use]
    pub fn new(deps: Deps) -> Self {
        let cfg = &deps.settings.matches;
        let limiter = KeyedLimiter::per_minute(cfg.create_per_minute, MAX_LIMITER_KEYS);
        let replay = ReplayCache::new(
            cfg.replay_cache_frames,
            cfg.replay_concurrency,
            cfg.replay_folds_per_client,
        );
        Self {
            inner: Arc::new(Inner {
                deps: Arc::new(deps),
                live: RwLock::new(HashMap::new()),
                load_lock: tokio::sync::Mutex::new(()),
                running: Arc::new(AtomicUsize::new(0)),
                tasks: TaskTracker::new(),
                limiter,
                quota: tokio::sync::Mutex::new(()),
                replay,
                booted: AtomicBool::new(false),
                epoch: Instant::now(),
            }),
        }
    }

    pub(super) fn deps(&self) -> &Arc<Deps> {
        &self.inner.deps
    }

    pub(super) fn replay_cache(&self) -> &ReplayCache {
        &self.inner.replay
    }

    /// The store behind the service.
    #[must_use]
    pub fn store(&self) -> &Arc<dyn MatchStore> {
        &self.inner.deps.store
    }

    /// The model runtime of LLM seats.
    #[must_use]
    pub fn agents(&self) -> &AgentRuntime {
        &self.inner.deps.agents
    }

    /// Matches with a running tick loop.
    #[must_use]
    pub fn running_count(&self) -> usize {
        self.inner.running.load(Ordering::Acquire)
    }

    /// Matches held in memory.
    #[must_use]
    pub fn loaded_count(&self) -> usize {
        self.live_read().len()
    }

    /// Whether boot (resume + demo) has completed.
    #[must_use]
    pub fn booted(&self) -> bool {
        self.inner.booted.load(Ordering::Acquire)
    }

    fn live_read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<Uuid, Arc<LiveMatch>>> {
        self.inner.live.read().unwrap_or_else(|e| e.into_inner())
    }

    fn live_write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<Uuid, Arc<LiveMatch>>> {
        self.inner.live.write().unwrap_or_else(|e| e.into_inner())
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.inner.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn cached(&self, id: Uuid) -> Option<Arc<LiveMatch>> {
        let live = self.live_read().get(&id).cloned()?;
        live.last_access_ms.store(self.now_ms(), Ordering::Relaxed);
        Some(live)
    }

    /// Whether a star is an active system of a loaded match with this seed.
    #[must_use]
    pub fn is_active_star(&self, seed: i64, star_id: &str) -> bool {
        self.live_read()
            .values()
            .any(|live| live.meta.seed == seed && live.public().overlay.contains_star(star_id))
    }

    // ---- loading -----------------------------------------------------------------

    /// The in-memory entry of a match, loading it from the store when needed.
    ///
    /// # Errors
    /// `404` for an unknown match; `503`/`500` when the store fails or holds corrupt data.
    pub async fn entry(&self, id: Uuid) -> Result<Arc<LiveMatch>, ApiError> {
        if let Some(live) = self.cached(id) {
            if live.stale.load(Ordering::Acquire) {
                self.refresh(&live).await?;
            }
            return Ok(live);
        }
        let _loading = self.inner.load_lock.lock().await;
        if let Some(live) = self.cached(id) {
            return Ok(live);
        }
        let stored = self.read_stored(id, None).await?;
        self.install(stored).await
    }

    /// Parses a path segment as a game id and resolves its entry (`404` when it is not one).
    ///
    /// # Errors
    /// As [`MatchService::entry`].
    pub async fn entry_by_str(&self, game_id: &str) -> Result<Arc<LiveMatch>, ApiError> {
        let id = parse_game_id(game_id)?;
        self.entry(id).await
    }

    /// Re-reads a stale entry from the store (after a failed tick, the memory copy may lag).
    async fn refresh(&self, live: &Arc<LiveMatch>) -> Result<(), ApiError> {
        let control = live.control.lock().await;
        if !live.stale.load(Ordering::Acquire) || control.actor_alive() {
            return Ok(());
        }
        let mut stored = self
            .read_stored(live.meta.id, Some(Arc::clone(&live.meta)))
            .await?;
        if stored.head.status == GameStatus::Running {
            // The loop died without being able to pause the match (the store was down):
            // no loop of this process is running it, so say so durably. Resume restarts it.
            match self
                .inner
                .deps
                .store
                .update_status(live.meta.id, GameStatus::Paused, stored.head.version)
                .await
            {
                Ok(head) => {
                    tracing::warn!(game_id = %live.meta.game_id, tick = public_tick(&head), "a match left RUNNING without a loop was marked PAUSED");
                    stored.head = head;
                }
                Err(error) => {
                    tracing::error!(game_id = %live.meta.game_id, %error, "could not pause a match left RUNNING without a loop");
                    return Err(store_error(error));
                }
            }
        }
        let views = self
            .views(&stored, stored.head.status, Some(live.authoritative()))
            .await?;
        live.install(views);
        self.hydrate_ownership(&stored);
        live.hydrate_names(&stored.seats);
        live.stale.store(false, Ordering::Release);
        Ok(())
    }

    /// Reads and decodes everything the store holds about a match.
    async fn read_stored(
        &self,
        id: Uuid,
        meta: Option<Arc<MatchMeta>>,
    ) -> Result<Stored, ApiError> {
        let store = &self.inner.deps.store;
        let head = store.get(id).await.map_err(store_error)?;
        let latest = store.load_latest(id).await.map_err(store_error)?;
        let seats = store.seats(id).await.map_err(store_error)?;

        let (inbox, seat_memory) = if head.committed_ticks > 0 {
            let rows = store
                .tick_log_range(id, head.tick, head.tick, 1)
                .await
                .map_err(store_error)?;
            let row = rows.into_iter().next().ok_or_else(|| {
                ApiError::internal(StoreError::Corrupt(format!(
                    "game {id}: no tick-log row for the last committed tick {}",
                    head.tick
                )))
            })?;
            if row.state_hash != latest.state_hash || latest.tick != head.tick {
                return Err(ApiError::internal(StoreError::Corrupt(format!(
                    "game {id}: the latest snapshot does not match the tick log at tick {}",
                    head.tick
                ))));
            }
            decode_envelope(id, &row.messages)
        } else {
            (Inbox::empty(), BTreeMap::new())
        };

        let meta = match meta {
            Some(meta) => meta,
            None => Arc::new(self.meta_of(&head).await?),
        };
        // The scene is recomputed, not stored: make sure it still describes this match.
        if let Some(stray) = latest
            .state
            .systems
            .keys()
            .find(|id| !meta.scene.network.contains(id))
            .filter(|_| head.committed_ticks == 0)
        {
            return Err(ApiError::internal(StoreError::Corrupt(format!(
                "game {id}: system {stray} is not on the regenerated lane network"
            ))));
        }
        let state = if head.committed_ticks == 0 {
            latest.state
        } else {
            advance(latest.state)
        };
        Ok(Stored {
            head,
            meta,
            state: Arc::new(state),
            state_hash: latest.state_hash,
            inbox: Arc::new(inbox),
            seat_memory,
            seats,
        })
    }

    /// Rebuilds the static metadata (profile, seats, scene) of a stored match.
    async fn meta_of(&self, head: &GameSummary) -> Result<MatchMeta, ApiError> {
        let corrupt = |what: String| ApiError::internal(StoreError::Corrupt(what));
        let params: MatchParams = serde_json::from_value(head.params.clone())
            .map_err(|e| corrupt(format!("game {}: unreadable params: {e}", head.id)))?;
        let profile = BalanceProfile::embedded(&head.balance_profile)
            .map_err(|e| corrupt(format!("game {}: {e}", head.id)))?;
        let seat_types = parse_seats(&params.seats, params.faction_count)
            .map_err(|e| corrupt(format!("game {}: {e}", head.id)))?;
        let size = GalaxySize::from_name(&params.size)
            .ok_or_else(|| corrupt(format!("game {}: unknown size {}", head.id, params.size)))?;
        let shape = GalaxyShape::from_name(&params.galaxy_shape).ok_or_else(|| {
            corrupt(format!(
                "game {}: unknown galaxy shape {}",
                head.id, params.galaxy_shape
            ))
        })?;
        let (id, seed) = (head.id, head.seed);
        let faction_count = params.faction_count;
        let profile = Arc::new(profile);
        let build_profile = Arc::clone(&profile);
        let boot =
            blocking(move || bootstrap::build_in(seed, shape, faction_count, &build_profile, size))
                .await?
                .map_err(|e| corrupt(format!("game {id}: {e}")))?;
        Ok(MatchMeta::new(
            id,
            seed,
            profile,
            &params,
            &seat_types,
            size,
            boot.scene,
        ))
    }

    /// The read snapshots of stored data. When the stored head is the one `previous` (the
    /// authoritative snapshot in memory) reflects, the public snapshot and the ticks queued
    /// behind it are still right and only the authoritative snapshot is restated. Otherwise
    /// everything is derived from the store — under a spectator delay by re-resolving the
    /// log from the delayed head, so a restart never makes a tick public early.
    async fn views(
        &self,
        stored: &Stored,
        status: GameStatus,
        previous: Option<Arc<PublishedMatch>>,
    ) -> Result<Views, ApiError> {
        let same = previous.filter(|p| {
            p.resolved_ticks == stored.head.committed_ticks && p.state_hash == stored.state_hash
        });
        if same.is_some() {
            return Ok(Views::Kept(self.derive(stored, status, same).await?));
        }
        let delay = self.inner.deps.settings.spectator.delay_ticks;
        if delay == 0 || stored.head.committed_ticks == 0 || is_finished(status) {
            let snapshot = Arc::new(self.derive(stored, status, None).await?);
            return Ok(Views::Fresh(DelayedViews {
                public: Arc::clone(&snapshot),
                pending: VecDeque::new(),
                authoritative: snapshot,
            }));
        }
        self.rebuild_delayed(stored, status, delay)
            .await
            .map(Views::Fresh)
    }

    /// Derives the read snapshot of stored data (on the blocking pool).
    async fn derive(
        &self,
        stored: &Stored,
        status: GameStatus,
        previous: Option<Arc<PublishedMatch>>,
    ) -> Result<PublishedMatch, ApiError> {
        let head = Head {
            status,
            resolved_ticks: stored.head.committed_ticks,
            last_resolved_tick: (stored.head.committed_ticks > 0).then_some(stored.head.tick),
            state_hash: stored.state_hash.clone(),
            version: stored.head.version,
        };
        let (meta, state, inbox) = (
            Arc::clone(&stored.meta),
            Arc::clone(&stored.state),
            Arc::clone(&stored.inbox),
        );
        blocking(move || {
            // Keep the overlay's change history when the stored head is the one in memory.
            let same = previous.as_ref().filter(|p| {
                p.resolved_ticks == head.resolved_ticks && p.state_hash == head.state_hash
            });
            PublishedMatch::derive(&meta, head, state, inbox, same.map(|p| p.overlay.as_ref())).0
        })
        .await
    }

    fn hydrate_ownership(&self, stored: &Stored) {
        let ownership = &self.inner.deps.ownership;
        for seat in &stored.seats {
            if let Some(owner) = &seat.owner_principal
                && ownership
                    .bind(owner, &stored.meta.game_id, &seat.seat_id)
                    .is_err()
            {
                tracing::warn!(game_id = %stored.meta.game_id, seat = %seat.seat_id, "ignoring a blank stored seat owner");
            }
        }
    }

    /// Puts a loaded match into the registry (evicting idle entries beyond the bound).
    async fn install(&self, stored: Stored) -> Result<Arc<LiveMatch>, ApiError> {
        let views = match self.views(&stored, stored.head.status, None).await? {
            Views::Fresh(views) => views,
            Views::Kept(snapshot) => {
                let snapshot = Arc::new(snapshot);
                DelayedViews {
                    public: Arc::clone(&snapshot),
                    pending: VecDeque::new(),
                    authoritative: snapshot,
                }
            }
        };
        self.hydrate_ownership(&stored);
        let (published, _) = watch::channel(views.authoritative);
        let (public, _) = watch::channel(views.public);
        let live = Arc::new(LiveMatch {
            meta: Arc::clone(&stored.meta),
            published,
            public,
            pending: std::sync::Mutex::new(views.pending),
            delay_ticks: self.inner.deps.settings.spectator.delay_ticks,
            names: RwLock::new(BTreeMap::new()),
            control: Arc::new(tokio::sync::Mutex::new(Control::default())),
            stale: AtomicBool::new(false),
            last_access_ms: AtomicU64::new(self.now_ms()),
        });
        live.hydrate_names(&stored.seats);
        let loaded = {
            let mut map = self.live_write();
            map.insert(stored.meta.id, Arc::clone(&live));
            map.len()
        };
        metrics::gauge!(telemetry::MATCHES_LOADED).set(loaded as f64);
        if loaded > self.max_loaded() {
            self.evict(Duration::ZERO, loaded - self.max_loaded());
        }
        Ok(live)
    }

    fn max_loaded(&self) -> usize {
        self.inner.deps.settings.matches.max_running * 2 + 256
    }

    /// Drops up to `at_most` matches without a running loop that were idle for `idle`,
    /// least recently used first. They stay readable through the store.
    fn evict(&self, idle: Duration, at_most: usize) -> usize {
        let now = self.now_ms();
        let idle_ms = u64::try_from(idle.as_millis()).unwrap_or(u64::MAX);
        let mut candidates: Vec<(u64, Uuid, Arc<LiveMatch>)> = self
            .live_read()
            .iter()
            .map(|(id, live)| {
                (
                    live.last_access_ms.load(Ordering::Relaxed),
                    *id,
                    Arc::clone(live),
                )
            })
            .filter(|(seen, _, _)| now.saturating_sub(*seen) >= idle_ms)
            .collect();
        candidates.sort_by_key(|(seen, id, _)| (*seen, *id));
        let mut evicted = 0;
        for (_, id, live) in candidates {
            if evicted >= at_most {
                break;
            }
            // An operation in progress or a running loop pins the entry.
            let Ok(mut control) = live.control.try_lock() else {
                continue;
            };
            if control.actor_alive() {
                continue;
            }
            control.evicted = true;
            self.live_write().remove(&id);
            self.inner.deps.ownership.clear_game(&live.meta.game_id);
            self.inner.replay.forget(id);
            evicted += 1;
        }
        if evicted > 0 {
            metrics::gauge!(telemetry::MATCHES_LOADED).set(self.loaded_count() as f64);
            tracing::debug!(evicted, "idle matches dropped from memory");
        }
        evicted
    }
}

/// Parses a game id path segment (`404` when it cannot name a match).
///
/// # Errors
/// [`ApiError::NotFound`].
pub fn parse_game_id(game_id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(game_id).map_err(|_| ApiError::not_found("no such match"))
}

fn decode_envelope(id: Uuid, messages: &Value) -> (Inbox, BTreeMap<String, Value>) {
    let inbox = match messages.get("outbox") {
        Some(outbox) => serde_json::from_value(outbox.clone()).unwrap_or_else(|error| {
            tracing::warn!(game_id = %id, %error, "unreadable stored inbox; resuming with an empty one");
            Inbox::empty()
        }),
        None => Inbox::empty(),
    };
    let memory = messages
        .get("seatMemory")
        .and_then(Value::as_object)
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    (inbox, memory)
}

pub(super) type ControlGuard = tokio::sync::OwnedMutexGuard<Control>;

/// Whether a match has left the lobby: nobody joins, and no seat changes hands, after this.
pub(super) fn has_started(head: &GameSummary) -> bool {
    head.committed_ticks > 0 || !matches!(head.status, GameStatus::Created | GameStatus::Lobby)
}

/// Whether Sovereign configuration is frozen: from the first start until the match is over.
/// Pausing does not thaw it — a pause must not be a window for re-steering a Sovereign with
/// what the public spectator stream showed.
pub(super) fn directives_locked(head: &GameSummary) -> bool {
    has_started(head) && !matches!(head.status, GameStatus::Concluded | GameStatus::Archived)
}

/// `LLM` seats of a stored match, from its creation parameters.
fn llm_seats_of(head: &GameSummary) -> usize {
    head.params
        .get("seats")
        .and_then(Value::as_array)
        .map_or(0, |seats| {
            seats
                .iter()
                .filter(|seat| seat.as_str() == Some(SeatType::Llm.name()))
                .count()
        })
}

/// A fresh invite secret: 80 bits from the OS random source as 16 characters of RFC 4648
/// base32 (`[A-Z2-7]`, easy to read out and to paste).
fn new_join_code() -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let bits = Uuid::new_v4().as_u128() ^ Uuid::new_v4().as_u128().rotate_left(64);
    (0..16)
        .map(|i| char::from(ALPHABET[((bits >> (i * 5)) & 31) as usize]))
        .collect()
}

/// Who is asking for a lifecycle change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// The server itself (boot resume, demo).
    System,
    /// A request, with its verified principal if it has one.
    Request(Option<String>),
}

impl Caller {
    /// The verified principal behind a request, if any (the server itself has none).
    fn principal(&self) -> Option<&str> {
        match self {
            Self::System => None,
            Self::Request(principal) => principal.as_deref(),
        }
    }
}

impl MatchService {
    /// The entry of a match with its control lock held.
    pub(super) async fn with_control(
        &self,
        id: Uuid,
    ) -> Result<(Arc<LiveMatch>, ControlGuard), ApiError> {
        loop {
            let live = self.entry(id).await?;
            let control = Arc::clone(&live.control).lock_owned().await;
            if !control.evicted {
                return Ok((live, control));
            }
        }
    }

    // ---- creation ----------------------------------------------------------------

    /// Applies the per-caller creation rate limit (`429` when exhausted).
    ///
    /// # Errors
    /// [`ApiError::TooManyRequests`].
    pub fn check_create_rate(&self, key: &str) -> Result<(), ApiError> {
        if self.inner.limiter.take(&key.to_owned()).is_allowed() {
            Ok(())
        } else {
            Err(ApiError::too_many_requests(
                "match creation rate limit reached; retry in a minute",
            ))
        }
    }

    /// Creates a match in `CREATED`.
    ///
    /// # Errors
    /// `400` for invalid input, `404` for an unknown balance profile, `429` when the store
    /// is full, `503` when the store is unavailable.
    pub async fn create(&self, request: CreateMatch) -> Result<CreatedMatchDto, ApiError> {
        let this = self.clone();
        detached(async move {
            this.create_inner(request)
                .await
                .map(|live| CreatedMatchDto {
                    summary: this.summary_for(&live, live.meta.created_by.as_deref()),
                    join_code: live.meta.join_code.clone(),
                })
        })
        .await
    }

    /// Whether `principal` is exempt from per-creator quotas and may control any match.
    fn is_admin(&self, principal: &str) -> bool {
        self.inner.deps.settings.auth.is_admin(principal)
    }

    /// The unfinished matches `creator` already has, for quota checks (at most the cap + 1).
    async fn unfinished_of(&self, creator: &str) -> Result<Vec<GameSummary>, ApiError> {
        let cap = self
            .inner
            .deps
            .settings
            .matches
            .max_unfinished_per_principal;
        self.inner
            .deps
            .store
            .unfinished_created_by(
                creator,
                u32::try_from(cap).unwrap_or(u32::MAX).saturating_add(1),
            )
            .await
            .map_err(store_error)
    }

    /// `429` when creating a match with `llm_seats` model seats would take `creator` over
    /// its share of unfinished matches or of model seats. Call with the quota lock held.
    async fn check_create_quota(&self, creator: &str, llm_seats: usize) -> Result<(), ApiError> {
        let cfg = &self.inner.deps.settings.matches;
        let mine = self.unfinished_of(creator).await?;
        if mine.len() >= cfg.max_unfinished_per_principal {
            return Err(ApiError::too_many_requests(format!(
                "you already have {} unfinished matches (the limit); let one conclude first",
                cfg.max_unfinished_per_principal
            )));
        }
        let held: usize = mine.iter().map(llm_seats_of).sum();
        if llm_seats > 0 && held + llm_seats > cfg.max_llm_seats_per_principal {
            return Err(ApiError::too_many_requests(format!(
                "this match would take you over the limit of {} LLM seats across your \
                 unfinished matches",
                cfg.max_llm_seats_per_principal
            )));
        }
        Ok(())
    }

    /// `429` when `creator` already runs its share of matches. Call with the quota lock held.
    async fn check_running_quota(&self, creator: &str) -> Result<(), ApiError> {
        let cap = self.inner.deps.settings.matches.max_running_per_principal;
        let running = self
            .unfinished_of(creator)
            .await?
            .iter()
            .filter(|head| head.status == GameStatus::Running)
            .count();
        if running >= cap {
            return Err(ApiError::too_many_requests(format!(
                "the creator of this match already has {cap} matches running (the limit)"
            )));
        }
        Ok(())
    }

    async fn create_inner(&self, request: CreateMatch) -> Result<Arc<LiveMatch>, ApiError> {
        let cfg = &self.inner.deps.settings;
        let seed = match request.seed {
            Some(seed) if seed.unsigned_abs() > MAX_SAFE_SEED => {
                return Err(ApiError::bad_request(
                    "seed must be an integer within ±(2^53 − 1)",
                ));
            }
            Some(seed) => seed,
            None => derive_seed(),
        };
        let faction_count = request.faction_count.map_or(DEFAULT_FACTION_COUNT, |n| {
            usize::try_from(n.clamp(MIN_FACTIONS as i64, MAX_FACTIONS as i64))
                .unwrap_or(DEFAULT_FACTION_COUNT)
        });
        let seat_types =
            parse_seats(&request.seats, faction_count).map_err(ApiError::bad_request)?;
        let profile_name = request
            .balance_profile
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(DEFAULT_BALANCE_PROFILE);
        let profile = BalanceProfile::embedded(profile_name)
            .map_err(|_| ApiError::not_found("unknown balance profile"))?;
        let size = match request
            .size
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => GalaxySize::from_name(name).ok_or_else(|| {
                ApiError::bad_request("unknown size (allowed: [SMALL, MEDIUM, LARGE])")
            })?,
            None => GalaxySize::of_profile(&profile),
        };
        let shape = match request
            .galaxy_shape
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => GalaxyShape::from_name(name).ok_or_else(|| {
                ApiError::bad_request(
                    "unknown galaxyShape (allowed: [small, medium, large, colossal])",
                )
            })?,
            None => GalaxyShape::SMALL,
        };
        let join_policy = match request
            .join_policy
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => JoinPolicy::from_name(name).ok_or_else(|| {
                ApiError::bad_request("unknown joinPolicy (allowed: [open, invite])")
            })?,
            None => JoinPolicy::default(),
        };
        // Per-creator quotas: checked and written under one lock, so concurrent creations
        // cannot both slip under the cap. Operators and the server's own matches are exempt.
        let metered = request
            .created_by
            .clone()
            .filter(|creator| !request.demo && !self.is_admin(creator));
        let _quota = match &metered {
            Some(creator) => {
                let guard = self.inner.quota.lock().await;
                let llm_seats = seat_types
                    .iter()
                    .filter(|seat| **seat == SeatType::Llm)
                    .count();
                self.check_create_quota(creator, llm_seats).await?;
                Some(guard)
            }
            None => None,
        };
        let bounds = &cfg.matches;
        let (min_ms, max_ms) = (
            u64::try_from(bounds.min_tick_interval.as_millis())
                .unwrap_or(u64::MAX)
                .max(1),
            u64::try_from(bounds.max_tick_interval.as_millis()).unwrap_or(u64::MAX),
        );
        let default_ms = u64::try_from(cfg.tick.interval.as_millis()).unwrap_or(u64::MAX);
        let tick_interval_ms = request
            .tick_interval_ms
            .map_or(default_ms, |ms| u64::try_from(ms).unwrap_or(0))
            .clamp(min_ms, max_ms.max(min_ms));

        let params = MatchParams {
            faction_count,
            seats: seat_types.iter().map(|s| s.name().to_owned()).collect(),
            size: size.name().to_owned(),
            galaxy_shape: shape.name().to_owned(),
            tick_interval_ms,
            created_by: request.created_by,
            demo: request.demo,
            victory_condition: request
                .victory_condition
                .map(|v| v.chars().filter(|c| !c.is_control()).take(64).collect()),
            join_policy,
            join_code: (join_policy == JoinPolicy::Invite && !request.demo).then(new_join_code),
        };
        let profile = Arc::new(profile);
        let build_profile = Arc::clone(&profile);
        let (boot, snapshot) = blocking(move || {
            let boot = bootstrap::build_in(seed, shape, faction_count, &build_profile, size)?;
            let snapshot = StateSnapshot::encode(&boot.state)
                .map_err(|e| bootstrap::BootstrapError::Generation(e.to_string()))?;
            Ok::<_, bootstrap::BootstrapError>((boot, snapshot))
        })
        .await?
        .map_err(|error| {
            tracing::warn!(seed, faction_count, %error, "match bootstrap failed");
            ApiError::bad_request("this seed cannot seat the requested factions; try another seed")
        })?;

        let id = Uuid::new_v4();
        let default_tier = self.inner.deps.agents.models().default_tier().as_str();
        let seats = bootstrap::faction_ids(faction_count)
            .into_iter()
            .zip(&seat_types)
            .map(|(faction, seat_type)| NewSeat {
                seat_id: faction.into_string(),
                seat_type: seat_type.name().to_owned(),
                model_tier: default_tier.to_owned(),
            })
            .collect();
        let params_json = serde_json::to_value(&params).map_err(ApiError::internal)?;
        let state_hash = snapshot.hash().to_owned();
        let head = self
            .inner
            .deps
            .store
            .create_match(NewMatch {
                id,
                initial: Arc::new(snapshot),
                params: params_json,
                seats,
            })
            .await
            .map_err(store_error)?;

        let meta = Arc::new(MatchMeta::new(
            id,
            seed,
            profile,
            &params,
            &seat_types,
            size,
            boot.scene,
        ));
        tracing::info!(game_id = %id, seed, faction_count, profile = %meta.profile.name, seats = ?params.seats, "match created");
        let _loading = self.inner.load_lock.lock().await;
        self.install(Stored {
            head,
            meta,
            state: Arc::new(boot.state),
            state_hash,
            inbox: Arc::new(Inbox::empty()),
            seat_memory: BTreeMap::new(),
            seats: Vec::new(),
        })
        .await
    }

    // ---- lifecycle ---------------------------------------------------------------

    /// `CREATED → LOBBY → RUNNING` and starts the tick loop.
    ///
    /// # Errors
    /// `401`/`403` when the caller may not control the match, `404`, `409` for an illegal
    /// transition, `429` at the running-match cap.
    pub async fn start(&self, id: Uuid, caller: Caller) -> Result<GameSummaryDto, ApiError> {
        let this = self.clone();
        detached(async move { this.start_inner(id, &caller).await }).await
    }

    /// `RUNNING → PAUSED` and stops the tick loop.
    ///
    /// # Errors
    /// As [`MatchService::start`].
    pub async fn pause(&self, id: Uuid, caller: Caller) -> Result<GameSummaryDto, ApiError> {
        let this = self.clone();
        detached(async move { this.pause_inner(id, &caller).await }).await
    }

    /// `PAUSED → RUNNING` and restarts the tick loop from the store.
    ///
    /// # Errors
    /// As [`MatchService::start`].
    pub async fn resume(&self, id: Uuid, caller: Caller) -> Result<GameSummaryDto, ApiError> {
        let this = self.clone();
        detached(async move { this.resume_inner(id, &caller).await }).await
    }

    /// Whether `principal` may start, pause and resume `meta`'s match: its creator, or an
    /// operator. Owning a seat grants nothing. A match nobody is recorded as having created
    /// is open to anyone only in development (`auth.require_login_for_writes = false`) and
    /// never when it is the demo match.
    pub(super) fn may_control(&self, meta: &MatchMeta, principal: Option<&str>) -> bool {
        self.may_control_match(meta.created_by.as_deref(), meta.demo, principal)
    }

    /// [`may_control`](Self::may_control) from the two facts it depends on (so a listing
    /// can answer it from a stored head, without loading the match).
    fn may_control_match(
        &self,
        created_by: Option<&str>,
        demo: bool,
        principal: Option<&str>,
    ) -> bool {
        if principal.is_some_and(|p| self.is_admin(p)) {
            return true;
        }
        match (created_by, principal) {
            (Some(creator), Some(principal)) => creator == principal,
            (Some(_), None) => false,
            (None, _) => !demo && !self.inner.deps.settings.auth.require_login_for_writes,
        }
    }

    /// `summary` with the caller's own `isCreator` / `canControl` filled in.
    fn personalise(
        &self,
        mut summary: GameSummaryDto,
        created_by: Option<&str>,
        demo: bool,
        principal: Option<&str>,
    ) -> GameSummaryDto {
        summary.is_creator = principal.is_some() && created_by == principal;
        summary.can_control = self.may_control_match(created_by, demo, principal);
        summary
    }

    /// The `GameSummary` of a live match as `principal` sees it.
    #[must_use]
    pub fn summary_for(&self, live: &LiveMatch, principal: Option<&str>) -> GameSummaryDto {
        self.personalise(
            live.public().summary(&live.meta, live.delay_ticks),
            live.meta.created_by.as_deref(),
            live.meta.demo,
            principal,
        )
    }

    fn authorize_control(&self, live: &LiveMatch, caller: &Caller) -> Result<(), ApiError> {
        let principal = match caller {
            Caller::System => return Ok(()),
            Caller::Request(principal) => principal.as_deref(),
        };
        if self.may_control(&live.meta, principal) {
            Ok(())
        } else if principal.is_none() {
            Err(ApiError::unauthorized("authentication is required"))
        } else {
            Err(ApiError::forbidden(
                "only the creator of this match may start, pause or resume it",
            ))
        }
    }

    /// The quota guard of a `start`/`resume` asked for by a request: the creator's running
    /// matches are counted under the lock the status write is made under.
    async fn running_quota(
        &self,
        live: &LiveMatch,
        caller: &Caller,
    ) -> Result<Option<tokio::sync::MutexGuard<'_, ()>>, ApiError> {
        let metered = match (caller, &live.meta.created_by) {
            (Caller::Request(_), Some(creator)) if !live.meta.demo && !self.is_admin(creator) => {
                creator
            }
            _ => return Ok(None),
        };
        let guard = self.inner.quota.lock().await;
        self.check_running_quota(metered).await?;
        Ok(Some(guard))
    }

    /// What `principal` may do with a match (`GET /api/games/{id}/access`).
    ///
    /// # Errors
    /// `404`, or `503` when the store is unavailable.
    pub async fn access(
        &self,
        game_id: &str,
        principal: Option<&str>,
    ) -> Result<MatchAccessDto, ApiError> {
        let live = self.entry_by_str(game_id).await?;
        let head = self
            .inner
            .deps
            .store
            .get(live.meta.id)
            .await
            .map_err(store_error)?;
        let is_creator = principal.is_some() && live.meta.created_by.as_deref() == principal;
        let sees_code = is_creator || principal.is_some_and(|p| self.is_admin(p));
        Ok(MatchAccessDto {
            game_id: live.meta.game_id.clone(),
            join_policy: live.meta.join_policy.name(),
            joinable: !has_started(&head),
            directives_locked: directives_locked(&head),
            is_creator,
            can_control: self.may_control(&live.meta, principal),
            join_code: live.meta.join_code.clone().filter(|_| sees_code),
        })
    }

    fn claim_slot(&self) -> Result<RunningSlot, ApiError> {
        let max = self.inner.deps.settings.matches.max_running;
        let running = &self.inner.running;
        let mut current = running.load(Ordering::Acquire);
        loop {
            if current >= max {
                return Err(ApiError::too_many_requests(
                    "the server is running its maximum number of matches; retry later",
                ));
            }
            match running.compare_exchange(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    metrics::gauge!(telemetry::MATCHES_RUNNING).set((current + 1) as f64);
                    return Ok(RunningSlot(Arc::clone(running)));
                }
                Err(actual) => current = actual,
            }
        }
    }

    async fn start_inner(&self, id: Uuid, caller: &Caller) -> Result<GameSummaryDto, ApiError> {
        let (live, mut control) = self.with_control(id).await?;
        self.authorize_control(&live, caller)?;
        let store = &self.inner.deps.store;
        let mut head = store.get(id).await.map_err(store_error)?;
        if !matches!(head.status, GameStatus::Created | GameStatus::Lobby) {
            return Err(ApiError::conflict(format!(
                "cannot start a match that is {}",
                head.status
            )));
        }
        let _quota = self.running_quota(&live, caller).await?;
        let slot = self.claim_slot()?;
        if head.status == GameStatus::Created {
            head = store
                .update_status(id, GameStatus::Lobby, head.version)
                .await
                .map_err(store_error)?;
        }
        store
            .update_status(id, GameStatus::Running, head.version)
            .await
            .map_err(store_error)?;
        self.launch(&live, &mut control, slot).await?;
        Ok(self.summary_for(&live, caller.principal()))
    }

    async fn pause_inner(&self, id: Uuid, caller: &Caller) -> Result<GameSummaryDto, ApiError> {
        let (live, mut control) = self.with_control(id).await?;
        self.authorize_control(&live, caller)?;
        let store = &self.inner.deps.store;
        let head = store.get(id).await.map_err(store_error)?;
        if head.status != GameStatus::Running {
            return Err(ApiError::conflict(format!(
                "cannot pause a match that is {}",
                head.status
            )));
        }
        self.stop_actor(&live, &mut control).await;
        // The loop is down: whatever it committed last is what gets paused.
        let head = store.get(id).await.map_err(store_error)?;
        let head = match head.status {
            GameStatus::Running => store
                .update_status(id, GameStatus::Paused, head.version)
                .await
                .map_err(store_error)?,
            // The loop paused itself after a failed tick while we were stopping it.
            GameStatus::Paused => head,
            other => {
                return Err(ApiError::conflict(format!(
                    "cannot pause a match that is {other}"
                )));
            }
        };
        // The heartbeat repeats the tick spectators are on, not the authoritative one.
        let tick = live.set_status(GameStatus::Paused, head.version).tick;
        self.heartbeat(&live.meta.game_id, tick, GameStatus::Paused);
        tracing::info!(game_id = %live.meta.game_id, tick, "match paused");
        Ok(self.summary_for(&live, caller.principal()))
    }

    async fn resume_inner(&self, id: Uuid, caller: &Caller) -> Result<GameSummaryDto, ApiError> {
        let (live, mut control) = self.with_control(id).await?;
        self.authorize_control(&live, caller)?;
        let store = &self.inner.deps.store;
        let head = store.get(id).await.map_err(store_error)?;
        match head.status {
            GameStatus::Paused => {
                let _quota = self.running_quota(&live, caller).await?;
                let slot = self.claim_slot()?;
                store
                    .update_status(id, GameStatus::Running, head.version)
                    .await
                    .map_err(store_error)?;
                self.launch(&live, &mut control, slot).await?;
            }
            // RUNNING in the store without a loop here: a crash, a shutdown or a failed
            // tick left it stalled. Resuming restarts the loop.
            GameStatus::Running if !control.actor_alive() => {
                let slot = self.claim_slot()?;
                self.launch(&live, &mut control, slot).await?;
            }
            other => {
                return Err(ApiError::conflict(format!(
                    "cannot resume a match that is {other}"
                )));
            }
        }
        tracing::info!(game_id = %live.meta.game_id, "match resumed");
        Ok(self.summary_for(&live, caller.principal()))
    }

    /// Stops the tick loop of a match, if it has one, and waits for it.
    async fn stop_actor(&self, live: &LiveMatch, control: &mut Control) {
        let Some(mut actor) = control.actor.take() else {
            return;
        };
        // A full or closed channel means the loop is already on its way out.
        let _ = actor.commands.try_send(Command::Stop);
        if tokio::time::timeout(STOP_TIMEOUT, &mut actor.task)
            .await
            .is_err()
        {
            tracing::error!(game_id = %live.meta.game_id, "the match loop did not stop in time; aborting it");
            actor.task.abort();
            let _ = actor.task.await;
            live.mark_stale();
        }
    }

    /// Starts a tick loop from a fresh read of the store. The game row must be `RUNNING`.
    async fn launch(
        &self,
        live: &Arc<LiveMatch>,
        control: &mut Control,
        slot: RunningSlot,
    ) -> Result<(), ApiError> {
        if control.actor_alive() {
            return Err(ApiError::conflict("the match is already running"));
        }
        control.actor = None;
        let deps = &self.inner.deps;
        let stored = self
            .read_stored(live.meta.id, Some(Arc::clone(&live.meta)))
            .await?;
        if stored.head.status != GameStatus::Running {
            return Err(ApiError::conflict(format!(
                "cannot run a match that is {}",
                stored.head.status
            )));
        }
        self.hydrate_ownership(&stored);
        live.hydrate_names(&stored.seats);

        // One model-call budget per match: its seats queue behind each other, not in front
        // of other matches.
        let gate = Arc::new(tokio::sync::Semaphore::new(
            deps.settings.agent.max_concurrency_per_match.max(1),
        ));
        let mut seats: Vec<SeatHandle> = Vec::with_capacity(live.meta.seats.len());
        for seat in &live.meta.seats {
            let row = stored
                .seats
                .iter()
                .find(|row| row.seat_id == seat.faction.as_str());
            let handle = build_seat(&seat.faction, seat.seat_type, row, &deps.agents, &gate);
            if let Some(memory) = stored.seat_memory.get(seat.faction.as_str())
                && let Err(error) = handle.restore(memory).await
            {
                tracing::warn!(game_id = %live.meta.game_id, seat = %seat.faction, %error, "stored seat memory does not fit the seat; starting it fresh");
            }
            seats.push(handle);
        }

        // The engine only concludes a match whose state says RUNNING; the stored initial
        // state says CREATED, so the first run flips it (replay applies the same rule).
        let mut state = Arc::clone(&stored.state);
        if stored.head.committed_ticks == 0 && state.status != GameStatus::Running {
            let mut running = (*state).clone();
            running.status = GameStatus::Running;
            state = Arc::new(running);
        }
        let stored = Stored { state, ..stored };

        let views = self
            .views(&stored, GameStatus::Running, Some(live.authoritative()))
            .await?;
        live.install(views);
        let tick = live.public().tick;
        live.stale.store(false, Ordering::Release);

        let (commands, inbox) = mpsc::channel(16);
        let actor = Actor::new(
            Arc::clone(deps),
            Arc::clone(live),
            inbox,
            ActorInit {
                seats,
                state: Arc::clone(&stored.state),
                inbox: Arc::clone(&stored.inbox),
                version: stored.head.version,
                resolved_ticks: stored.head.committed_ticks,
            },
        );
        let task = self.inner.tasks.spawn(async move {
            let exit = actor.run().await;
            drop(slot);
            exit
        });
        control.actor = Some(ActorHandle { commands, task });
        self.heartbeat(&live.meta.game_id, tick, GameStatus::Running);
        Ok(())
    }

    fn heartbeat(&self, game_id: &str, tick: i64, status: GameStatus) {
        let started_at = self
            .inner
            .deps
            .clock
            .now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let body = json!({ "tick": tick, "status": status.name(), "startedAt": started_at });
        self.inner.deps.hub.publish_with(
            &topics::ticks(game_id),
            Bytes::from(body.to_string()),
            Delivery::BestEffort,
        );
    }

    // ---- listing -----------------------------------------------------------------

    /// The `GameSummary` of a stored head (no state is loaded), as spectators see it under
    /// a delay of `delay_ticks`.
    #[must_use]
    pub fn summary_of(head: &GameSummary, delay_ticks: u32) -> GameSummaryDto {
        let faction_count = head
            .params
            .get("factionCount")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
            .min(MAX_FACTIONS);
        let text = |key: &str| head.params.get(key).and_then(Value::as_str);
        let shape = text("galaxyShape")
            .and_then(GalaxyShape::from_name)
            .unwrap_or_default();
        GameSummaryDto {
            game_id: head.id.to_string(),
            game_seed: head.seed,
            status: head.status.name(),
            tick: delayed_public_tick(head, delay_ticks),
            balance_profile: head.balance_profile.clone(),
            factions: bootstrap::faction_ids(faction_count)
                .into_iter()
                .map(stellar_engine::state::FactionId::into_string)
                .collect(),
            size: text("size").unwrap_or(GalaxySize::Small.name()).to_owned(),
            galaxy_shape: shape.name(),
            galaxy: GalaxyDto::of(shape),
            join_policy: text("joinPolicy")
                .and_then(JoinPolicy::from_name)
                .unwrap_or_default()
                .name(),
            is_creator: false,
            can_control: false,
            spectator_delay_ticks: reported_delay(head.status, delay_ticks),
        }
    }

    /// Matches, newest first.
    ///
    /// # Errors
    /// `503` when the store is unavailable.
    pub async fn list(
        &self,
        status: Option<GameStatus>,
        limit: u32,
        principal: Option<&str>,
    ) -> Result<Vec<GameSummaryDto>, ApiError> {
        let heads = self
            .inner
            .deps
            .store
            .list(status, limit.clamp(1, MAX_GAMES_PAGE))
            .await
            .map_err(store_error)?;
        let delay = self.inner.deps.settings.spectator.delay_ticks;
        Ok(heads
            .iter()
            .map(|head| {
                self.personalise(
                    Self::summary_of(head, delay),
                    head.params.get("createdBy").and_then(Value::as_str),
                    head.params.get("demo").and_then(Value::as_bool) == Some(true),
                    principal,
                )
            })
            .collect())
    }

    // ---- boot, upkeep, shutdown ----------------------------------------------------

    /// Resumes stored matches, starts the demo match when configured, and starts the
    /// janitor. Readiness reports "booted" once this has returned.
    pub async fn boot(&self) {
        let resumed = self.resume_stored().await;
        if self.inner.deps.settings.demo.autostart
            && let Err(error) = self.ensure_demo().await
        {
            tracing::error!(%error, "the demo match could not be started");
        }
        let this = self.clone();
        self.inner.tasks.spawn(async move { this.janitor().await });
        self.inner.booted.store(true, Ordering::Release);
        tracing::info!(
            store = self.inner.deps.store.kind(),
            resumed,
            running = self.running_count(),
            "match service ready"
        );
    }

    /// Restarts the loop of every match the store says is `RUNNING` (paused ones are loaded
    /// and stay paused). Returns how many loops were started.
    async fn resume_stored(&self) -> usize {
        let store = &self.inner.deps.store;
        let mut after = None;
        let mut resumed = 0;
        loop {
            let page = match store.list_resumable(after, MAX_GAMES_PAGE).await {
                Ok(page) => page,
                Err(error) => {
                    tracing::error!(%error, "could not list resumable matches");
                    break;
                }
            };
            let Some(last) = page.last() else { break };
            after = Some(last.id);
            let full = page.len() >= MAX_GAMES_PAGE as usize;
            for head in page {
                if self.inner.deps.shutdown.is_cancelled() {
                    return resumed;
                }
                let outcome = match head.status {
                    GameStatus::Running => self.resume(head.id, Caller::System).await.map(|_| true),
                    _ => self.entry(head.id).await.map(|_| false),
                };
                match outcome {
                    Ok(true) => {
                        resumed += 1;
                        tracing::info!(game_id = %head.id, tick = public_tick(&head), "match resumed from the store");
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::error!(game_id = %head.id, %error, "a stored match could not be resumed");
                    }
                }
            }
            if !full {
                break;
            }
        }
        resumed
    }

    /// Creates and starts the demo match unless a resumable one already exists.
    async fn ensure_demo(&self) -> Result<(), ApiError> {
        let store = &self.inner.deps.store;
        let mut after = None;
        loop {
            let page = store
                .list_resumable(after, MAX_GAMES_PAGE)
                .await
                .map_err(store_error)?;
            if let Some(existing) = page
                .iter()
                .find(|g| g.params.get("demo").and_then(Value::as_bool) == Some(true))
            {
                tracing::info!(game_id = %existing.id, status = %existing.status, "reusing the existing demo match");
                return Ok(());
            }
            match page.last() {
                Some(last) if page.len() >= MAX_GAMES_PAGE as usize => after = Some(last.id),
                _ => break,
            }
        }
        let demo = &self.inner.deps.settings.demo;
        let profile = match demo.balance_profile.as_str() {
            // The historical default name of the demo profile.
            "default" | "" => DEFAULT_BALANCE_PROFILE.to_owned(),
            name => name.to_owned(),
        };
        let live = self
            .create_inner(CreateMatch {
                seed: Some(i64::try_from(demo.seed).unwrap_or(0)),
                faction_count: Some(i64::from(demo.faction_count)),
                balance_profile: Some(profile),
                size: None,
                galaxy_shape: None,
                tick_interval_ms: demo
                    .tick_interval
                    .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
                victory_condition: None,
                seats: Vec::new(),
                created_by: None,
                demo: true,
                join_policy: None,
            })
            .await?;
        self.start(live.meta.id, Caller::System).await?;
        tracing::info!(game_id = %live.meta.game_id, "demo match started");
        Ok(())
    }

    async fn janitor(&self) {
        let idle = self.inner.deps.settings.matches.idle_evict_after;
        let mut tick =
            tokio::time::interval(JANITOR_PERIOD.min(idle.max(Duration::from_millis(50))));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = self.inner.deps.shutdown.cancelled() => break,
                _ = tick.tick() => {
                    self.evict(idle, usize::MAX);
                    self.retire_idle().await;
                    // Reconcile matches whose loop stopped on a failed tick.
                    let stale: Vec<Arc<LiveMatch>> = self
                        .live_read()
                        .values()
                        .filter(|live| live.stale.load(Ordering::Acquire))
                        .cloned()
                        .collect();
                    for live in stale {
                        let _ = self.refresh(&live).await;
                    }
                }
            }
        }
    }

    /// Retires matches that are not ticking and have not changed for
    /// `matches.idle_archive_after`: a never-started one is deleted (it has no history), a
    /// paused one is concluded and archived (its replay is kept). Returns how many.
    pub async fn retire_idle(&self) -> usize {
        let ttl = self.inner.deps.settings.matches.idle_archive_after;
        if ttl.is_zero() {
            return 0;
        }
        let now: chrono::DateTime<chrono::Utc> = self.inner.deps.clock.now().into();
        let Some(cutoff) = chrono::Duration::from_std(ttl)
            .ok()
            .and_then(|ttl| now.checked_sub_signed(ttl))
        else {
            return 0;
        };
        let store = &self.inner.deps.store;
        let idle = match store.list_idle(cutoff, RETIRE_BATCH).await {
            Ok(idle) => idle,
            Err(error) => {
                tracing::warn!(%error, "could not list idle matches");
                return 0;
            }
        };
        let mut retired = 0;
        for stale in idle {
            if stale.params.get("demo").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            match self.retire(stale.id, cutoff).await {
                Ok(true) => retired += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(game_id = %stale.id, %error, "an idle match could not be retired");
                }
            }
        }
        if retired > 0 {
            metrics::counter!(telemetry::MATCHES_RETIRED_TOTAL).increment(retired as u64);
            tracing::info!(retired, "idle matches retired");
        }
        retired
    }

    async fn retire(
        &self,
        id: Uuid,
        cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool, ApiError> {
        let (live, mut control) = self.with_control(id).await?;
        let store = &self.inner.deps.store;
        // Re-read under the control lock: the match may have been started meanwhile.
        let head = store.get(id).await.map_err(store_error)?;
        if head.updated_at >= cutoff || control.actor_alive() {
            return Ok(false);
        }
        match head.status {
            GameStatus::Created | GameStatus::Lobby if head.committed_ticks == 0 => {
                store.delete_match(id).await.map_err(store_error)?;
                control.evicted = true;
                self.live_write().remove(&id);
                self.inner.deps.ownership.clear_game(&live.meta.game_id);
                self.inner.replay.forget(id);
                metrics::gauge!(telemetry::MATCHES_LOADED).set(self.loaded_count() as f64);
                tracing::info!(game_id = %id, "idle match that never started deleted");
                Ok(true)
            }
            GameStatus::Paused => {
                let head = store
                    .update_status(id, GameStatus::Concluded, head.version)
                    .await
                    .map_err(store_error)?;
                let head = store
                    .update_status(id, GameStatus::Archived, head.version)
                    .await
                    .map_err(store_error)?;
                // The match is over: whatever the delay still held back becomes public.
                let hub = &self.inner.deps.hub;
                for tick in live.flush(GameStatus::Archived, head.version) {
                    publish_released(hub, &live.meta.game_id, tick);
                }
                let tick = live.public().tick;
                self.heartbeat(&live.meta.game_id, tick, GameStatus::Archived);
                tracing::info!(game_id = %id, "idle paused match archived");
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Waits for every match loop to finish its in-flight tick and exit (bounded by `grace`),
    /// then stops queued model calls. Call after the shutdown token is cancelled.
    pub async fn drain(&self, grace: Duration) {
        self.inner.tasks.close();
        if tokio::time::timeout(grace, self.inner.tasks.wait())
            .await
            .is_err()
        {
            tracing::warn!(
                ?grace,
                "match loops still running at the end of the shutdown grace period"
            );
        }
        self.inner.deps.agents.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_seeds_fit_a_json_number() {
        for _ in 0..1000 {
            let seed = derive_seed();
            assert!((0..=MAX_SAFE_SEED as i64).contains(&seed));
        }
    }
}
