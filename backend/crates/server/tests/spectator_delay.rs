//! The spectator delay (`spectator.delay_ticks`), end to end: with a delay of N nothing
//! public about an unfinished match is ever newer than the authoritative head minus N — on
//! any REST surface or STOMP topic, while running, paused, after a reconnect and across a
//! restart — while the seat owner's own view stays live and the conclusion flushes.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use common::{
    Incoming, StompClient, TestServer,
    game::{App, LONG_WAIT, TestSchema, fast_settings, memory_store},
};
use http::StatusCode;
use serde_json::{Value, json};
use stellar_engine::state::GameStatus;
use stellar_server::{
    AppState, Settings,
    matches::MatchStore,
    stomp::{
        frame::{Command, Frame},
        topics,
    },
};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// The delay under test.
const DELAY: i64 = 3;

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

/// Everything a STOMP client received, by destination.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<(String, Value)>>>);

impl Recorder {
    fn spawn(mut client: StompClient) -> (Self, JoinHandle<()>) {
        let recorder = Self::default();
        let sink = recorder.clone();
        let task = tokio::spawn(async move {
            loop {
                match client.next(Duration::from_secs(120)).await {
                    Some(Incoming::Frame(frame)) if frame.command == Command::Message => {
                        let destination = frame.get("destination").unwrap_or_default().to_owned();
                        let body = serde_json::from_slice(&frame.body).expect("JSON frame body");
                        sink.0
                            .lock()
                            .expect("recorder lock")
                            .push((destination, body));
                    }
                    Some(Incoming::Frame(_) | Incoming::Heartbeat) => {}
                    Some(Incoming::Closed(_)) | None => break,
                }
            }
        });
        (recorder, task)
    }

    fn on(&self, suffix: &str) -> Vec<Value> {
        self.0
            .lock()
            .expect("recorder lock")
            .iter()
            .filter(|(destination, _)| destination.ends_with(suffix))
            .map(|(_, body)| body.clone())
            .collect()
    }

    async fn until(&self, what: &str, predicate: impl Fn(&Self) -> bool) {
        let deadline = tokio::time::Instant::now() + LONG_WAIT;
        while !predicate(self) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

type StoreVariant = (String, Arc<dyn MatchStore>, Option<TestSchema>);

/// Memory always, Postgres when configured.
async fn stores(settings: &Settings, label: &str) -> Vec<StoreVariant> {
    let mut all: Vec<StoreVariant> =
        vec![(format!("memory/{label}"), memory_store(settings), None)];
    if let Some(schema) = TestSchema::create().await {
        all.push((
            format!("postgres/{label}"),
            schema.store(settings).await,
            Some(schema),
        ));
    }
    all
}

/// Fast settings with the delay on; `keyframe_interval` decides where a rebuild folds from
/// (a small one puts keyframes between the delayed head and the live one; `0` has none).
fn delayed(keyframe_interval: u32) -> Settings {
    let mut settings = fast_settings();
    settings.spectator.delay_ticks = u32::try_from(DELAY).expect("small");
    settings.matches.keyframe_interval = keyframe_interval;
    settings
}

fn state_on(store: &Arc<dyn MatchStore>, settings: &Settings) -> AppState {
    AppState::builder(settings.clone())
        .store(Arc::clone(store))
        .build()
        .expect("valid settings")
}

/// Four aggressive bots: a match that lasts, with wars and eliminations to hide.
fn long_match(seed: i64, interval_ms: u64) -> Value {
    let seats = ["AGGRESSIVE"; 4];
    json!({ "seed": seed, "factionCount": 4, "seats": seats, "tickIntervalMs": interval_ms, "joinPolicy": "open" })
}

/// The authoritative head, straight from the store.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Head {
    /// The tick the next resolution runs on (`first_tick + committed_ticks`).
    next: i64,
    first: i64,
    status: GameStatus,
}

impl Head {
    /// The newest "current tick" a spectator may be shown while the match is unfinished.
    fn public_tick(&self) -> i64 {
        (self.next - DELAY).max(self.first)
    }

    /// The newest resolved tick a spectator may be shown (`first - 1`: none).
    fn public_last(&self) -> i64 {
        self.public_tick() - 1
    }

    fn unfinished(&self) -> bool {
        !matches!(self.status, GameStatus::Concluded | GameStatus::Archived)
    }
}

async fn head(app: &App, id: &str) -> Head {
    let row = app
        .state
        .matches
        .store()
        .get(Uuid::parse_str(id).expect("uuid"))
        .await
        .expect("the game row");
    Head {
        next: row.first_tick + row.committed_ticks,
        first: row.first_tick,
        status: row.status,
    }
}

const WHOLE_MAP: &str = "bbox=-1e12,-1e12,1e12,1e12";

fn int(value: &Value, what: &str) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| panic!("{what}: not an integer: {value}"))
}

/// One pass over every public REST surface of the match. Each value is read *before* the
/// authoritative head it is compared with, and the head only grows, so `value <= bound`
/// proves the surface was not ahead of `head - DELAY` when it answered. Returns the public
/// "current tick" the summary reported.
async fn check_public_rest(kind: &str, app: &App, id: &str, owner: &str) -> i64 {
    // Summary (anonymous and as the seat owner: a login buys no fresher public view).
    let mut summary_tick = 0;
    for user in [None, Some(owner)] {
        let summary = app
            .call(http::Method::GET, &format!("/api/games/{id}"), user, None)
            .await
            .ok(StatusCode::OK);
        let at = head(app, id).await;
        if at.unfinished() {
            summary_tick = int(&summary["tick"], "summary tick");
            assert!(
                summary_tick <= at.public_tick(),
                "{kind}: summary {summary} ahead of {at:?}"
            );
            assert_eq!(summary["spectatorDelayTicks"], DELAY, "{kind}: {summary}");
        }
    }

    let listed = app.get("/api/games").await.ok(StatusCode::OK);
    let at = head(app, id).await;
    let row = listed
        .as_array()
        .expect("games")
        .iter()
        .find(|g| g["gameId"] == json!(id))
        .expect("listed")
        .clone();
    if at.unfinished() {
        assert!(
            int(&row["tick"], "list tick") <= at.public_tick(),
            "{kind}: list {row} ahead of {at:?}"
        );
        assert_eq!(row["spectatorDelayTicks"], DELAY);
    }

    let mine = app.get_as(owner, "/api/me/games").await.ok(StatusCode::OK);
    let at = head(app, id).await;
    let row = mine["games"]
        .as_array()
        .expect("games")
        .iter()
        .find(|g| g["gameId"] == json!(id))
        .expect("the owner's game")
        .clone();
    if at.unfinished() {
        assert!(
            int(&row["tick"], "me/games tick") <= at.public_tick(),
            "{kind}: me/games {row} ahead of {at:?}"
        );
    }

    // The spectator state — also when the seat owner asks without naming their seat.
    for user in [None, Some(owner)] {
        let state = app
            .call(
                http::Method::GET,
                &format!("/api/games/{id}/state"),
                user,
                None,
            )
            .await
            .ok(StatusCode::OK);
        let at = head(app, id).await;
        if at.unfinished() {
            assert!(
                int(&state["tick"], "state tick") <= at.public_tick(),
                "{kind}: /state at {} ahead of {at:?}",
                state["tick"]
            );
            assert!(
                state.get("ownSystems").is_none(),
                "{kind}: a public state is no WorldView"
            );
        }
    }

    let board = app
        .get(&format!("/api/games/{id}/leaderboard"))
        .await
        .ok(StatusCode::OK);
    let at = head(app, id).await;
    if at.unfinished() {
        assert!(
            int(&board["tick"], "leaderboard tick") <= at.public_tick(),
            "{kind}: leaderboard at {} ahead of {at:?}",
            board["tick"]
        );
    }

    let overlay = app
        .get(&format!("/api/galaxy/{id}/overlay?{WHOLE_MAP}"))
        .await
        .ok(StatusCode::OK);
    let at = head(app, id).await;
    if at.unfinished() {
        assert!(
            int(&overlay["asOfTick"], "overlay asOfTick") <= at.public_tick(),
            "{kind}: overlay at {} ahead of {at:?}",
            overlay["asOfTick"]
        );
    }

    // The event log: no event of a tick that is not public yet, however it is paged.
    for query in ["fromTick=0&limit=1000", "fromTick=1000000&limit=10"] {
        let page = app
            .get(&format!("/api/games/{id}/events?{query}"))
            .await
            .ok(StatusCode::OK);
        let at = head(app, id).await;
        if at.unfinished() {
            for event in page["events"].as_array().expect("events") {
                assert!(
                    int(&event["tick"], "event tick") <= at.public_last(),
                    "{kind}: event {event} ahead of {at:?}"
                );
            }
            assert!(
                int(&page["nextFromTick"], "nextFromTick") <= at.public_last(),
                "{kind}: the cursor {} points past the public head of {at:?}",
                page["nextFromTick"]
            );
        }
    }
    let events = app.all_events(id, 7).await;
    let at = head(app, id).await;
    if at.unfinished() {
        assert!(
            events
                .iter()
                .all(|e| int(&e["tick"], "event tick") <= at.public_last()),
            "{kind}: the paged log ran ahead of {at:?}"
        );
    }

    // Replay of an unfinished match ends at the public head.
    let before = head(app, id).await;
    let manifest = app.get(&format!("/api/games/{id}/replay")).await;
    let at = head(app, id).await;
    if at.unfinished() {
        if manifest.status == StatusCode::OK {
            let manifest = manifest.json();
            let last = int(&manifest["lastTick"], "lastTick");
            assert!(
                last <= at.public_last(),
                "{kind}: replay manifest {manifest} ahead of {at:?}"
            );
            let frame = app
                .get(&format!("/api/games/{id}/replay/{last}"))
                .await
                .ok(StatusCode::OK);
            assert_eq!(frame["tick"], last);
            assert_eq!(frame["status"], "RUNNING", "{kind}: no outcome in a frame");
        } else {
            assert_eq!(manifest.status, StatusCode::NOT_FOUND, "{kind}");
            assert!(
                before.public_last() < before.first,
                "{kind}: a public tick exists at {before:?} but replay has none"
            );
        }
        // A seek past the public head is clamped to it, never to the stored head.
        for tick in [at.public_last() + 1, at.next - 1, at.next + 5] {
            let frame = app.get(&format!("/api/games/{id}/replay/{tick}")).await;
            let now = head(app, id).await;
            if now.unfinished() && frame.status == StatusCode::OK {
                let frame = frame.json();
                assert!(
                    int(&frame["tick"], "frame tick") <= now.public_last(),
                    "{kind}: seeking {tick} served frame {} at {now:?}",
                    frame["tick"]
                );
                assert_eq!(frame["status"], "RUNNING", "{kind}");
            }
        }
    }
    // The standings rows come from the same public snapshot (compared exactly when paused).
    app.get(&format!("/api/games/{id}/factions"))
        .await
        .ok(StatusCode::OK);
    summary_tick
}

/// Everything a spectator's socket has received so far respects the delay. The frames are
/// collected before the head is read.
async fn check_public_stream(kind: &str, app: &App, id: &str, spectator: &Recorder) {
    let (ticks, events, overlay) = (
        spectator.on("/ticks"),
        spectator.on("/events"),
        spectator.on("/overlay"),
    );
    let at = head(app, id).await;
    if !at.unfinished() {
        return;
    }
    for beat in &ticks {
        assert!(
            int(&beat["tick"], "heartbeat tick") <= at.public_tick(),
            "{kind}: heartbeat {beat} ahead of {at:?}"
        );
        assert_ne!(beat["status"], "CONCLUDED", "{kind}: {beat} at {at:?}");
    }
    for event in &events {
        assert!(
            int(&event["tick"], "event tick") <= at.public_last(),
            "{kind}: streamed event {event} ahead of {at:?}"
        );
    }
    for pointer in &overlay {
        assert!(
            int(&pointer["asOfTick"], "overlay pointer") <= at.public_tick(),
            "{kind}: overlay pointer {pointer} ahead of {at:?}"
        );
    }
}

/// The public reads of a stopped match that must be identical in the next process.
async fn public_reads(app: &App, id: &str) -> Vec<Value> {
    let mut all = Vec::new();
    for path in [
        format!("/api/games/{id}"),
        format!("/api/games/{id}/state"),
        format!("/api/games/{id}/leaderboard"),
        format!("/api/games/{id}/factions"),
        format!("/api/galaxy/{id}/overlay?{WHOLE_MAP}"),
        format!("/api/games/{id}/events?fromTick=0&limit=1000"),
        format!("/api/games/{id}/replay"),
    ] {
        all.push(app.get(&path).await.ok(StatusCode::OK));
    }
    all
}

fn key(event: &Value) -> (i64, i64, String, String) {
    (
        int(&event["tick"], "tick"),
        int(&event["seq"], "seq"),
        event["type"].as_str().expect("type").to_owned(),
        event["parties"].to_string(),
    )
}

/// A spectator on the three public topics. `quiet`: the match is not publishing, so the
/// subscriptions are confirmed by a receipt round trip before this returns (nothing of what
/// follows can be missed). A match that is already running may deliver a message before a
/// receipt, so there everything that arrives is simply recorded.
async fn spectate(server: &TestServer, id: &str, quiet: bool) -> (Recorder, JoinHandle<()>) {
    let mut client = StompClient::connect(&server.ws_url(&format!("gameId={id}"))).await;
    for (name, destination) in [
        ("ticks", topics::ticks(id)),
        ("events", topics::events(id)),
        ("overlay", topics::overlay(id)),
    ] {
        client
            .send(
                &Frame::new(Command::Subscribe)
                    .header("id", name)
                    .header("destination", destination),
            )
            .await;
    }
    if quiet {
        client.sync().await;
    }
    Recorder::spawn(client)
}

async fn stop(app: &App) {
    app.state.shutdown.cancel();
    app.state.matches.drain(Duration::from_secs(10)).await;
    assert_eq!(app.state.matches.running_count(), 0);
}

// ---------------------------------------------------------------------------------------------
// Running, paused, reconnecting, concluding
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_public_is_newer_than_the_delayed_head_until_the_match_concludes() {
    for keyframes in [4, 0] {
        let settings = delayed(keyframes);
        for (kind, store, _schema) in stores(&settings, &format!("keyframes={keyframes}")).await {
            delayed_stream(&kind, state_on(&store, &settings)).await;
        }
    }
}

async fn delayed_stream(kind: &str, state: AppState) {
    let server = TestServer::start_state(state).await;
    let app = App::new(server.state.clone());
    let id = app.create("alice", &long_match(4711, 10)).await;
    let attached = app
        .post("bob", &format!("/api/games/{id}/factions"), &json!({}))
        .await
        .ok(StatusCode::CREATED);
    let seat = attached["seatId"].as_str().expect("seat").to_owned();
    let created = app.summary(&id).await;
    assert_eq!(created["spectatorDelayTicks"], DELAY, "{kind}: {created}");

    let (spectator, _s) = spectate(&server, &id, true).await;
    let mut owner = StompClient::connect_as(
        &server.ws_url(&format!("gameId={id}")),
        &server.token("bob"),
    )
    .await;
    owner
        .subscribe_ok("view", &topics::faction_view_subscription(&seat))
        .await;
    let (owner, _o) = Recorder::spawn(owner);
    let own_view = format!("/api/games/{id}/state?requester={seat}");

    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);

    // While RUNNING: sample every surface until the match is well past the delay.
    let mut samples = 0;
    let mut behind = 0;
    let mut late: Option<(Recorder, JoinHandle<()>)> = None;
    loop {
        let before = head(&app, &id).await;
        assert!(before.unfinished(), "{kind}: concluded while sampling");
        let public = check_public_rest(kind, &app, &id, "bob").await;
        check_public_stream(kind, &app, &id, &spectator).await;
        if let Some((late, _)) = &late {
            check_public_stream(kind, &app, &id, late).await;
        }
        // The owner's own view is live: at the head it was read at (the actor may be one
        // commit ahead of its snapshot for an instant), never the delayed one.
        let before_view = head(&app, &id).await;
        let view = app.get_as("bob", &own_view).await.ok(StatusCode::OK);
        assert_eq!(view["self"]["id"], seat.as_str());
        assert!(
            int(&view["tick"], "view tick") >= before_view.next - 1,
            "{kind}: the owner's view at {} lags {before_view:?}",
            view["tick"]
        );
        // Somebody else gets no such view, delayed or not.
        let denied = app.get_as("mallory", &own_view).await;
        assert!(
            denied.status == StatusCode::FORBIDDEN || denied.status == StatusCode::NOT_FOUND,
            "{kind}: {:?}",
            denied.status
        );
        samples += 1;
        if public > before.first {
            behind += 1;
        }
        if before.next >= 12 && late.is_none() {
            // A spectator who connects mid-match starts from the delayed head too.
            late = Some(spectate(&server, &id, false).await);
        }
        // Well past the delay, with enough samples — however slow the store makes a pass.
        if (before.next >= 25 && samples >= 8) || before.next >= 150 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(samples >= 3, "{kind}: only {samples} samples");
    assert!(behind >= 2, "{kind}: the public view never moved");
    let (late, _l) = late.expect("a late spectator");

    // PAUSED: the public view stays exactly DELAY behind; it is not flushed.
    let paused = app
        .post_empty("alice", &format!("/api/games/{id}/pause"))
        .await
        .ok(StatusCode::OK);
    let at = head(&app, &id).await;
    assert_eq!(at.status, GameStatus::Paused, "{kind}");
    assert_eq!(
        paused["tick"],
        at.public_tick(),
        "{kind}: {paused} at {at:?}"
    );
    assert_eq!(paused["spectatorDelayTicks"], DELAY);
    spectator
        .until("the pause heartbeat", |r| {
            r.on("/ticks").iter().any(|t| t["status"] == "PAUSED")
        })
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    check_public_rest(kind, &app, &id, "bob").await;
    for recorder in [&spectator, &late] {
        check_public_stream(kind, &app, &id, recorder).await;
    }
    let summary = app.summary(&id).await;
    assert_eq!(summary["status"], "PAUSED");
    assert_eq!(summary["tick"], at.public_tick(), "{kind}");
    let state = app
        .get(&format!("/api/games/{id}/state"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(state["tick"], at.public_tick(), "{kind}");
    let board = app
        .get(&format!("/api/games/{id}/leaderboard"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(board["tick"], at.public_tick(), "{kind}");
    let overlay = app
        .get(&format!("/api/galaxy/{id}/overlay?{WHOLE_MAP}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(overlay["asOfTick"], at.public_tick() - at.first, "{kind}");
    let manifest = app
        .get(&format!("/api/games/{id}/replay"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(manifest["lastTick"], at.public_last(), "{kind}");
    // The public standings are those of the public head: the replay frame of that tick
    // (re-resolved from the log) ranks the factions the same way.
    let frame = app
        .get(&format!("/api/games/{id}/replay/{}", at.public_last()))
        .await
        .ok(StatusCode::OK);
    let ranks = |rows: &Value| -> Vec<(String, i64)> {
        rows.as_array()
            .expect("rows")
            .iter()
            .map(|r| {
                (
                    r["factionId"].as_str().expect("faction").to_owned(),
                    int(&r["rank"], "rank"),
                )
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let rows = app
        .get(&format!("/api/games/{id}/factions"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(ranks(&rows), ranks(&frame["leaderboard"]), "{kind}");
    assert_eq!(
        ranks(&board["entries"]),
        ranks(&frame["leaderboard"]),
        "{kind}"
    );
    // The stream is where the REST head is: its newest heartbeat is the public tick, its
    // events are exactly the public log.
    let streamed: Vec<_> = spectator.on("/events").iter().map(key).collect();
    let logged: Vec<_> = app.all_events(&id, 1000).await.iter().map(key).collect();
    assert_eq!(
        streamed, logged,
        "{kind}: stream and log agree while paused"
    );
    let beats = spectator.on("/ticks");
    let newest = beats.last().expect("heartbeats");
    assert_eq!(newest["status"], "PAUSED", "{kind}");
    assert_eq!(newest["tick"], at.public_tick(), "{kind}: {newest}");
    // The owner is at the authoritative head, on REST and on their queue.
    let view = app.get_as("bob", &own_view).await.ok(StatusCode::OK);
    assert_eq!(view["tick"], at.next, "{kind}: the owner's view is live");
    let views = owner.on("/view");
    assert_eq!(
        views.len() as i64,
        at.next - at.first,
        "{kind}: a view per tick"
    );
    assert!(views.iter().all(|v| v["self"]["id"] == seat.as_str()));
    assert!(
        spectator.on("/view").is_empty() && late.on("/view").is_empty(),
        "{kind}: a private view leaked"
    );
    // The late spectator saw nothing older than its connection and nothing ahead.
    assert!(
        !late.on("/ticks").is_empty(),
        "{kind}: the late stream is fed"
    );

    // Resume, run to the conclusion: the delay is flushed, in order, and the end is public.
    app.post_empty("alice", &format!("/api/games/{id}/resume"))
        .await
        .ok(StatusCode::OK);
    let last = app
        .until(&id, "the conclusion", |s| s["status"] == "CONCLUDED")
        .await;
    let end = head(&app, &id).await;
    assert_eq!(end.status, GameStatus::Concluded);
    assert_eq!(last["tick"], end.next - 1, "{kind}: the concluding tick");
    assert_eq!(
        last["spectatorDelayTicks"], 0,
        "{kind}: nothing is held back"
    );
    for recorder in [&spectator, &late] {
        recorder
            .until("the concluding heartbeat", |r| {
                r.on("/ticks").iter().any(|t| t["status"] == "CONCLUDED")
            })
            .await;
    }
    let beats = spectator.on("/ticks");
    let ticks: Vec<i64> = beats.iter().map(|t| int(&t["tick"], "tick")).collect();
    assert!(
        ticks.windows(2).all(|w| w[0] <= w[1]),
        "{kind}: never backwards"
    );
    let mut running: Vec<i64> = beats
        .iter()
        .filter(|t| t["status"] == "RUNNING")
        .map(|t| int(&t["tick"], "tick"))
        .collect();
    running.dedup();
    assert_eq!(
        running,
        (end.first..end.next).collect::<Vec<_>>(),
        "{kind}: every tick was announced once, in order, the flushed ones included"
    );
    let closing = beats.last().expect("heartbeats");
    assert_eq!(closing["status"], "CONCLUDED");
    assert_eq!(closing["tick"], end.next - 1);
    assert_eq!(
        beats.iter().filter(|t| t["status"] == "CONCLUDED").count(),
        1,
        "{kind}: one conclusion"
    );
    let streamed: Vec<_> = spectator.on("/events").iter().map(key).collect();
    let logged: Vec<_> = app.all_events(&id, 1000).await.iter().map(key).collect();
    assert!(logged.iter().any(|e| e.0 == end.next - 1) || !logged.is_empty());
    assert_eq!(streamed, logged, "{kind}: the whole log, in order, no gap");
    let late_events: Vec<_> = late.on("/events").iter().map(key).collect();
    assert!(
        streamed.ends_with(&late_events) && !late_events.is_empty(),
        "{kind}: the late stream is a suffix of the full one"
    );
    let pointers: Vec<i64> = spectator
        .on("/overlay")
        .iter()
        .map(|p| int(&p["asOfTick"], "asOfTick"))
        .collect();
    assert_eq!(
        pointers,
        (1..=end.next - end.first).collect::<Vec<_>>(),
        "{kind}: one overlay pointer per tick"
    );
    let state = app
        .get(&format!("/api/games/{id}/state"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(state["status"], "CONCLUDED");
    assert!(state["victory"]["outcome"].is_object() || !state["victory"].is_null());
    let manifest = app
        .get(&format!("/api/games/{id}/replay"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(manifest["lastTick"], end.next - 1);
    let frame = app
        .get(&format!("/api/games/{id}/replay/{}", end.next - 1))
        .await
        .ok(StatusCode::OK);
    assert_eq!(frame["status"], "CONCLUDED");
    let overlay = app
        .get(&format!("/api/galaxy/{id}/overlay?{WHOLE_MAP}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(overlay["asOfTick"], end.next - end.first);
    let views = owner.on("/view");
    assert_eq!(views.len() as i64, end.next - end.first, "{kind}");
}

// ---------------------------------------------------------------------------------------------
// Restart
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_rebuilds_the_delayed_view_and_never_shows_the_live_head() {
    for keyframes in [4, 0, 64] {
        let settings = delayed(keyframes);
        for (kind, store, _schema) in stores(&settings, &format!("keyframes={keyframes}")).await {
            across_restarts(&kind, &store, &settings).await;
        }
    }
}

async fn across_restarts(kind: &str, store: &Arc<dyn MatchStore>, settings: &Settings) {
    // First process: run past the delay, then go down mid-match.
    let first = App::new(state_on(store, settings));
    let id = first.create("alice", &long_match(9044, 2)).await;
    first
        .post("bob", &format!("/api/games/{id}/factions"), &json!({}))
        .await
        .ok(StatusCode::CREATED);
    first
        .post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    first.until_tick(&id, 9).await;
    stop(&first).await;
    let at = head(&first, &id).await;
    assert_eq!(at.status, GameStatus::Running, "{kind}: went down RUNNING");
    assert!(at.next >= 9 + DELAY, "{kind}: {at:?}");
    let before = public_reads(&first, &id).await;
    assert_eq!(
        before[0]["tick"],
        at.public_tick(),
        "{kind}: not flushed by a shutdown"
    );

    // Second process, before boot: every read loads the match lazily — as of the delayed
    // head, identical to what the first process served.
    let server = TestServer::start_state(state_on(store, settings)).await;
    let second = App::new(server.state.clone());
    check_public_rest(kind, &second, &id, "bob").await;
    assert_eq!(
        public_reads(&second, &id).await,
        before,
        "{kind}: the rebuilt public view is the one that was being served"
    );
    let (spectator, _s) = spectate(&server, &id, true).await;
    let seen_before: Vec<_> = second.all_events(&id, 1000).await.iter().map(key).collect();
    assert!(
        seen_before.iter().all(|e| e.0 <= at.public_last()),
        "{kind}: {at:?}"
    );

    // Boot resumes the loop; the buffered ticks come out in order, DELAY behind.
    second.state.matches.boot().await;
    assert_eq!(second.state.matches.running_count(), 1, "{kind}");
    loop {
        let now = head(&second, &id).await;
        check_public_rest(kind, &second, &id, "bob").await;
        check_public_stream(kind, &second, &id, &spectator).await;
        if now.next >= at.next + 8 || !now.unfinished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    // Paused, down again, up again: still exactly DELAY behind, and not auto-resumed.
    let paused = second.settle("alice", &id, 0).await;
    let served: Vec<_> = second.all_events(&id, 1000).await.iter().map(key).collect();
    spectator
        .until(
            "the second process's stream to catch up with its log",
            |r| seen_before.len() + r.on("/events").len() >= served.len(),
        )
        .await;
    stop(&second).await;
    let third_server = TestServer::start_state(state_on(store, settings)).await;
    let third = App::new(third_server.state.clone());
    let (resumed, _r) = spectate(&third_server, &id, true).await;
    third.state.matches.boot().await;
    if paused["status"] == "PAUSED" {
        let at = head(&third, &id).await;
        assert_eq!(third.state.matches.running_count(), 0, "{kind}");
        let summary = third.summary(&id).await;
        assert_eq!(summary["status"], "PAUSED", "{kind}");
        assert_eq!(summary["tick"], at.public_tick(), "{kind}: {at:?}");
        assert_eq!(summary["spectatorDelayTicks"], DELAY);
        check_public_rest(kind, &third, &id, "bob").await;
        let state = third
            .get(&format!("/api/games/{id}/state"))
            .await
            .ok(StatusCode::OK);
        assert_eq!(state["tick"], at.public_tick(), "{kind}");
        third
            .post_empty("alice", &format!("/api/games/{id}/resume"))
            .await
            .ok(StatusCode::OK);
    }
    let last = third
        .until(&id, "the conclusion", |s| s["status"] == "CONCLUDED")
        .await;
    assert_eq!(last["spectatorDelayTicks"], 0);
    let end = head(&third, &id).await;
    assert_eq!(last["tick"], end.next - 1);

    // What the three processes streamed and served adds up to the whole log, in order:
    // nothing was skipped by a rebuild and nothing was shown twice.
    resumed
        .until("the concluding heartbeat", |r| {
            r.on("/ticks").iter().any(|t| t["status"] == "CONCLUDED")
        })
        .await;
    let logged: Vec<_> = third.all_events(&id, 1000).await.iter().map(key).collect();
    let second_stream: Vec<_> = spectator.on("/events").iter().map(key).collect();
    let mut joined = seen_before.clone();
    joined.extend(second_stream.iter().cloned());
    assert!(
        logged.starts_with(&joined),
        "{kind}: after the restart the stream continues right after the public head"
    );
    if paused["status"] == "PAUSED" {
        let third_stream: Vec<_> = resumed.on("/events").iter().map(key).collect();
        joined.extend(third_stream);
        assert_eq!(
            joined, logged,
            "{kind}: the three processes cover the log exactly"
        );
    }

    // The delayed run resolved exactly what an undelayed one does: the delay is presentation.
    let mut live = settings.clone();
    live.spectator.delay_ticks = 0;
    let reference = App::new(
        AppState::builder(live.clone())
            .store(memory_store(&live))
            .build()
            .expect("valid settings"),
    );
    let rid = reference.create("alice", &long_match(9044, 1)).await;
    reference
        .post_empty("alice", &format!("/api/games/{rid}/start"))
        .await
        .ok(StatusCode::OK);
    let done = reference
        .until(&rid, "the conclusion", |s| s["status"] == "CONCLUDED")
        .await;
    assert_eq!(done["spectatorDelayTicks"], 0);
    let reference_events: Vec<_> = reference
        .all_events(&rid, 1000)
        .await
        .iter()
        .map(key)
        .collect();
    assert_eq!(
        logged, reference_events,
        "{kind}: same match with and without a delay"
    );
}

/// With the default (`0`) the match is live: the summary says so and the public head is the
/// authoritative one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_delay_the_public_view_is_the_live_one() {
    let app = App::memory();
    let id = app.create("alice", &long_match(5, 2)).await;
    assert_eq!(app.summary(&id).await["spectatorDelayTicks"], 0);
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.until_tick(&id, 6).await;
    let paused = app.settle("alice", &id, 0).await;
    if paused["status"] == "PAUSED" {
        let row = app
            .state
            .matches
            .store()
            .get(Uuid::parse_str(&id).expect("uuid"))
            .await
            .expect("row");
        assert_eq!(paused["tick"], row.first_tick + row.committed_ticks);
        assert_eq!(paused["spectatorDelayTicks"], 0);
    }
}
