//! Deterministic replay: any committed tick re-resolved from the nearest stored snapshot.
//!
//! A frame is produced by folding the recorded action batches through the orchestrator's
//! [`MatchReplay`] — the same pure resolver the live run used — starting from the newest
//! keyframe before the requested tick (or the initial snapshot). Every re-derived state hash
//! is checked against the recorded witness, so a damaged log fails loudly instead of serving
//! a wrong frame.
//!
//! Work is bounded: a fold covers at most [`MAX_FOLD_TICKS`] ticks, is processed in pages of
//! the tick log (never a whole match's states at once), runs on the blocking pool under a
//! small concurrency limit, and its frames land in a small LRU so scrubbing forward from a
//! keyframe is a cache hit.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use serde::Serialize;
use stellar_engine::{
    resolve::{Scoring, SubmittedAction},
    state::{GameState, GameStatus},
};
use stellar_orchestrator::{
    MatchRecord, MatchReplay,
    matches::{Outcome, TickRecord},
};
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::{
    actor::advance,
    model::{EventDto, LeaderboardEntryDto, MatchMeta, ReputationDto},
    service::{MatchService, blocking, store_error},
    store::{MAX_TICK_LOG_PAGE, SnapshotKind, StoreError},
    telemetry,
};
use crate::error::ApiError;

/// Most ticks one frame request may re-resolve. With keyframes every `matches.keyframe_interval`
/// ticks (default 64) a fold is far shorter; this bounds the keyframe-less configuration.
pub const MAX_FOLD_TICKS: i64 = 4096;

/// `ReplayManifest` — the scrub-bar metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayManifestDto {
    /// The game id.
    pub game_id: String,
    /// The reproducibility root.
    pub game_seed: i64,
    /// The balance profile the match ran under.
    pub profile: String,
    /// First seekable tick.
    pub first_tick: i64,
    /// Last seekable tick.
    pub last_tick: i64,
    /// Number of frames.
    pub tick_count: i64,
}

/// `ReplayFrame` — the public projection of one replayed tick.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayFrameDto {
    /// The game id.
    pub game_id: String,
    /// The tick of this frame.
    pub tick: i64,
    /// Lifecycle status at this tick (`RUNNING`, or `CONCLUDED` on the final frame).
    pub status: &'static str,
    /// The tick's public events, in emission order.
    pub events: Vec<EventDto>,
    /// The leaderboard at this tick, rank-1 first.
    pub leaderboard: Vec<LeaderboardEntryDto>,
    /// The public reputation ledger at this tick.
    pub reputations: Vec<ReputationDto>,
    /// Canonical hash of the post-resolution state — the determinism witness, equal to the
    /// hash recorded when the tick was committed live.
    pub state_hash: String,
}

#[derive(Debug, Default)]
struct Lru {
    frames: HashMap<(Uuid, i64), (Arc<ReplayFrameDto>, u64)>,
    clock: u64,
}

/// The shared replay frame cache and fold limiter.
#[derive(Debug)]
pub struct ReplayCache {
    lru: Mutex<Lru>,
    capacity: usize,
    folds: Semaphore,
    /// Folds one client may have queued or running at once (`matches.replay_folds_per_client`).
    per_client: usize,
    in_flight: Mutex<HashMap<String, usize>>,
}

/// One client's claim on a fold; released on drop.
struct FoldSlot<'a> {
    cache: &'a ReplayCache,
    client: String,
}

impl Drop for FoldSlot<'_> {
    fn drop(&mut self) {
        let mut in_flight = self
            .cache
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(count) = in_flight.get_mut(&self.client) {
            *count -= 1;
            if *count == 0 {
                in_flight.remove(&self.client);
            }
        }
    }
}

impl ReplayCache {
    pub(super) fn new(capacity: usize, concurrency: usize, per_client: usize) -> Self {
        Self {
            lru: Mutex::new(Lru::default()),
            capacity: capacity.max(1),
            folds: Semaphore::new(concurrency.max(1)),
            per_client: per_client.max(1),
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    /// Claims a fold for `client`, or `None` when it already holds its share: one client can
    /// then never occupy every fold permit (or the whole queue for them).
    fn claim(&self, client: &str) -> Option<FoldSlot<'_>> {
        let mut in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        let count = in_flight.entry(client.to_owned()).or_insert(0);
        if *count >= self.per_client {
            return None;
        }
        *count += 1;
        Some(FoldSlot {
            cache: self,
            client: client.to_owned(),
        })
    }

    fn get(&self, key: (Uuid, i64)) -> Option<Arc<ReplayFrameDto>> {
        let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
        lru.clock += 1;
        let stamp = lru.clock;
        let (frame, used) = lru.frames.get_mut(&key)?;
        *used = stamp;
        Some(Arc::clone(frame))
    }

    fn put(&self, key: (Uuid, i64), frame: Arc<ReplayFrameDto>) {
        let mut lru = self.lru.lock().unwrap_or_else(|e| e.into_inner());
        lru.clock += 1;
        let stamp = lru.clock;
        lru.frames.insert(key, (frame, stamp));
        while lru.frames.len() > self.capacity {
            let Some(oldest) = lru
                .frames
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            lru.frames.remove(&oldest);
        }
    }

    /// Drops every cached frame of a match (it left memory).
    pub(super) fn forget(&self, game: Uuid) {
        self.lru
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .frames
            .retain(|(id, _), _| *id != game);
    }

    /// Frames currently cached (tests).
    #[must_use]
    pub fn len(&self) -> usize {
        self.lru
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .frames
            .len()
    }

    /// Whether the cache is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn frame_of(meta: &MatchMeta, frame: &stellar_orchestrator::matches::Frame) -> ReplayFrameDto {
    let state = &frame.state;
    ReplayFrameDto {
        game_id: meta.game_id.clone(),
        tick: frame.tick,
        status: if state.status == GameStatus::Concluded {
            GameStatus::Concluded.name()
        } else {
            GameStatus::Running.name()
        },
        events: frame
            .events
            .iter()
            .enumerate()
            .map(|(seq, event)| EventDto {
                tick: frame.tick,
                seq: i32::try_from(seq).unwrap_or(i32::MAX),
                event_type: event.event_type().to_owned(),
                parties: serde_json::to_value(event.parties()).unwrap_or_default(),
                system_id: event
                    .system_id()
                    .map_or(serde_json::Value::Null, |s| s.as_str().into()),
                tech_id: event.tech_id().map(Into::into),
            })
            .collect(),
        leaderboard: Scoring::rank(state, &meta.profile)
            .iter()
            .enumerate()
            .map(|(index, entry)| LeaderboardEntryDto {
                rank: index + 1,
                faction_id: entry.faction.as_str().to_owned(),
                score: entry.score,
            })
            .collect(),
        reputations: state
            .factions
            .values()
            .map(|f| ReputationDto {
                faction_id: f.id.as_str().to_owned(),
                reputation: f.reputation,
            })
            .collect(),
        state_hash: frame.state_hash.clone(),
    }
}

impl MatchService {
    /// The replay manifest of a match (`404` for an unknown match or one with no resolved
    /// tick).
    ///
    /// # Errors
    /// `404`, or `503` when the store is unavailable.
    pub async fn replay_manifest(&self, id: Uuid) -> Result<ReplayManifestDto, ApiError> {
        let live = self.entry(id).await?;
        let head = self.store().get(id).await.map_err(store_error)?;
        // The seekable range ends at the public head: under a spectator delay an unfinished
        // match cannot be replayed up to its authoritative tick.
        let public = live.public();
        let Some(last_tick) = public.last_resolved_tick else {
            return Err(ApiError::not_found(
                "this match has no resolved tick to replay",
            ));
        };
        Ok(ReplayManifestDto {
            game_id: id.to_string(),
            game_seed: head.seed,
            profile: head.balance_profile,
            first_tick: head.first_tick,
            last_tick,
            tick_count: public.resolved_ticks,
        })
    }

    /// The replay frame of `tick`, clamped into the committed range.
    ///
    /// # Errors
    /// `404` for an unknown match or an empty timeline; `503` when the fold would exceed
    /// [`MAX_FOLD_TICKS`] or the store is unavailable; `500` when the log does not reproduce;
    /// `429` when `client` (a principal or a client address) already has its share of
    /// uncached folds in flight.
    pub async fn replay_frame(
        &self,
        id: Uuid,
        tick: i64,
        client: &str,
    ) -> Result<Arc<ReplayFrameDto>, ApiError> {
        let live = self.entry(id).await?;
        let head = self.store().get(id).await.map_err(store_error)?;
        // Clamped to the public head, never the stored one (spectator delay).
        let Some(last_public) = live.public().last_resolved_tick else {
            return Err(ApiError::not_found(
                "this match has no resolved tick to replay",
            ));
        };
        let target = tick.clamp(head.first_tick, last_public.max(head.first_tick));
        let cache = self.replay_cache();
        if let Some(frame) = cache.get((id, target)) {
            return Ok(frame);
        }
        let _slot = cache.claim(client).ok_or_else(|| {
            ApiError::too_many_requests(
                "too many replay frames are being computed for this client; retry shortly",
            )
        })?;
        let _permit = cache
            .folds
            .acquire()
            .await
            .map_err(|_| ApiError::unavailable("replay is shutting down"))?;
        // Another request may have folded this range while we queued.
        if let Some(frame) = cache.get((id, target)) {
            return Ok(frame);
        }
        metrics::counter!(telemetry::REPLAY_FOLDS_TOTAL).increment(1);

        let store = self.store();
        // A base strictly before the target, so at least the target tick is re-resolved.
        let base = store
            .load_replay_base(id, target - 1)
            .await
            .map_err(store_error)?;
        let mut from = base.replay_from_tick;
        if target - from + 1 > MAX_FOLD_TICKS {
            return Err(ApiError::unavailable(
                "this frame is too far from a replay keyframe to be folded on demand",
            ));
        }
        let mut state: GameState = match base.snapshot.kind {
            SnapshotKind::Keyframe => advance(base.snapshot.state),
            SnapshotKind::Initial | SnapshotKind::Latest => {
                // The live run flipped the stored CREATED state to RUNNING before tick 0.
                let mut state = base.snapshot.state;
                if state.status != GameStatus::Concluded {
                    state.status = GameStatus::Running;
                }
                state
            }
        };

        let mut wanted = None;
        while from <= target {
            let rows = store
                .tick_log_range(id, from, target, MAX_TICK_LOG_PAGE)
                .await
                .map_err(store_error)?;
            let Some(last_tick) = rows.last().map(|row| row.tick) else {
                break;
            };
            if rows.first().map(|row| row.tick) != Some(from) {
                return Err(ApiError::internal(StoreError::Corrupt(format!(
                    "game {id}: the tick log has a gap at tick {from}"
                ))));
            }
            let meta = Arc::clone(&live.meta);
            let (frames, next) = blocking(move || {
                let mut ticks = Vec::with_capacity(rows.len());
                for row in rows {
                    let actions: Vec<SubmittedAction> = serde_json::from_value(row.actions)
                        .map_err(|e| format!("tick {}: unreadable action log: {e}", row.tick))?;
                    ticks.push(TickRecord {
                        tick: row.tick,
                        actions,
                        state_hash: row.state_hash,
                        events: Vec::new(),
                    });
                }
                let record = MatchRecord {
                    game_seed: meta.seed,
                    profile_name: meta.profile.name.clone(),
                    ticks,
                    final_state: state.clone(),
                    outcome: Outcome::TickLimit,
                };
                let replay = MatchReplay::build(&record, state, &meta.profile, &meta.scene.network)
                    .map_err(|e| e.to_string())?;
                let next = replay.frames().last().map(|f| advance(f.state.clone()));
                let frames: Vec<(i64, Arc<ReplayFrameDto>)> = replay
                    .frames()
                    .iter()
                    .map(|f| (f.tick, Arc::new(frame_of(&meta, f))))
                    .collect();
                Ok::<_, String>((frames, next))
            })
            .await?
            .map_err(|reason| {
                tracing::error!(game_id = %id, %reason, "replay does not reproduce the recorded match");
                ApiError::internal(StoreError::Corrupt(reason))
            })?;
            for (frame_tick, frame) in frames {
                if frame_tick == target {
                    wanted = Some(Arc::clone(&frame));
                }
                cache.put((id, frame_tick), frame);
            }
            let Some(next) = next else { break };
            state = next;
            from = last_tick + 1;
        }
        wanted.ok_or_else(|| {
            ApiError::internal(StoreError::Corrupt(format!(
                "game {id}: tick {target} is missing from the tick log"
            )))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_client_cannot_hold_every_fold() {
        let cache = ReplayCache::new(8, 4, 1);
        let held = cache.claim("ip:203.0.113.9").expect("first fold");
        assert!(cache.claim("ip:203.0.113.9").is_none(), "over its share");
        // Another client is unaffected, and the share returns when the fold ends.
        assert!(cache.claim("user:alice").is_some());
        drop(held);
        assert!(cache.claim("ip:203.0.113.9").is_some());
        assert!(cache.in_flight.lock().expect("lock").is_empty());
    }
}
