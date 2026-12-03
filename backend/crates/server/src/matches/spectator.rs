//! The spectator delay (`spectator.delay_ticks`): what is public about an unfinished match
//! lags the authoritative state by N ticks.
//!
//! A match in memory has two read snapshots. The *authoritative* one follows every committed
//! tick and is read only by the actor and by owner-only views (a fogged `WorldView`). The
//! *public* one is what every spectator surface serves — REST reads, the public STOMP topics
//! and replay. Committed ticks that are not public yet wait, in order, in a queue of
//! [`PendingTick`]s; a tick is released once N newer ones are committed, and all of them at
//! once when the match concludes. With `delay_ticks = 0` the queue is always empty and both
//! snapshots are the same object.
//!
//! Nothing here is persisted: after a restart (or when an idle match is loaded again) the
//! public snapshot and the queue are rebuilt by re-resolving the stored action log up to the
//! delayed head — see `MatchService::rebuild_delayed`.

use std::{collections::VecDeque, sync::Arc};

use bytes::Bytes;
use serde_json::{Value, json};
use stellar_engine::state::{GameState, GameStatus};
use stellar_orchestrator::Inbox;

use stellar_engine::resolve::SubmittedAction;
use stellar_orchestrator::{
    MatchRecord, MatchReplay,
    matches::{Outcome, TickRecord},
};

use super::{
    actor::advance,
    model::{Head, MatchMeta, PublishedMatch},
    service::{MatchService, Stored, blocking, store_error},
    store::{MAX_TICK_LOG_PAGE, SnapshotKind, StoreError},
};
use crate::{
    error::ApiError,
    stomp::{Delivery, Hub, topics},
};

/// One committed tick that spectators have not been shown yet.
#[derive(Debug, Clone)]
pub struct PendingTick {
    /// The read snapshot as it was right after this tick was committed.
    pub snapshot: Arc<PublishedMatch>,
    /// Wall-clock start of the tick (the heartbeat's `startedAt`; `0` when rebuilt).
    pub started_at_ms: u64,
    /// The tick's public events as wire frames, in `seq` order.
    pub event_frames: Vec<Bytes>,
    /// Systems whose public overlay record changed in this tick.
    pub changed_systems: Vec<String>,
}

/// Whether a match in `status` is over: nothing about it is delayed any more.
#[must_use]
pub const fn is_finished(status: GameStatus) -> bool {
    matches!(status, GameStatus::Concluded | GameStatus::Archived)
}

/// The wire frame of one public event: the engine's own serialisation plus its `seq`.
#[must_use]
pub fn event_frame(payload: &Value, seq: i32) -> Bytes {
    let mut frame = payload.clone();
    if let Value::Object(map) = &mut frame {
        map.insert("seq".to_owned(), Value::from(seq));
    }
    Bytes::from(frame.to_string())
}

/// Publishes one released tick on the public topics, in the contract's order: heartbeat,
/// events, overlay pointer. Returns the number of events published.
pub fn publish_released(hub: &Hub, game_id: &str, tick: PendingTick) -> usize {
    let snapshot = &tick.snapshot;
    let heartbeat = json!({
        "tick": snapshot.tick,
        "status": snapshot.status.name(),
        "startedAt": tick.started_at_ms,
    });
    hub.publish_with(
        &topics::ticks(game_id),
        Bytes::from(heartbeat.to_string()),
        Delivery::BestEffort,
    );
    let events_topic = topics::events(game_id);
    let events = tick.event_frames.len();
    for frame in tick.event_frames {
        hub.publish_with(&events_topic, frame, Delivery::Reliable);
    }
    let overlay = json!({
        "asOfTick": snapshot.overlay.revision(),
        "changedSystems": tick.changed_systems,
    });
    hub.publish_with(
        &topics::overlay(game_id),
        Bytes::from(overlay.to_string()),
        Delivery::BestEffort,
    );
    events
}

/// One re-resolved tick of a stored match: what [`rebuild`] chains into snapshots.
#[derive(Debug, Clone)]
pub struct ResolvedTick {
    /// The tick that was resolved.
    pub tick: i64,
    /// The state the tick after it resolves from.
    pub next_state: Arc<GameState>,
    /// Hash of the post-resolution state (the recorded witness).
    pub state_hash: String,
    /// The tick's public events as wire frames.
    pub event_frames: Vec<Bytes>,
}

/// The delayed views of a stored match.
#[derive(Debug, Clone)]
pub struct DelayedViews {
    /// What spectators see: the match as of the delayed head.
    pub public: Arc<PublishedMatch>,
    /// Committed ticks after it, oldest first.
    pub pending: VecDeque<PendingTick>,
    /// The authoritative head.
    pub authoritative: Arc<PublishedMatch>,
}

/// The state a public snapshot is derived from when a match is rebuilt.
#[derive(Debug, Clone)]
pub struct DelayedBase {
    /// Ticks resolved at the delayed head.
    pub resolved_ticks: i64,
    /// The last tick resolved there, if any.
    pub last_resolved_tick: Option<i64>,
    /// The state the next tick resolves from at the delayed head.
    pub state: Arc<GameState>,
    /// Hash of the committed state at the delayed head.
    pub state_hash: String,
}

/// Chains the snapshots of a stored match from its delayed head (`base`) through the ticks
/// committed after it (`later`, consecutive, oldest first) to the authoritative head.
/// CPU-bound: call it on the blocking pool.
///
/// The overlay history starts at the delayed head, so every later snapshot — the
/// authoritative one included — is exactly what an uninterrupted process would hold.
#[must_use]
pub fn rebuild(
    meta: &MatchMeta,
    status: GameStatus,
    version: i64,
    base: DelayedBase,
    later: Vec<ResolvedTick>,
    inbox: &Arc<Inbox>,
) -> DelayedViews {
    let empty = Arc::new(Inbox::empty());
    let (public, _) = PublishedMatch::derive(
        meta,
        Head {
            status,
            resolved_ticks: base.resolved_ticks,
            last_resolved_tick: base.last_resolved_tick,
            state_hash: base.state_hash,
            version,
        },
        base.state,
        Arc::clone(&empty),
        None,
    );
    let public = Arc::new(public);
    let mut pending = VecDeque::with_capacity(later.len());
    let mut previous = Arc::clone(&public);
    let count = later.len();
    for (index, tick) in later.into_iter().enumerate() {
        let newest = index + 1 == count;
        let (snapshot, changed_systems) = PublishedMatch::derive(
            meta,
            Head {
                // A queued tick is only ever released by a running loop.
                status: GameStatus::Running,
                resolved_ticks: previous.resolved_ticks + 1,
                last_resolved_tick: Some(tick.tick),
                state_hash: tick.state_hash,
                version,
            },
            tick.next_state,
            if newest {
                Arc::clone(inbox)
            } else {
                Arc::clone(&empty)
            },
            Some(&previous.overlay),
        );
        let snapshot = Arc::new(snapshot);
        previous = Arc::clone(&snapshot);
        pending.push_back(PendingTick {
            snapshot,
            started_at_ms: 0,
            event_frames: tick.event_frames,
            changed_systems,
        });
    }
    // The newest queued tick is also the authoritative head, under the stored status.
    let authoritative = if previous.status == status {
        previous
    } else {
        Arc::new(previous.with_status(status, version))
    };
    DelayedViews {
        public,
        pending,
        authoritative,
    }
}

impl MatchService {
    /// The delayed views of a stored, unfinished match with at least one committed tick:
    /// the public snapshot `delay` resolved ticks behind the stored head, and the ticks in
    /// between as the queue awaiting publication.
    ///
    /// Only the head is stored as a state, so the delayed states are re-derived: the
    /// recorded action batches are folded through the same pure resolver from the newest
    /// keyframe at or before the delayed head (else from the initial state), and every
    /// re-derived state hash is checked against the recorded witness. A log that does not
    /// reproduce fails the load — it never falls back to showing the authoritative head.
    pub(super) async fn rebuild_delayed(
        &self,
        stored: &Stored,
        status: GameStatus,
        delay: u32,
    ) -> Result<DelayedViews, ApiError> {
        let head = &stored.head;
        let id = head.id;
        let corrupt = |what: String| ApiError::internal(StoreError::Corrupt(what));
        let public_ticks = head
            .committed_ticks
            .saturating_sub(i64::from(delay))
            .max(0);
        // The last tick resolved at the delayed head (`first_tick - 1`: none yet).
        let public_last = head.first_tick + public_ticks - 1;
        let store = self.store();
        let replay_base = store
            .load_replay_base(id, public_last)
            .await
            .map_err(store_error)?;
        let mut from = replay_base.replay_from_tick;
        let base_hash = replay_base.snapshot.state_hash.clone();
        let mut state: GameState = match replay_base.snapshot.kind {
            SnapshotKind::Keyframe => advance(replay_base.snapshot.state),
            SnapshotKind::Initial | SnapshotKind::Latest => {
                // The live run flipped the stored CREATED state to RUNNING before tick 0.
                let mut state = replay_base.snapshot.state;
                if state.status != GameStatus::Concluded {
                    state.status = GameStatus::Running;
                }
                state
            }
        };
        let base_of = |state: Arc<GameState>, state_hash: String| DelayedBase {
            resolved_ticks: public_ticks,
            last_resolved_tick: (public_ticks > 0).then_some(public_last),
            state,
            state_hash,
        };
        // The snapshot already is the delayed head when nothing before it needs folding.
        let mut base = (from > public_last).then(|| base_of(Arc::new(state.clone()), base_hash));
        let mut later: Vec<ResolvedTick> = Vec::new();

        while from <= head.tick {
            let rows = store
                .tick_log_range(id, from, head.tick, MAX_TICK_LOG_PAGE)
                .await
                .map_err(store_error)?;
            let Some(last_tick) = rows.last().map(|row| row.tick) else {
                break;
            };
            if rows.first().map(|row| row.tick) != Some(from) {
                return Err(corrupt(format!(
                    "game {id}: the tick log has a gap at tick {from}"
                )));
            }
            let meta = Arc::clone(&stored.meta);
            let (resolved, next) = blocking(move || {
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
                let mut resolved = Vec::new();
                for frame in replay.frames().iter().filter(|f| f.tick >= public_last) {
                    let mut event_frames = Vec::with_capacity(frame.events.len());
                    for (seq, event) in frame.events.iter().enumerate() {
                        let seq =
                            i32::try_from(seq).map_err(|_| "too many events in one tick")?;
                        let payload = serde_json::to_value(event).map_err(|e| e.to_string())?;
                        event_frames.push(event_frame(&payload, seq));
                    }
                    resolved.push(ResolvedTick {
                        tick: frame.tick,
                        next_state: Arc::new(advance(frame.state.clone())),
                        state_hash: frame.state_hash.clone(),
                        event_frames,
                    });
                }
                Ok::<_, String>((resolved, next))
            })
            .await?
            .map_err(|reason| {
                tracing::error!(game_id = %id, %reason, "the stored log does not reproduce; the delayed spectator view cannot be rebuilt");
                corrupt(reason)
            })?;
            for tick in resolved {
                if tick.tick == public_last {
                    base = Some(base_of(tick.next_state, tick.state_hash));
                } else {
                    later.push(tick);
                }
            }
            let Some(next) = next else { break };
            state = next;
            from = last_tick + 1;
        }

        let base = base.ok_or_else(|| {
            corrupt(format!(
                "game {id}: tick {public_last} is missing from the tick log"
            ))
        })?;
        let complete = i64::try_from(later.len()) == Ok(head.committed_ticks - public_ticks)
            && later
                .last()
                .is_some_and(|tick| tick.tick == head.tick && tick.state_hash == stored.state_hash);
        if !complete {
            return Err(corrupt(format!(
                "game {id}: the tick log does not lead to the stored head at tick {}",
                head.tick
            )));
        }
        // The head itself is the state the store already verified.
        if let Some(newest) = later.last_mut() {
            newest.next_state = Arc::clone(&stored.state);
        }
        let (meta, inbox, version) = (
            Arc::clone(&stored.meta),
            Arc::clone(&stored.inbox),
            head.version,
        );
        blocking(move || rebuild(&meta, status, version, base, later, &inbox)).await
    }
}
