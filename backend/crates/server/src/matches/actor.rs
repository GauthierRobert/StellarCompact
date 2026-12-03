//! The match actor: one tokio task per running match.
//!
//! It owns the live [`GameState`], the seats, the inbox and the store version, and is the
//! only writer of its match. One tick is
//!
//! 1. `TickOrchestrator::run_tick` (seat fan-out under deadlines, then the pure resolver on
//!    the blocking pool);
//! 2. hashing/encoding the resolved state and deriving the next read snapshot — on the
//!    blocking pool;
//! 3. `store.commit_tick` — actions, messages/outbox/seat memory, events, snapshot and status
//!    in **one** transaction;
//! 4. only after the commit succeeded: swap the published read snapshot and publish to the
//!    hub (tick heartbeat, events, overlay pointer, owner views).
//!
//! A tick that cannot be committed is never published. The actor then stops, marks the match
//! `PAUSED` when the store still agrees with it, and flags its in-memory copy stale so the
//! next reader or resume reloads from the store.

use std::{
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

use bytes::Bytes;
use serde_json::{Value, json};
use stellar_engine::state::{GameState, GameStatus};
use stellar_orchestrator::{
    Inbox, SeatHandle, TickContext, TickOrchestrator, TickResult, WorldViewBuilder, tick::TickError,
};
use tokio::{sync::mpsc, time::MissedTickBehavior};

use super::{
    model::{Head, PublishedMatch},
    seats::{SeatType, build_seat},
    service::{Deps, LiveMatch},
    store::{EventRecord, StateSnapshot, StoreConflict, StoreError, TickCommitRequest},
    telemetry,
};
use crate::stomp::{Delivery, topics};

/// What the service can ask of a running actor.
#[derive(Debug)]
pub(super) enum Command {
    /// Stop ticking and exit (pause). An in-flight seat fan-out is abandoned; a commit in
    /// progress always completes first.
    Stop,
    /// The stored configuration of a seat changed: rebuild it before the next tick.
    SeatChanged(String),
}

/// Why an actor exited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Exit {
    /// It was asked to stop.
    Stopped,
    /// The server is shutting down.
    Shutdown,
    /// The match concluded.
    Concluded,
    /// A tick could not be committed (or could not run at all).
    Failed,
}

/// Everything an actor starts from — always freshly read from the store.
pub(super) struct ActorInit {
    pub seats: Vec<SeatHandle>,
    pub state: Arc<GameState>,
    pub inbox: Arc<Inbox>,
    pub version: i64,
    pub resolved_ticks: i64,
}

pub(super) struct Actor {
    deps: Arc<Deps>,
    live: Arc<LiveMatch>,
    orchestrator: TickOrchestrator,
    commands: mpsc::Receiver<Command>,
    seats: Vec<SeatHandle>,
    /// The state the next tick resolves from.
    state: Arc<GameState>,
    inbox: Arc<Inbox>,
    version: i64,
    resolved_ticks: i64,
}

enum Step {
    Continue,
    Exit(Exit),
}

/// What the blocking pool prepares for one resolved tick.
struct Prepared {
    request: TickCommitRequest,
    event_frames: Vec<Bytes>,
    next_state: Arc<GameState>,
    outbox: Arc<Inbox>,
    published: PublishedMatch,
    changed_systems: Vec<String>,
    owner_views: Vec<(String, String, Bytes)>,
    concluded: bool,
}

impl Actor {
    pub(super) fn new(
        deps: Arc<Deps>,
        live: Arc<LiveMatch>,
        commands: mpsc::Receiver<Command>,
        init: ActorInit,
    ) -> Self {
        let tick = &deps.settings.tick;
        let orchestrator = TickOrchestrator::new(stellar_orchestrator::TickProperties::new(
            live.meta.tick_interval,
            tick.negotiation_timeout,
            tick.action_timeout,
            tick.negotiation_rounds,
        ));
        Self {
            deps,
            live,
            orchestrator,
            commands,
            seats: init.seats,
            state: init.state,
            inbox: init.inbox,
            version: init.version,
            resolved_ticks: init.resolved_ticks,
        }
    }

    /// Runs until stopped, shut down, concluded or failed.
    pub(super) async fn run(mut self) -> Exit {
        let game_id = self.live.meta.game_id.clone();
        tracing::info!(game_id = %game_id, tick = self.state.tick, interval = ?self.live.meta.tick_interval, "match loop started");
        let mut interval = tokio::time::interval(self.live.meta.tick_interval);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let exit = loop {
            tokio::select! {
                biased;
                () = self.deps.shutdown.cancelled() => break Exit::Shutdown,
                command = self.commands.recv() => match command {
                    Some(Command::Stop) | None => break Exit::Stopped,
                    Some(Command::SeatChanged(seat)) => {
                        self.reload_seat(&seat).await;
                        continue;
                    }
                },
                _ = interval.tick() => {}
            }
            match self.tick().await {
                Step::Continue => {}
                Step::Exit(exit) => break exit,
            }
        };
        tracing::info!(game_id = %game_id, tick = self.state.tick, ?exit, "match loop stopped");
        exit
    }

    /// One tick: gather + resolve, prepare, commit, publish.
    async fn tick(&mut self) -> Step {
        let started = Instant::now();
        let started_at_ms = self
            .deps
            .clock
            .now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let meta = Arc::clone(&self.live.meta);
        let tick = self.state.tick;

        // ---- 1. gather + resolve (abandonable) ------------------------------------
        let ctx = TickContext::new(
            Arc::clone(&self.state),
            Arc::clone(&meta.profile),
            Arc::clone(&meta.scene.network),
            meta.scene.adjacency.clone(),
        )
        .with_inbox(Arc::clone(&self.inbox));
        let mut changed_seats: Vec<String> = Vec::new();
        let result = {
            let run = self.orchestrator.run_tick(&self.seats, ctx);
            tokio::pin!(run);
            // On shutdown the in-flight tick gets a bounded chance to finish and commit.
            let drain = self.deps.settings.server.shutdown_grace / 2;
            let mut drain_until: Option<tokio::time::Instant> = None;
            loop {
                let draining = drain_until.is_some();
                let deadline = drain_until.unwrap_or_else(tokio::time::Instant::now);
                tokio::select! {
                    biased;
                    result = &mut run => break result,
                    command = self.commands.recv() => match command {
                        Some(Command::Stop) | None => return Step::Exit(Exit::Stopped),
                        Some(Command::SeatChanged(seat)) => changed_seats.push(seat),
                    },
                    () = self.deps.shutdown.cancelled(), if !draining => {
                        drain_until = Some(tokio::time::Instant::now() + drain);
                    }
                    () = tokio::time::sleep_until(deadline), if draining => {
                        return Step::Exit(Exit::Shutdown);
                    }
                }
            }
        };
        let result = match result {
            Ok(result) => result,
            Err(TickError::ResolutionFailed(reason)) => {
                // Nothing was produced and nothing changed: the same tick runs again.
                tracing::warn!(game_id = %meta.game_id, tick, %reason, "tick resolution did not complete; retrying");
                return Step::Continue;
            }
            Err(error) => {
                tracing::error!(game_id = %meta.game_id, tick, %error, "the match cannot tick");
                return self.halt(tick, &error.to_string()).await;
            }
        };

        // ---- 2. prepare (blocking pool) -------------------------------------------
        let mut seat_memory = serde_json::Map::new();
        for seat in &self.seats {
            let memory = seat.snapshot().await;
            if !memory.is_null() {
                seat_memory.insert(seat.faction_id().as_str().to_owned(), memory);
            }
        }
        let viewers = self.subscribed_owners();
        let previous = self.live.published();
        let (resolved_ticks, version) = (self.resolved_ticks, self.version);
        let prepare_meta = Arc::clone(&meta);
        let prepared = tokio::task::spawn_blocking(move || {
            prepare(
                &prepare_meta,
                result,
                seat_memory,
                &previous,
                resolved_ticks,
                version,
                &viewers,
            )
        })
        .await;
        let mut prepared = match prepared {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(reason)) => {
                tracing::error!(game_id = %meta.game_id, tick, %reason, "the resolved tick could not be encoded");
                return self.halt(tick, &reason).await;
            }
            Err(join) => {
                tracing::error!(game_id = %meta.game_id, tick, error = %join, "tick preparation panicked");
                return self.halt(tick, "tick preparation did not complete").await;
            }
        };

        // ---- 3. commit (never abandoned) ------------------------------------------
        let commit_started = Instant::now();
        let committed = self.commit(&prepared.request).await;
        metrics::histogram!(telemetry::TICK_COMMIT_DURATION_SECONDS)
            .record(commit_started.elapsed().as_secs_f64());
        let new_version = match committed {
            Ok(version) => version,
            Err(error) => {
                metrics::counter!(telemetry::TICK_COMMIT_FAILURES_TOTAL).increment(1);
                tracing::error!(game_id = %meta.game_id, tick, %error, "tick commit failed; the tick is discarded and the match stops");
                return self.halt(tick, &error.to_string()).await;
            }
        };

        // ---- 4. publish (only now) ------------------------------------------------
        self.version = new_version;
        self.resolved_ticks += 1;
        self.state = Arc::clone(&prepared.next_state);
        self.inbox = Arc::clone(&prepared.outbox);
        prepared.published.version = new_version;
        let status = prepared.published.status;
        let public_tick = prepared.published.tick;
        let revision = prepared.published.overlay.revision();
        self.live.publish(prepared.published);

        let hub = &self.deps.hub;
        let heartbeat = json!({
            "tick": public_tick,
            "status": status.name(),
            "startedAt": started_at_ms,
        });
        hub.publish_with(
            &topics::ticks(&meta.game_id),
            Bytes::from(heartbeat.to_string()),
            Delivery::BestEffort,
        );
        let events_topic = topics::events(&meta.game_id);
        let event_count = prepared.event_frames.len();
        for frame in prepared.event_frames {
            hub.publish_with(&events_topic, frame, Delivery::Reliable);
        }
        let overlay = json!({ "asOfTick": revision, "changedSystems": prepared.changed_systems });
        hub.publish_with(
            &topics::overlay(&meta.game_id),
            Bytes::from(overlay.to_string()),
            Delivery::BestEffort,
        );
        for (owner, faction, view) in prepared.owner_views {
            // Re-check at send time: ownership is the registry's word, not a stale list's.
            if self
                .deps
                .ownership
                .owner_of(&meta.game_id, &faction)
                .as_deref()
                == Some(&owner)
            {
                // Scoped to this match: seat ids repeat across matches.
                hub.publish_to_user_in(
                    &owner,
                    &meta.game_id,
                    &topics::faction_view_user_destination(&faction),
                    view,
                );
            }
        }

        metrics::counter!(telemetry::TICKS_TOTAL).increment(1);
        metrics::counter!(telemetry::EVENTS_PUBLISHED_TOTAL).increment(event_count as u64);
        metrics::histogram!(telemetry::TICK_DURATION_SECONDS)
            .record(started.elapsed().as_secs_f64());
        tracing::debug!(game_id = %meta.game_id, tick, events = event_count, elapsed = ?started.elapsed(), "tick committed");

        for seat in changed_seats {
            self.reload_seat(&seat).await;
        }
        if prepared.concluded {
            tracing::info!(game_id = %meta.game_id, tick, "match concluded");
            return Step::Exit(Exit::Concluded);
        }
        Step::Continue
    }

    /// Owners that currently have a live subscription to their seat's view.
    fn subscribed_owners(&self) -> Vec<(String, String)> {
        let game_id = &self.live.meta.game_id;
        self.live
            .meta
            .seats
            .iter()
            .filter_map(|seat| {
                let faction = seat.faction.as_str();
                let owner = self.deps.ownership.owner_of(game_id, faction)?;
                self.deps
                    .hub
                    .has_user_subscriber_in(
                        &owner,
                        game_id,
                        &topics::faction_view_user_destination(faction),
                    )
                    .then(|| (owner, faction.to_owned()))
            })
            .collect()
    }

    /// Commits with a capped back-off on transient failures. Returns the new store version.
    async fn commit(&self, request: &TickCommitRequest) -> Result<i64, StoreError> {
        let cfg = &self.deps.settings.matches;
        let mut backoff = cfg.commit_backoff;
        let mut attempt = 1_u32;
        loop {
            match self.deps.store.commit_tick(request).await {
                Ok(outcome) => return Ok(outcome.version),
                Err(StoreError::Conflict(StoreConflict::TickAlreadyCommitted { .. }))
                    if attempt > 1 =>
                {
                    // An earlier attempt may have landed although its answer was lost.
                    return self.adopt_landed_commit(request).await;
                }
                Err(error) if error.is_transient() && attempt < cfg.commit_attempts => {
                    tracing::warn!(game_id = %self.live.meta.game_id, tick = request.tick, attempt, %error, "transient commit failure; retrying");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(cfg.commit_backoff_max);
                    attempt += 1;
                }
                Err(error) => {
                    // Giving up — unless an earlier attempt landed without its answer
                    // reaching us, in which case the tick *is* committed and must be published.
                    if attempt > 1
                        && let Ok(version) = self.adopt_landed_commit(request).await
                    {
                        return Ok(version);
                    }
                    return Err(error);
                }
            }
        }
    }

    /// After "already committed" on a retry: it is our commit iff the stored row carries
    /// exactly our state hash.
    async fn adopt_landed_commit(&self, request: &TickCommitRequest) -> Result<i64, StoreError> {
        let store = &self.deps.store;
        let rows = store
            .tick_log_range(request.game_id, request.tick, request.tick, 1)
            .await?;
        let ours = rows
            .first()
            .is_some_and(|row| row.tick == request.tick && row.state_hash == request.state.hash());
        if !ours {
            return Err(StoreConflict::TickAlreadyCommitted {
                tick: request.tick,
                expected: request.tick + 1,
            }
            .into());
        }
        let head = store.get(request.game_id).await?;
        if head.tick != request.tick {
            return Err(StoreConflict::TickAlreadyCommitted {
                tick: request.tick,
                expected: head.next_tick(),
            }
            .into());
        }
        Ok(head.version)
    }

    /// Stops after an unrecoverable tick: pause the match if the store still agrees with
    /// this actor, tell spectators, and flag the in-memory copy stale.
    async fn halt(&mut self, tick: i64, reason: &str) -> Step {
        let meta = &self.live.meta;
        let store = &self.deps.store;
        let paused = match store.get(meta.id).await {
            Ok(head) if head.status == GameStatus::Running && head.next_tick() == tick => {
                match store
                    .update_status(meta.id, GameStatus::Paused, head.version)
                    .await
                {
                    Ok(updated) => Some(updated.version),
                    Err(error) => {
                        tracing::error!(game_id = %meta.game_id, tick, %error, "could not mark the failed match PAUSED");
                        None
                    }
                }
            }
            Ok(head) => {
                tracing::error!(game_id = %meta.game_id, tick, store_status = %head.status, store_next_tick = head.next_tick(), "the store moved on without this actor; leaving it untouched");
                None
            }
            Err(error) => {
                tracing::error!(game_id = %meta.game_id, tick, %error, "could not read the match head after a failed tick");
                None
            }
        };
        if let Some(version) = paused {
            let published = self
                .live
                .published()
                .with_status(GameStatus::Paused, version);
            let heartbeat = json!({
                "tick": published.tick,
                "status": GameStatus::Paused.name(),
                "startedAt": 0,
            });
            self.live.publish(published);
            self.deps.hub.publish_with(
                &topics::ticks(&meta.game_id),
                Bytes::from(heartbeat.to_string()),
                Delivery::BestEffort,
            );
        }
        self.live.mark_stale();
        tracing::error!(game_id = %meta.game_id, tick, reason, paused = paused.is_some(), "match stopped after a failed tick");
        Step::Exit(Exit::Failed)
    }

    /// Rebuilds one seat from its stored configuration (only model seats have any).
    async fn reload_seat(&mut self, seat_id: &str) {
        let meta = &self.live.meta;
        let Some(seat) = meta.seat(seat_id) else {
            return;
        };
        if seat.seat_type != SeatType::Llm {
            return;
        }
        match self.deps.store.seat(meta.id, seat_id).await {
            Ok(stored) => {
                let handle = build_seat(
                    &seat.faction,
                    seat.seat_type,
                    stored.as_ref(),
                    &self.deps.agents,
                );
                if let Some(slot) = self
                    .seats
                    .iter_mut()
                    .find(|s| s.faction_id() == &seat.faction)
                {
                    *slot = handle;
                    tracing::info!(game_id = %meta.game_id, seat = seat_id, "seat configuration reloaded");
                }
            }
            Err(error) => {
                tracing::warn!(game_id = %meta.game_id, seat = seat_id, %error, "could not reload a seat configuration; keeping the current one");
            }
        }
    }
}

/// The state the next tick starts from: `resolved` advanced by one tick, or `resolved`
/// itself once the match has concluded. (The same rule the headless runner and the replay
/// fold apply.)
pub(super) fn advance(resolved: GameState) -> GameState {
    if resolved.status == GameStatus::Concluded {
        resolved
    } else {
        let next = resolved.tick + 1;
        resolved.with_tick(next)
    }
}

/// The persisted tick envelope: who said what, what is delivered next tick, and what the
/// seats remember — everything a resumed match needs besides the state.
pub(super) fn envelope(
    messages: &[stellar_engine::action::Message],
    outbox: &Inbox,
    seat_memory: serde_json::Map<String, Value>,
) -> Result<Value, String> {
    Ok(json!({
        "messages": serde_json::to_value(messages).map_err(|e| e.to_string())?,
        "outbox": serde_json::to_value(outbox).map_err(|e| e.to_string())?,
        "seatMemory": Value::Object(seat_memory),
    }))
}

/// Everything CPU-bound about a resolved tick: hash + encode, the commit request, the wire
/// frames, the next read snapshot and the owner views.
fn prepare(
    meta: &super::model::MatchMeta,
    result: TickResult,
    seat_memory: serde_json::Map<String, Value>,
    previous: &PublishedMatch,
    resolved_ticks: i64,
    version: i64,
    viewers: &[(String, String)],
) -> Result<Prepared, String> {
    let TickResult {
        tick,
        resolved_state,
        submitted,
        events,
        messages,
        outbox,
        ..
    } = result;
    let snapshot = StateSnapshot::encode(&resolved_state).map_err(|e| e.to_string())?;
    let concluded = resolved_state.status == GameStatus::Concluded;
    let status = if concluded {
        GameStatus::Concluded
    } else {
        GameStatus::Running
    };

    let mut records = Vec::with_capacity(events.len());
    let mut event_frames = Vec::with_capacity(events.len());
    for (seq, event) in events.iter().enumerate() {
        let seq = i32::try_from(seq).map_err(|_| "too many events in one tick".to_owned())?;
        let payload = serde_json::to_value(event).map_err(|e| e.to_string())?;
        let mut frame = payload.clone();
        if let Value::Object(map) = &mut frame {
            map.insert("seq".to_owned(), Value::from(seq));
        }
        event_frames.push(Bytes::from(frame.to_string()));
        records.push(EventRecord {
            seq,
            event_type: event.event_type().to_owned(),
            payload,
        });
    }

    let request = TickCommitRequest {
        game_id: meta.id,
        tick,
        state: Arc::new(snapshot),
        status,
        expected_version: Some(version),
        actions: serde_json::to_value(&submitted).map_err(|e| e.to_string())?,
        messages: envelope(&messages, &outbox, seat_memory)?,
        events: records,
    };

    let next_state = Arc::new(advance(resolved_state));
    let outbox = Arc::new(outbox);
    let head = Head {
        status,
        resolved_ticks: resolved_ticks + 1,
        last_resolved_tick: Some(tick),
        state_hash: request.state.hash().to_owned(),
        version,
    };
    let (published, changed_systems) = PublishedMatch::derive(
        meta,
        head,
        Arc::clone(&next_state),
        Arc::clone(&outbox),
        Some(&previous.overlay),
    );

    // Owner views: fog-filtered by the one authority on what a faction may see.
    let mut owner_views = Vec::with_capacity(viewers.len());
    for (owner, faction) in viewers {
        let Some(seat) = meta.seat(faction) else {
            continue;
        };
        let view = WorldViewBuilder::build_with_profile(
            &next_state,
            &meta.scene.adjacency,
            &seat.faction,
            outbox.for_recipient(&seat.faction),
            &meta.profile,
        )
        .map_err(|e| e.to_string())?;
        let bytes = serde_json::to_vec(&view).map_err(|e| e.to_string())?;
        owner_views.push((owner.clone(), faction.clone(), Bytes::from(bytes)));
    }

    Ok(Prepared {
        request,
        event_frames,
        next_state,
        outbox,
        published,
        changed_systems,
        owner_views,
        concluded,
    })
}

/// How long a stop request waits for the actor before giving up on a clean hand-over.
pub(super) const STOP_TIMEOUT: Duration = Duration::from_secs(30);
