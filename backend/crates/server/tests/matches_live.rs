//! End-to-end tests of the live match service: real STOMP clients against a real server,
//! persistence + resume, commit-failure injection, and the bounds of the registry.

mod common;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use common::{
    Incoming, StompClient, TestServer,
    game::{App, LONG_WAIT, TestSchema, fast_settings, memory_store},
};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use stellar_engine::state::GameStatus;
use stellar_server::{
    AppState, Settings,
    matches::{
        MatchStore,
        store::{
            CommitOutcome, EventsPage, FactionConfig, GameSummary, LoadedSnapshot, NewMatch,
            ReplayBase, SeatName, SeatRef, SeatWrite, StoreError, TickCommitRequest, TickLogEntry,
        },
    },
    stomp::{
        frame::{Command, Frame},
        topics,
    },
};
use tokio::task::JoinHandle;
use uuid::Uuid;

type StoreResult<T> = Result<T, StoreError>;

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

/// Everything a STOMP client received, by destination.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<(String, Value)>>>);

impl Recorder {
    /// Reads `client` on a task until the socket closes.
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

    /// The bodies received on destinations ending in `suffix`, in arrival order.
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

fn state_on(store: Arc<dyn MatchStore>, settings: Settings) -> AppState {
    AppState::builder(settings)
        .store(store)
        .build()
        .expect("valid settings")
}

/// A store variant: its name, the store, and (Postgres) the schema it lives on — hold it
/// for as long as the store is used; the schema is dropped with it.
type StoreVariant = (&'static str, Arc<dyn MatchStore>, Option<TestSchema>);

/// The store variants a test runs on: memory always, Postgres when configured.
async fn stores(settings: &Settings) -> Vec<StoreVariant> {
    let mut all: Vec<StoreVariant> = vec![("memory", memory_store(settings), None)];
    if let Some(schema) = TestSchema::create().await {
        all.push(("postgres", schema.store(settings).await, Some(schema)));
    }
    all
}

const FOUR_BOTS: [&str; 4] = ["SCRIPTED", "AGGRESSIVE", "SCRIPTED", "AGGRESSIVE"];

fn four_bots(seed: i64, interval_ms: u64) -> Value {
    json!({ "seed": seed, "factionCount": 4, "seats": FOUR_BOTS, "tickIntervalMs": interval_ms, "joinPolicy": "open" })
}

/// Four aggressive bots: wars and eliminations, and a match that lasts (it usually runs to the
/// profile's hard tick limit), so there is room to interrupt it.
fn long_match(seed: i64, interval_ms: u64) -> Value {
    let seats = ["AGGRESSIVE"; 4];
    json!({ "seed": seed, "factionCount": 4, "seats": seats, "tickIntervalMs": interval_ms, "joinPolicy": "open" })
}

async fn start(app: &App, user: &str, id: &str) {
    app.post_empty(user, &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
}

async fn concluded(app: &App, id: &str) -> Value {
    app.until(id, "the conclusion", |s| s["status"] == "CONCLUDED")
        .await
}

/// `(tick, state hash)` of every committed tick.
async fn hashes(app: &App, id: &str) -> Vec<(i64, String)> {
    let id = Uuid::parse_str(id).expect("uuid");
    let mut all = Vec::new();
    let mut from = 0;
    loop {
        let page: Vec<TickLogEntry> = app
            .state
            .matches
            .store()
            .tick_log_range(id, from, i64::MAX, 500)
            .await
            .expect("tick log");
        let Some(last) = page.last() else { return all };
        from = last.tick + 1;
        all.extend(page.iter().map(|row| (row.tick, row.state_hash.clone())));
    }
}

/// The public event log without anything that names the match.
async fn event_keys(app: &App, id: &str) -> Vec<Value> {
    app.all_events(id, 1000).await
}

/// The ticks of the `RUNNING` heartbeats, consecutive repeats removed (a start or a resume
/// announces the status at the tick the match already is at).
fn running_ticks(heartbeats: &[Value]) -> Vec<i64> {
    let mut ticks: Vec<i64> = heartbeats
        .iter()
        .filter(|t| t["status"] == "RUNNING")
        .filter_map(|t| t["tick"].as_i64())
        .collect();
    ticks.dedup();
    ticks
}

fn key(event: &Value) -> (i64, i64, String, String) {
    (
        event["tick"].as_i64().expect("tick"),
        event["seq"].as_i64().expect("seq"),
        event["type"].as_str().expect("type").to_owned(),
        event["parties"].to_string(),
    )
}

// ---------------------------------------------------------------------------------------------
// Live stream
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spectators_and_the_owner_follow_a_match_to_its_conclusion() {
    let settings = fast_settings();
    for (kind, store, _schema) in stores(&settings).await {
        live_stream(kind, state_on(store, settings.clone())).await;
    }
}

async fn live_stream(kind: &str, state: AppState) {
    let server = TestServer::start_state(state).await;
    let app = App::new(server.state.clone());
    let id = app.create("alice", &four_bots(77, 10)).await;
    let attached = app
        .post("bob", &format!("/api/games/{id}/factions"), &json!({}))
        .await
        .ok(StatusCode::CREATED);
    let seat = attached["seatId"].as_str().expect("seat").to_owned();
    let view = topics::faction_view_subscription(&seat);
    let all = format!("/api/galaxy/{id}/overlay?bbox=-1e12,-1e12,1e12,1e12");
    let opening = app.get(&all).await.ok(StatusCode::OK);

    // An anonymous spectator: the three public topics, never a private view.
    let mut spectator = StompClient::connect(&server.ws_url(&format!("gameId={id}"))).await;
    spectator.subscribe_ok("ticks", &topics::ticks(&id)).await;
    spectator.subscribe_ok("events", &topics::events(&id)).await;
    spectator
        .subscribe_ok("overlay", &topics::overlay(&id))
        .await;
    spectator.subscribe_denied("view", &view).await;
    // The spectate bbox is validated.
    for (body, accepted) in [
        (r#"{"minX":-5,"minY":-5,"maxX":5,"maxY":5}"#, true),
        (r#"{"minX":9,"minY":-5,"maxX":5,"maxY":5}"#, false),
        ("garbage", false),
    ] {
        spectator
            .send(
                &Frame::new(Command::Send)
                    .header("destination", topics::spectate_destination(&id))
                    .header("receipt", "spectate")
                    .body(body.as_bytes().to_vec()),
            )
            .await;
        let answer = spectator.expect_frame().await;
        let expected = if accepted {
            Command::Receipt
        } else {
            Command::Error
        };
        assert_eq!(answer.command, expected, "{kind}: {body} → {answer:?}");
    }

    // The seat owner: admitted to the private view of that seat only.
    let token = |user: &str| server.token(user);
    let mut owner =
        StompClient::connect_as(&server.ws_url(&format!("gameId={id}")), &token("bob")).await;
    owner.subscribe_ok("view", &view).await;
    let other = if seat == "faction-1" {
        "faction-2"
    } else {
        "faction-1"
    };
    owner
        .subscribe_denied("other", &topics::faction_view_subscription(other))
        .await;
    // An authenticated non-owner: public topics yes, the view no.
    let mut mallory =
        StompClient::connect_as(&server.ws_url(&format!("gameId={id}")), &token("mallory")).await;
    mallory.subscribe_denied("view", &view).await;
    mallory.subscribe_ok("ticks", &topics::ticks(&id)).await;
    // The owner of the seat, but with a session opened for another game: denied.
    let mut elsewhere = StompClient::connect_as(
        &server.ws_url(&format!("gameId={}", Uuid::new_v4())),
        &token("bob"),
    )
    .await;
    elsewhere.subscribe_denied("view", &view).await;

    let (spectator, _s) = Recorder::spawn(spectator);
    let (owner, _o) = Recorder::spawn(owner);
    let (mallory, _m) = Recorder::spawn(mallory);

    start(&app, "alice", &id).await;
    app.until_tick(&id, 5).await;
    let paused = app
        .post_empty("alice", &format!("/api/games/{id}/pause"))
        .await
        .ok(StatusCode::OK);
    let paused_at = paused["tick"].as_i64().expect("tick");
    spectator
        .until("the stream to catch up with the pause", |r| {
            r.on("/ticks")
                .iter()
                .any(|t| t["status"] == "PAUSED" && t["tick"].as_i64() >= Some(paused_at))
        })
        .await;
    let seen = (
        spectator.on("/ticks").len(),
        spectator.on("/events").len(),
        owner.on("/view").len(),
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        (
            spectator.on("/ticks").len(),
            spectator.on("/events").len(),
            owner.on("/view").len()
        ),
        seen,
        "{kind}: a paused match publishes nothing"
    );
    app.post_empty("alice", &format!("/api/games/{id}/resume"))
        .await
        .ok(StatusCode::OK);

    let last = concluded(&app, &id).await;
    spectator
        .until("the concluding heartbeat", |r| {
            r.on("/ticks").iter().any(|t| t["status"] == "CONCLUDED")
        })
        .await;
    mallory
        .until("the concluding heartbeat", |r| {
            r.on("/ticks").iter().any(|t| t["status"] == "CONCLUDED")
        })
        .await;
    let committed = hashes(&app, &id).await.len() as i64;
    owner
        .until("the last owner view", |r| {
            r.on("/view").len() as i64 >= committed
        })
        .await;

    // Ticks: a heartbeat per committed tick, in order, no gap — plus one per status change
    // (start, pause, resume) — and the last one concludes.
    let ticks = spectator.on("/ticks");
    assert_eq!(
        running_ticks(&ticks),
        (0..committed).collect::<Vec<_>>(),
        "{kind}"
    );
    let statuses: Vec<&str> = ticks.iter().filter_map(|t| t["status"].as_str()).collect();
    assert_eq!(
        statuses.iter().filter(|s| **s == "PAUSED").count(),
        1,
        "{kind}"
    );
    assert_eq!(statuses.last(), Some(&"CONCLUDED"), "{kind}");
    assert_eq!(ticks.len() as i64, committed + 3, "{kind}: {statuses:?}");
    let all_ticks: Vec<i64> = ticks.iter().filter_map(|t| t["tick"].as_i64()).collect();
    assert!(
        all_ticks.windows(2).all(|w| w[0] <= w[1]),
        "{kind}: never backwards"
    );
    assert_eq!(ticks[ticks.len() - 1]["tick"], committed - 1);
    assert!(ticks.iter().all(|t| t["startedAt"].is_i64()));
    assert!(ticks.iter().any(|t| t["startedAt"].as_i64() > Some(0)));
    assert_eq!(last["tick"], committed - 1);

    // Events: exactly the log `GET /events` serves, in order, each carrying its `seq`.
    let streamed: Vec<_> = spectator.on("/events").iter().map(key).collect();
    let logged: Vec<_> = event_keys(&app, &id).await.iter().map(key).collect();
    assert!(!logged.is_empty(), "{kind}");
    assert_eq!(
        streamed, logged,
        "{kind}: the stream has no gap against the log"
    );
    for event in spectator.on("/events") {
        let fields: Vec<&String> = event.as_object().expect("object").keys().collect();
        assert!(
            fields
                .iter()
                .all(|f| ["type", "parties", "systemId", "tick", "seq", "techId"]
                    .contains(&f.as_str())),
            "{kind}: only public fields: {event}"
        );
    }

    // Overlay pointers: one per committed tick; together they name every changed system.
    let pointers = spectator.on("/overlay");
    let revisions: Vec<i64> = pointers
        .iter()
        .filter_map(|p| p["asOfTick"].as_i64())
        .collect();
    assert_eq!(revisions, (1..=committed).collect::<Vec<_>>(), "{kind}");
    let mut named = std::collections::BTreeSet::new();
    for pointer in &pointers {
        for system in pointer["changedSystems"]
            .as_array()
            .expect("changedSystems")
        {
            named.insert(system.as_str().expect("a system id").to_owned());
        }
    }
    let closing = app.get(&all).await.ok(StatusCode::OK);
    assert_eq!(closing["asOfTick"], committed);
    let by_id = |snapshot: &Value| -> std::collections::BTreeMap<String, Value> {
        snapshot["systems"]
            .as_array()
            .expect("systems")
            .iter()
            .map(|s| (s["systemId"].as_str().expect("id").to_owned(), s.clone()))
            .collect()
    };
    let (before, after) = (by_id(&opening), by_id(&closing));
    for (system, record) in &after {
        if before.get(system) != Some(record) {
            assert!(
                named.contains(system),
                "{kind}: {system} changed without a pointer"
            );
        }
    }

    // The owner got one fog-filtered view of their own seat per tick; nobody else got any.
    let views = owner.on("/view");
    assert_eq!(views.len() as i64, committed, "{kind}");
    for view in &views {
        assert_eq!(view["self"]["id"], seat.as_str());
        assert!(view["ownSystems"].is_array());
    }
    let view_ticks: Vec<i64> = views.iter().filter_map(|v| v["tick"].as_i64()).collect();
    assert!(
        view_ticks.windows(2).all(|w| w[0] <= w[1]),
        "{kind}: {view_ticks:?}"
    );
    assert!(
        owner.on("/ticks").is_empty(),
        "the owner did not subscribe to ticks"
    );
    assert_eq!(
        mallory.on("/ticks"),
        ticks,
        "{kind}: every spectator sees the same stream"
    );
    for outsider in [&spectator, &mallory] {
        assert!(
            outsider.on("/view").is_empty(),
            "{kind}: a private view leaked"
        );
        let text = format!("{:?}", outsider.0.lock().expect("lock"));
        assert!(
            !text.contains("stockpiles") && !text.contains("ownSystems"),
            "{kind}"
        );
    }

    // A concluded match is final.
    for verb in ["start", "pause", "resume"] {
        app.post_empty("alice", &format!("/api/games/{id}/{verb}"))
            .await
            .problem(StatusCode::CONFLICT);
    }
    let frame = app
        .get(&format!("/api/games/{id}/replay/{}", committed - 1))
        .await
        .ok(StatusCode::OK);
    assert_eq!(frame["status"], "CONCLUDED");
    assert_eq!(
        app.state.matches.running_count(),
        0,
        "{kind}: the loop exited"
    );

    let metrics = app.state.metrics.render();
    for name in [
        "matches_running",
        "tick_duration_seconds",
        "tick_commit_duration_seconds",
        "ticks_total",
        "events_published_total",
    ] {
        assert!(metrics.contains(name), "{kind}: /metrics lacks {name}");
    }
    server.shutdown().await.expect("clean shutdown");
}

// ---------------------------------------------------------------------------------------------
// Determinism, persistence and resume
// ---------------------------------------------------------------------------------------------

/// A whole match on a fresh in-memory server: `(per-tick hashes, events)`.
/// Regression: seat ids repeat across matches (`faction-1` exists in every one), and the owner
/// queue used to be addressed by principal + seat id only — a principal owning the same seat
/// id in two matches received both matches' views on both sessions.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_owner_view_is_delivered_only_to_sessions_of_its_match() {
    let server =
        TestServer::start_state(state_on(memory_store(&fast_settings()), fast_settings())).await;
    let app = App::new(server.state.clone());
    let mut sessions = Vec::new();
    for seed in [101, 202] {
        let id = app.create("alice", &long_match(seed, 5)).await;
        let attached = app
            .post("bob", &format!("/api/games/{id}/factions"), &json!({}))
            .await
            .ok(StatusCode::CREATED);
        let seat = attached["seatId"].as_str().expect("seat").to_owned();
        let own = app
            .get_as("bob", &format!("/api/games/{id}/state?requester={seat}"))
            .await
            .ok(StatusCode::OK);
        let home = own["ownSystems"][0]["id"]
            .as_str()
            .expect("home")
            .to_owned();
        let mut client = StompClient::connect_as(
            &server.ws_url(&format!("gameId={id}")),
            &server.token("bob"),
        )
        .await;
        client
            .subscribe_ok("view", &topics::faction_view_subscription(&seat))
            .await;
        let (recorder, _task) = Recorder::spawn(client);
        sessions.push((id, seat, home, recorder));
    }
    let (id_a, seat_a, home_a, in_a) = sessions.remove(0);
    let (id_b, seat_b, home_b, in_b) = sessions.remove(0);
    assert_eq!(seat_a, seat_b, "the same seat id in both matches");
    assert_ne!(home_a, home_b, "different seeds give different homes");

    // Only A runs: the session opened for B must stay silent.
    start(&app, "alice", &id_a).await;
    in_a.until("views of match A", |r| r.on("/view").len() >= 5)
        .await;
    assert!(
        in_b.on("/view").is_empty(),
        "match A's views reached a session of match B"
    );

    // Both run: each session sees its own match only (a home system is never lost this early
    // without the view saying so: `self.id` and the own-system list stay those of the match).
    start(&app, "alice", &id_b).await;
    in_b.until("views of match B", |r| r.on("/view").len() >= 5)
        .await;
    let seen_a = in_a.on("/view").len();
    in_a.until("more views of match A", |r| r.on("/view").len() > seen_a)
        .await;
    for (recorder, own, foreign) in [(&in_a, &home_a, &home_b), (&in_b, &home_b, &home_a)] {
        for view in recorder.on("/view") {
            let text = view["ownSystems"].to_string();
            assert!(
                !text.contains(foreign.as_str()),
                "a view of the other match: {text}"
            );
            let _ = own;
        }
    }
    for id in [&id_a, &id_b] {
        app.post_empty("alice", &format!("/api/games/{id}/pause"))
            .await
            .ok(StatusCode::OK);
    }
}

async fn reference_run(body: &Value) -> (Vec<(i64, String)>, Vec<(i64, i64, String, String)>) {
    let app = App::memory();
    let id = app.create("alice", body).await;
    start(&app, "alice", &id).await;
    concluded(&app, &id).await;
    let events = event_keys(&app, &id).await.iter().map(key).collect();
    (hashes(&app, &id).await, events)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_seed_and_seats_resolve_identically() {
    let body = four_bots(4242, 1);
    let (a, events_a) = reference_run(&body).await;
    let (b, events_b) = reference_run(&body).await;
    assert!(a.len() > 5);
    assert_eq!(a, b, "per-tick state hashes");
    assert_eq!(events_a, events_b);
    let (other, _) = reference_run(&four_bots(4243, 1)).await;
    assert_ne!(a, other, "another seed is another match");
}

/// A match created with nothing but a seat count — the default profile, its default size,
/// the small galaxy, a scripted bot in every seat — is decided by a victory condition, not
/// by the clock. This is the match the balance simulation measures
/// (`stellar-orchestrator/tests/balance_sim.rs`, game-design 08 §10), here through the real
/// service: bootstrap, the four-phase tick with negotiation rounds, the store.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_bot_matches_are_decided_before_the_hard_limit() {
    let profile = stellar_engine::config::BalanceProfile::small_default();
    let hard_limit = i64::from(profile.victory.hard_tick_limit);
    // The duel is the default (and cheapest) match: it must not be a 400-tick stall.
    for (seats, seed) in [(2, 7), (4, 7)] {
        let app = App::memory();
        let body = json!({ "seed": seed, "factionCount": seats, "tickIntervalMs": 1 });
        let created = app
            .post("alice", "/api/games", &body)
            .await
            .ok(StatusCode::CREATED);
        assert_eq!(created["balanceProfile"], "small-default");
        assert_eq!(created["size"], "SMALL");
        assert_eq!(created["galaxyShape"], "small");
        let id = created["gameId"].as_str().expect("id").to_owned();
        start(&app, "alice", &id).await;
        let summary = concluded(&app, &id).await;

        let ticks = summary["tick"].as_i64().expect("tick");
        assert!(
            (100..hard_limit).contains(&ticks),
            "{seats} seats: concluded at tick {ticks} (hard limit {hard_limit})"
        );
        let events = app.all_events(&id, 500).await;
        let kinds = |kind: &str| events.iter().filter(|e| e["type"] == kind).count();
        assert!(kinds("VictoryAchieved") >= 1, "{seats} seats: a winner");
        assert!(
            kinds("VictoryImminent") >= 1,
            "{seats} seats: a victory hold started and was announced"
        );
        assert!(
            kinds("ColonyFounded") >= seats,
            "{seats} seats: they expand"
        );
        println!("{seats} seats, seed {seed}: concluded at tick {ticks}");
    }
}

/// Stops a server the way a deploy does: cancel, then let the loops commit and exit.
async fn stop(app: &App) {
    app.state.shutdown.cancel();
    app.state.matches.drain(Duration::from_secs(10)).await;
    assert_eq!(app.state.matches.running_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_match_resumed_from_postgres_equals_an_uninterrupted_run() {
    let Some(schema) = TestSchema::create().await else {
        return;
    };
    let body = long_match(9001, 1);
    let (reference, reference_events) = reference_run(&body).await;
    assert!(
        reference.len() > 12,
        "long enough to interrupt twice: {}",
        reference.len()
    );

    // First process: run a few ticks, then go down mid-match.
    let first = App::on_schema(&schema, fast_settings()).await;
    let id = first.create("alice", &body).await;
    let attached = first
        .post(
            "bob",
            &format!("/api/games/{id}/factions"),
            &json!({ "customPersona": "Keeper of the ledger.", "goals": ["Outlast them"] }),
        )
        .await
        .ok(StatusCode::CREATED);
    let seat = attached["seatId"].as_str().expect("seat").to_owned();
    start(&first, "alice", &id).await;
    first.until_tick(&id, 4).await;
    stop(&first).await;
    let at_stop = hashes(&first, &id).await;
    assert!(at_stop.len() >= 4 && at_stop.len() < reference.len());

    // Second process: boot resumes the RUNNING match from the store, then goes down again.
    let second = App::on_schema(&schema, fast_settings()).await;
    assert_eq!(second.state.matches.loaded_count(), 0);
    second.state.matches.boot().await;
    assert!(second.state.matches.booted());
    assert_eq!(
        second.state.matches.running_count(),
        1,
        "the match loop was resumed"
    );
    assert_eq!(
        second.state.ownership.owner_of(&id, &seat).as_deref(),
        Some("bob"),
        "seat ownership is restored for the STOMP gate"
    );
    let view = second
        .get_as("bob", &format!("/api/games/{id}/state?requester={seat}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(view["self"]["id"], seat.as_str());
    let config = second
        .get_as("bob", &format!("/api/factions/{id}:{seat}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(config["persona"], "Keeper of the ledger.");
    second.until_tick(&id, at_stop.len() as i64 + 3).await;
    // A paused match stays paused across a restart.
    let paused = second.settle("alice", &id, 0).await;
    stop(&second).await;

    let third = App::on_schema(&schema, fast_settings()).await;
    third.state.matches.boot().await;
    if paused["status"] == "PAUSED" {
        assert_eq!(
            third.state.matches.running_count(),
            0,
            "PAUSED is not auto-resumed"
        );
        assert_eq!(third.summary(&id).await["status"], "PAUSED");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(third.summary(&id).await["tick"], paused["tick"]);
        third
            .post_empty("alice", &format!("/api/games/{id}/resume"))
            .await
            .ok(StatusCode::OK);
    }
    concluded(&third, &id).await;

    // Bot memory, the message outbox and the RNG all survived: every tick hashes the same.
    assert_eq!(hashes(&third, &id).await, reference);
    let events: Vec<_> = event_keys(&third, &id).await.iter().map(key).collect();
    assert_eq!(events, reference_events);
    // Replay of the stitched log verifies against the recorded hashes too.
    let last = reference.len() as i64 - 1;
    let frame = third
        .get(&format!("/api/games/{id}/replay/{last}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(
        frame["stateHash"],
        reference[reference.len() - 1].1.as_str()
    );
    assert_eq!(frame["status"], "CONCLUDED");

    // A concluded match is not resumable: a fourth boot starts nothing.
    stop(&third).await;
    let fourth = App::on_schema(&schema, fast_settings()).await;
    fourth.state.matches.boot().await;
    assert_eq!(fourth.state.matches.running_count(), 0);
    assert_eq!(fourth.summary(&id).await["status"], "CONCLUDED");
}

// ---------------------------------------------------------------------------------------------
// Commit-failure injection
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// Fail before anything is written; a retry may succeed.
    Transient,
    /// Write the tick, then report a transient failure (a lost acknowledgement).
    LostAck,
    /// Fail for good.
    Permanent,
}

/// A store whose `commit_tick` fails on demand.
#[derive(Debug)]
struct FaultyStore {
    inner: Arc<dyn MatchStore>,
    /// Faults to inject, consumed front to back, once `tick >= armed_from`.
    plan: Mutex<Vec<Fault>>,
    armed_from: AtomicI64,
    injected: AtomicUsize,
    /// Once a fault was injected, head reads and status writes fail too (a full outage).
    outage: AtomicBool,
}

impl FaultyStore {
    fn new(inner: Arc<dyn MatchStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            plan: Mutex::new(Vec::new()),
            armed_from: AtomicI64::new(i64::MAX),
            injected: AtomicUsize::new(0),
            outage: AtomicBool::new(false),
        })
    }

    fn arm(&self, from_tick: i64, faults: Vec<Fault>) {
        *self.plan.lock().expect("plan") = faults;
        self.armed_from.store(from_tick, Ordering::SeqCst);
    }

    fn down(&self) -> StoreResult<()> {
        if self.outage.load(Ordering::SeqCst) && self.injected.load(Ordering::SeqCst) > 0 {
            return Err(unavailable(true));
        }
        Ok(())
    }

    fn heal(&self) {
        self.outage.store(false, Ordering::SeqCst);
        self.plan.lock().expect("plan").clear();
        self.armed_from.store(i64::MAX, Ordering::SeqCst);
    }

    fn next_fault(&self, tick: i64) -> Option<Fault> {
        if tick < self.armed_from.load(Ordering::SeqCst) {
            return None;
        }
        let mut plan = self.plan.lock().expect("plan");
        let fault = *plan.first()?;
        if fault != Fault::Permanent {
            plan.remove(0);
        }
        self.injected.fetch_add(1, Ordering::SeqCst);
        Some(fault)
    }
}

fn unavailable(transient: bool) -> StoreError {
    StoreError::Unavailable {
        transient,
        message: "injected".to_owned(),
    }
}

#[async_trait]
impl MatchStore for FaultyStore {
    fn kind(&self) -> &'static str {
        "faulty"
    }
    async fn ping(&self) -> StoreResult<()> {
        self.inner.ping().await
    }
    async fn create_match(&self, new: NewMatch) -> StoreResult<GameSummary> {
        self.inner.create_match(new).await
    }
    async fn get(&self, id: Uuid) -> StoreResult<GameSummary> {
        self.down()?;
        self.inner.get(id).await
    }
    async fn list(&self, status: Option<GameStatus>, limit: u32) -> StoreResult<Vec<GameSummary>> {
        self.inner.list(status, limit).await
    }
    async fn list_resumable(
        &self,
        after: Option<Uuid>,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>> {
        self.inner.list_resumable(after, limit).await
    }
    async fn unfinished_created_by(
        &self,
        principal: &str,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>> {
        self.inner.unfinished_created_by(principal, limit).await
    }
    async fn list_idle(
        &self,
        before: chrono::DateTime<chrono::Utc>,
        limit: u32,
    ) -> StoreResult<Vec<GameSummary>> {
        self.inner.list_idle(before, limit).await
    }
    async fn delete_match(&self, id: Uuid) -> StoreResult<()> {
        self.inner.delete_match(id).await
    }
    async fn update_status(
        &self,
        id: Uuid,
        to: GameStatus,
        expected_version: i64,
    ) -> StoreResult<GameSummary> {
        self.down()?;
        self.inner.update_status(id, to, expected_version).await
    }
    async fn commit_tick(&self, commit: &TickCommitRequest) -> StoreResult<CommitOutcome> {
        match self.next_fault(commit.tick) {
            None => self.inner.commit_tick(commit).await,
            Some(Fault::Transient) => Err(unavailable(true)),
            Some(Fault::LostAck) => {
                self.inner.commit_tick(commit).await?;
                Err(unavailable(true))
            }
            Some(Fault::Permanent) => Err(unavailable(false)),
        }
    }
    async fn load_latest(&self, id: Uuid) -> StoreResult<LoadedSnapshot> {
        self.inner.load_latest(id).await
    }
    async fn load_replay_base(&self, id: Uuid, target_tick: i64) -> StoreResult<ReplayBase> {
        self.inner.load_replay_base(id, target_tick).await
    }
    async fn tick_log_range(
        &self,
        id: Uuid,
        from_tick: i64,
        to_tick: i64,
        limit: u32,
    ) -> StoreResult<Vec<TickLogEntry>> {
        self.inner
            .tick_log_range(id, from_tick, to_tick, limit)
            .await
    }
    async fn events_page(&self, id: Uuid, from_tick: i64, limit: u32) -> StoreResult<EventsPage> {
        self.inner.events_page(id, from_tick, limit).await
    }
    async fn seats(&self, id: Uuid) -> StoreResult<Vec<FactionConfig>> {
        self.inner.seats(id).await
    }
    async fn seat(&self, id: Uuid, seat_id: &str) -> StoreResult<Option<FactionConfig>> {
        self.inner.seat(id, seat_id).await
    }
    async fn upsert_seat(&self, write: SeatWrite) -> StoreResult<FactionConfig> {
        self.inner.upsert_seat(write).await
    }
    async fn set_display_name(
        &self,
        id: Uuid,
        seat_id: &str,
        name: Option<SeatName>,
    ) -> StoreResult<FactionConfig> {
        self.inner.set_display_name(id, seat_id, name).await
    }
    async fn bind_owner(
        &self,
        id: Uuid,
        seat_id: &str,
        principal: &str,
    ) -> StoreResult<FactionConfig> {
        self.inner.bind_owner(id, seat_id, principal).await
    }
    async fn claim_free_seat(
        &self,
        id: Uuid,
        principal: &str,
        seat_type: Option<&str>,
    ) -> StoreResult<Option<FactionConfig>> {
        self.inner.claim_free_seat(id, principal, seat_type).await
    }
    async fn seats_owned_by(&self, principal: &str, limit: u32) -> StoreResult<Vec<SeatRef>> {
        self.inner.seats_owned_by(principal, limit).await
    }
}

fn failure_settings() -> Settings {
    let mut settings = fast_settings();
    settings.matches.commit_attempts = 4;
    settings.matches.commit_backoff = Duration::from_millis(1);
    settings.matches.commit_backoff_max = Duration::from_millis(4);
    settings
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_commit_failures_are_retried_and_nothing_is_published_twice() {
    let body = long_match(606, 1);
    let (reference, reference_events) = reference_run(&body).await;
    let settings = failure_settings();
    for (kind, inner, _schema) in stores(&settings).await {
        let store = FaultyStore::new(inner);
        let server = TestServer::start_state(state_on(store.clone(), settings.clone())).await;
        let app = App::new(server.state.clone());
        let id = app.create("alice", &body).await;
        let mut spectator = StompClient::connect(&server.ws_url(&format!("gameId={id}"))).await;
        spectator.subscribe_ok("ticks", &topics::ticks(&id)).await;
        spectator.subscribe_ok("events", &topics::events(&id)).await;
        let (spectator, _task) = Recorder::spawn(spectator);

        // Tick 2: two failures, then it lands but the acknowledgement is lost, then the last
        // allowed attempt fails outright — the tick is committed all the same, and found so.
        // Tick 3: a lost acknowledgement, answered "already committed" on the retry.
        store.arm(
            2,
            vec![
                Fault::Transient,
                Fault::Transient,
                Fault::LostAck,
                Fault::Transient,
                Fault::LostAck,
            ],
        );
        start(&app, "alice", &id).await;
        concluded(&app, &id).await;
        assert_eq!(store.injected.load(Ordering::SeqCst), 5, "{kind}");
        spectator
            .until("the concluding heartbeat", |r| {
                r.on("/ticks").iter().any(|t| t["status"] == "CONCLUDED")
            })
            .await;

        assert_eq!(
            hashes(&app, &id).await,
            reference,
            "{kind}: same match as without faults"
        );
        let ticks = spectator.on("/ticks");
        let committed = reference.len() as i64;
        assert_eq!(
            running_ticks(&ticks),
            (0..committed).collect::<Vec<_>>(),
            "{kind}"
        );
        assert_eq!(
            ticks.len() as i64,
            committed + 1,
            "{kind}: one heartbeat per tick, none repeated"
        );
        let streamed: Vec<_> = spectator.on("/events").iter().map(key).collect();
        assert_eq!(
            streamed, reference_events,
            "{kind}: no event lost or duplicated"
        );
        server.shutdown().await.expect("clean shutdown");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tick_that_cannot_be_committed_is_never_published_and_the_match_pauses() {
    let body = long_match(707, 1);
    let (reference, reference_events) = reference_run(&body).await;
    let settings = failure_settings();
    // `Permanent` fails at once; a transient fault that outlives the retry budget ends the same way.
    for fault in [Fault::Permanent, Fault::Transient] {
        for (kind, inner, _schema) in stores(&settings).await {
            let store = FaultyStore::new(inner);
            let server = TestServer::start_state(state_on(store.clone(), settings.clone())).await;
            let app = App::new(server.state.clone());
            let id = app.create("alice", &body).await;
            let mut spectator = StompClient::connect(&server.ws_url(&format!("gameId={id}"))).await;
            spectator.subscribe_ok("ticks", &topics::ticks(&id)).await;
            spectator.subscribe_ok("events", &topics::events(&id)).await;
            spectator
                .subscribe_ok("overlay", &topics::overlay(&id))
                .await;
            let (spectator, _task) = Recorder::spawn(spectator);

            // Ticks 0..=3 commit; tick 4 never does.
            const FAILING: i64 = 4;
            store.arm(FAILING, vec![fault; 64]);
            start(&app, "alice", &id).await;
            let halted = app
                .until(&id, "the failed match to pause", |s| {
                    s["status"] == "PAUSED"
                })
                .await;
            assert_eq!(
                halted["tick"], FAILING,
                "{kind}/{fault:?}: four ticks resolved"
            );
            let expected_attempts = if fault == Fault::Permanent { 1 } else { 4 };
            assert_eq!(
                store.injected.load(Ordering::SeqCst),
                expected_attempts,
                "{kind}/{fault:?}"
            );
            server
                .eventually("the loop to exit", |s| s.matches.running_count() == 0)
                .await;

            // The store holds exactly the committed prefix…
            let stored = hashes(&app, &id).await;
            assert_eq!(stored, reference[..FAILING as usize], "{kind}/{fault:?}");
            // …and nothing of the failed tick reached a client or a REST read.
            spectator
                .until("the PAUSED heartbeat", |r| {
                    r.on("/ticks").iter().any(|t| t["status"] == "PAUSED")
                })
                .await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let ticks = spectator.on("/ticks");
            assert_eq!(
                running_ticks(&ticks),
                (0..=FAILING).collect::<Vec<_>>(),
                "{kind}/{fault:?}"
            );
            assert_eq!(
                ticks.len() as i64,
                FAILING + 2,
                "{kind}/{fault:?}: {ticks:?}"
            );
            assert_eq!(ticks.last().expect("a heartbeat")["tick"], FAILING);
            let prefix: Vec<_> = reference_events
                .iter()
                .filter(|e| e.0 < FAILING)
                .cloned()
                .collect();
            let streamed: Vec<_> = spectator.on("/events").iter().map(key).collect();
            assert_eq!(
                streamed, prefix,
                "{kind}/{fault:?}: no event of the failed tick"
            );
            let logged: Vec<_> = event_keys(&app, &id).await.iter().map(key).collect();
            assert_eq!(logged, prefix);
            assert!(
                spectator
                    .on("/overlay")
                    .iter()
                    .all(|p| p["asOfTick"].as_i64() <= Some(FAILING))
            );
            let overlay = app
                .get(&format!(
                    "/api/galaxy/{id}/overlay?bbox=-1e12,-1e12,1e12,1e12"
                ))
                .await
                .ok(StatusCode::OK);
            assert_eq!(overlay["asOfTick"], FAILING);
            assert!(
                app.state
                    .metrics
                    .render()
                    .contains("tick_commit_failures_total")
            );

            // Still down: a resume fails the same tick again and pauses again.
            app.post_empty("alice", &format!("/api/games/{id}/resume"))
                .await
                .ok(StatusCode::OK);
            app.until(&id, "the second pause", |s| s["status"] == "PAUSED")
                .await;
            assert_eq!(hashes(&app, &id).await.len() as i64, FAILING);

            // Repaired: the match reloads from the store and finishes exactly like the reference.
            store.heal();
            server
                .eventually("the loop to exit", |s| s.matches.running_count() == 0)
                .await;
            app.post_empty("alice", &format!("/api/games/{id}/resume"))
                .await
                .ok(StatusCode::OK);
            concluded(&app, &id).await;
            assert_eq!(hashes(&app, &id).await, reference, "{kind}/{fault:?}");
            spectator
                .until("the concluding heartbeat", |r| {
                    r.on("/ticks").iter().any(|t| t["status"] == "CONCLUDED")
                })
                .await;
            let streamed: Vec<_> = spectator.on("/events").iter().map(key).collect();
            assert_eq!(
                streamed, reference_events,
                "{kind}/{fault:?}: the stream has no gap or repeat"
            );
            server.shutdown().await.expect("clean shutdown");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_match_left_running_by_a_full_outage_is_paused_once_the_store_is_back() {
    let body = long_match(808, 1);
    let (reference, _) = reference_run(&body).await;
    let settings = failure_settings();
    let store = FaultyStore::new(memory_store(&settings));
    let app = App::new(state_on(store.clone(), settings));
    let id = app.create("alice", &body).await;
    start(&app, "alice", &id).await;
    // From tick 4 on nothing works: the commit fails and the loop cannot even pause the match.
    store.outage.store(true, Ordering::SeqCst);
    store.arm(4, vec![Fault::Permanent]);
    let deadline = tokio::time::Instant::now() + LONG_WAIT;
    while app.state.matches.running_count() > 0 {
        assert!(tokio::time::Instant::now() < deadline, "the loop exits");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // While the store is down the match cannot be read reliably: 503, never a guess.
    app.get(&format!("/api/games/{id}"))
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE);
    app.post_empty("alice", &format!("/api/games/{id}/resume"))
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE);

    // Back up: the first read reconciles — RUNNING without a loop becomes PAUSED, durably.
    store.heal();
    let summary = app.summary(&id).await;
    assert_eq!(summary["status"], "PAUSED");
    assert_eq!(summary["tick"], 4);
    let head = store
        .inner
        .get(Uuid::parse_str(&id).expect("uuid"))
        .await
        .expect("head");
    assert_eq!(head.status, GameStatus::Paused);
    app.post_empty("alice", &format!("/api/games/{id}/resume"))
        .await
        .ok(StatusCode::OK);
    concluded(&app, &id).await;
    assert_eq!(hashes(&app, &id).await, reference);
}

// ---------------------------------------------------------------------------------------------
// Bounds of the registry
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creation_is_rate_limited_per_principal() {
    let app = App::memory_with(|s| s.matches.create_per_minute = 3);
    for _ in 0..3 {
        app.post("alice", "/api/games", &json!({}))
            .await
            .ok(StatusCode::CREATED);
    }
    let refused = app.post("alice", "/api/games", &json!({})).await;
    refused.problem(StatusCode::TOO_MANY_REQUESTS);
    // Another principal has its own bucket.
    app.post("bob", "/api/games", &json!({}))
        .await
        .ok(StatusCode::CREATED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_running_match_cap_is_enforced() {
    let app = App::memory_with(|s| s.matches.max_running = 2);
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(app.create("alice", &json!({ "tickIntervalMs": 50 })).await);
    }
    start(&app, "alice", &ids[0]).await;
    start(&app, "alice", &ids[1]).await;
    assert_eq!(app.state.matches.running_count(), 2);
    app.post_empty("alice", &format!("/api/games/{}/start", ids[2]))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        app.summary(&ids[2]).await["status"],
        "CREATED",
        "a refused start changes nothing"
    );
    // Pausing one frees a slot.
    app.post_empty("alice", &format!("/api/games/{}/pause", ids[0]))
        .await
        .ok(StatusCode::OK);
    start(&app, "alice", &ids[2]).await;
    app.post_empty("alice", &format!("/api/games/{}/resume", ids[0]))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(app.summary(&ids[0]).await["status"], "PAUSED");
    stop(&app).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_memory_store_is_bounded() {
    let app = App::memory_with(|s| s.matches.memory_store_max_games = 3);
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(app.create("alice", &json!({ "tickIntervalMs": 1 })).await);
    }
    // Full of matches that are not finished: creation is refused, nothing is dropped.
    app.post("alice", "/api/games", &json!({}))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS);
    for id in &ids {
        app.get(&format!("/api/games/{id}"))
            .await
            .ok(StatusCode::OK);
    }
    // A finished match makes room: the oldest finished one is dropped.
    app.post_empty("alice", &format!("/api/games/{}/start", ids[1]))
        .await
        .ok(StatusCode::OK);
    concluded(&app, &ids[1]).await;
    let fourth = app.create("alice", &json!({})).await;
    let dropped = Uuid::parse_str(&ids[1]).expect("uuid");
    let gone = app.state.matches.store().get(dropped).await;
    assert!(
        gone.is_err_and(|e| e.is_not_found()),
        "the finished match left the store"
    );
    for id in [&ids[0], &ids[2], &fourth] {
        app.get(&format!("/api/games/{id}"))
            .await
            .ok(StatusCode::OK);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anonymous_writes_are_possible_only_when_configured() {
    let app = App::memory_with(|s| s.auth.require_login_for_writes = false);
    let created = app
        .call(
            Method::POST,
            "/api/games",
            None,
            Some(&json!({ "tickIntervalMs": 20 })),
        )
        .await
        .ok(StatusCode::CREATED);
    let id = created["gameId"].as_str().expect("id");
    // Nobody created it, so anybody may drive it…
    app.call(Method::POST, &format!("/api/games/{id}/start"), None, None)
        .await
        .ok(StatusCode::OK);
    app.call(Method::POST, &format!("/api/games/{id}/pause"), None, None)
        .await
        .ok(StatusCode::OK);
    // …but a seat still needs an identity, and a private view its owner.
    app.call(
        Method::POST,
        &format!("/api/games/{id}/factions"),
        None,
        Some(&json!({})),
    )
    .await
    .problem(StatusCode::UNAUTHORIZED);
    app.get(&format!("/api/games/{id}/state?requester=faction-1"))
        .await
        .problem(StatusCode::UNAUTHORIZED);
    // A match created by a principal stays theirs.
    let owned = app.create("alice", &json!({})).await;
    app.call(
        Method::POST,
        &format!("/api/games/{owned}/start"),
        None,
        None,
    )
    .await
    .problem(StatusCode::UNAUTHORIZED);
    app.post_empty("mallory", &format!("/api/games/{owned}/start"))
        .await
        .problem(StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_demo_match_is_started_once() {
    let demo = |settings: &mut Settings| {
        settings.demo.autostart = true;
        settings.demo.seed = 42;
        settings.demo.faction_count = 4;
        settings.demo.tick_interval = Some(Duration::from_millis(20));
    };
    // In memory: one demo match per process.
    let app = App::memory_with(demo);
    app.state.matches.boot().await;
    let games = app.get("/api/games").await.ok(StatusCode::OK);
    assert_eq!(games.as_array().map(Vec::len), Some(1));
    assert_eq!(games[0]["status"], "RUNNING");
    assert_eq!(games[0]["gameSeed"], 42);
    assert_eq!(games[0]["factions"].as_array().map(Vec::len), Some(4));
    let id = games[0]["gameId"].as_str().expect("id").to_owned();
    app.until_tick(&id, 2).await;
    // Nobody created it, so nobody but the server drives it.
    app.post_empty("alice", &format!("/api/games/{id}/pause"))
        .await
        .problem(StatusCode::FORBIDDEN);
    stop(&app).await;

    // With a database: a restart reuses the stored demo match instead of adding one.
    let Some(schema) = TestSchema::create().await else {
        return;
    };
    let mut settings = fast_settings();
    demo(&mut settings);
    let first = App::on_schema(&schema, settings.clone()).await;
    first.state.matches.boot().await;
    let games = first.get("/api/games").await.ok(StatusCode::OK);
    assert_eq!(games.as_array().map(Vec::len), Some(1));
    let id = games[0]["gameId"].as_str().expect("id").to_owned();
    first.until_tick(&id, 2).await;
    stop(&first).await;
    for _ in 0..2 {
        let next = App::on_schema(&schema, settings.clone()).await;
        next.state.matches.boot().await;
        let games = next.get("/api/games").await.ok(StatusCode::OK);
        assert_eq!(
            games.as_array().map(Vec::len),
            Some(1),
            "still one demo match"
        );
        assert_eq!(games[0]["gameId"], id.as_str());
        assert_eq!(next.state.matches.running_count(), 1, "and it was resumed");
        stop(&next).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_matches_are_evicted_and_reloaded_on_demand() {
    let Some(schema) = TestSchema::create().await else {
        return;
    };
    let mut settings = fast_settings();
    settings.matches.idle_evict_after = Duration::from_millis(60);
    let server = TestServer::start_state(
        AppState::builder(settings.clone())
            .store(schema.store(&settings).await)
            .build()
            .expect("valid settings"),
    )
    .await;
    let app = App::new(server.state.clone());
    app.state.matches.boot().await;
    let id = app.create("alice", &four_bots(31, 3)).await;
    let attached = app
        .post("bob", &format!("/api/games/{id}/factions"), &json!({}))
        .await
        .ok(StatusCode::CREATED);
    let seat = attached["seatId"].as_str().expect("seat").to_owned();
    start(&app, "alice", &id).await;
    let paused = app.settle("alice", &id, 5).await;
    let before = (
        app.get(&format!("/api/games/{id}/leaderboard"))
            .await
            .ok(StatusCode::OK),
        app.get(&format!(
            "/api/galaxy/{id}/overlay?bbox=-1e12,-1e12,1e12,1e12"
        ))
        .await
        .ok(StatusCode::OK),
    );
    assert_eq!(app.state.matches.loaded_count(), 1);

    server
        .eventually("the idle match to leave memory", |s| {
            s.matches.loaded_count() == 0
        })
        .await;
    assert_eq!(
        app.state.ownership.owner_of(&id, &seat),
        None,
        "its ownership index went too"
    );

    // The owner's STOMP subscription reloads the match (and its seat owners) on demand.
    let mut owner = StompClient::connect_as(
        &server.ws_url(&format!("gameId={id}")),
        &server.token("bob"),
    )
    .await;
    owner
        .subscribe_ok("view", &topics::faction_view_subscription(&seat))
        .await;
    server
        .eventually("the idle match to leave memory again", |s| {
            s.matches.loaded_count() == 0
        })
        .await;
    // So does any REST read, with the same answers as before.
    assert_eq!(app.summary(&id).await, paused);
    assert_eq!(
        app.get(&format!("/api/games/{id}/leaderboard"))
            .await
            .ok(StatusCode::OK),
        before.0
    );
    let overlay = app
        .get(&format!(
            "/api/galaxy/{id}/overlay?bbox=-1e12,-1e12,1e12,1e12"
        ))
        .await
        .ok(StatusCode::OK);
    assert_eq!(overlay["systems"], before.1["systems"]);
    assert_eq!(overlay["asOfTick"], before.1["asOfTick"]);
    // A running match is never evicted.
    if paused["status"] == "PAUSED" {
        app.post_empty("alice", &format!("/api/games/{id}/resume"))
            .await
            .ok(StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(app.state.matches.loaded_count(), 1);
    }
    server.shutdown().await.expect("clean shutdown");
}

// ---------------------------------------------------------------------------------------------
// Soak (run with `cargo test -p stellar-server --test matches_live -- --ignored --nocapture`)
// ---------------------------------------------------------------------------------------------

/// Sum and count of a Prometheus summary/histogram in `/metrics` text.
fn metric(metrics: &str, name: &str) -> f64 {
    metrics
        .lines()
        .filter(|line| line.starts_with(name) && !line.starts_with('#'))
        .filter_map(|line| line.rsplit(' ').next()?.parse::<f64>().ok())
        .sum()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "soak: 50 concurrent 4-bot matches at a 10 ms cadence, memory and Postgres"]
async fn soak_fifty_concurrent_matches() {
    const MATCHES: usize = 50;
    const INTERVAL_MS: u64 = 10;
    let settings = fast_settings();
    let mut variants: Vec<StoreVariant> = vec![("memory", memory_store(&settings), None)];
    if let Some(schema) = TestSchema::create().await {
        let store = stellar_server::matches::PostgresStore::new(
            schema.database(32).await,
            settings.matches.keyframe_interval,
        );
        variants.push(("postgres", Arc::new(store), Some(schema)));
    }
    for (kind, store, _schema) in variants {
        let app = App::new(state_on(store, settings.clone()));
        let before = app.state.metrics.render();
        let mut ids = Vec::new();
        for index in 0..MATCHES {
            // Half the field are builders, half are warmongers.
            let seats = if index % 2 == 0 {
                ["SCRIPTED"; 4]
            } else {
                ["AGGRESSIVE"; 4]
            };
            let body = json!({ "seed": 10_000 + index as i64, "factionCount": 4, "seats": seats, "tickIntervalMs": INTERVAL_MS });
            ids.push(app.create("alice", &body).await);
        }
        let started = std::time::Instant::now();
        for id in &ids {
            start(&app, "alice", id).await;
        }
        assert_eq!(app.state.matches.running_count(), MATCHES);
        // Reads keep being served from published snapshots while everything ticks.
        let mut reads = 0_u64;
        let mut slowest_read = Duration::ZERO;
        loop {
            let mut done = 0;
            for id in &ids {
                let read = std::time::Instant::now();
                let summary = app.summary(id).await;
                slowest_read = slowest_read.max(read.elapsed());
                reads += 1;
                done += usize::from(summary["status"] == "CONCLUDED");
            }
            if done == MATCHES {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(600),
                "{kind}: {done}/{MATCHES} concluded"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let wall = started.elapsed();
        let mut ticks = 0_usize;
        for id in &ids {
            ticks += hashes(&app, id).await.len();
        }
        let after = app.state.metrics.render();
        let delta = |name: &str| metric(&after, name) - metric(&before, name);
        let resolved = delta("ticks_total");
        let ideal = Duration::from_millis(INTERVAL_MS * (ticks / MATCHES) as u64);
        eprintln!(
            "SOAK {kind}: {MATCHES} matches, {ticks} ticks in {wall:.2?} ({:.0} ticks/s; ideal cadence {ideal:.2?}); \
             mean tick {:.3} ms, mean commit {:.3} ms; commit failures {}; {reads} summary reads, slowest {slowest_read:.2?}",
            ticks as f64 / wall.as_secs_f64(),
            1000.0 * delta("tick_duration_seconds_sum") / resolved.max(1.0),
            1000.0 * delta("tick_commit_duration_seconds_sum") / resolved.max(1.0),
            delta("tick_commit_failures_total"),
        );
        assert_eq!(delta("tick_commit_failures_total"), 0.0, "{kind}");
        assert_eq!(app.state.matches.running_count(), 0, "{kind}");
        assert!(ticks >= MATCHES * 100, "{kind}: a few hundred ticks each");
        stop(&app).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "soak: 500 STOMP spectators on one match"]
async fn soak_five_hundred_spectators() {
    const SPECTATORS: usize = 500;
    let settings = fast_settings();
    let server = TestServer::start_state(state_on(memory_store(&settings), settings)).await;
    let app = App::new(server.state.clone());
    let id = app.create("alice", &long_match(555, 10)).await;
    let connecting = std::time::Instant::now();
    let mut recorders = Vec::with_capacity(SPECTATORS);
    let mut tasks = Vec::with_capacity(SPECTATORS);
    for chunk in 0..SPECTATORS / 50 {
        let mut joining = Vec::new();
        for _ in 0..50 {
            let url = server.ws_url(&format!("gameId={id}"));
            let (ticks, events, overlay) = (
                topics::ticks(&id),
                topics::events(&id),
                topics::overlay(&id),
            );
            joining.push(tokio::spawn(async move {
                let mut client = StompClient::connect(&url).await;
                client.subscribe_ok("ticks", &ticks).await;
                client.subscribe_ok("events", &events).await;
                client.subscribe_ok("overlay", &overlay).await;
                client
            }));
        }
        for join in joining {
            let (recorder, task) = Recorder::spawn(join.await.expect("spectator connects"));
            recorders.push(recorder);
            tasks.push(task);
        }
        let _ = chunk;
    }
    let connected = connecting.elapsed();
    assert_eq!(server.state.hub.stats().sessions as usize, SPECTATORS);

    let started = std::time::Instant::now();
    start(&app, "alice", &id).await;
    concluded(&app, &id).await;
    let wall = started.elapsed();
    let committed = hashes(&app, &id).await.len();
    let events = event_keys(&app, &id).await.len();
    recorders[SPECTATORS - 1]
        .until("the last spectator to see the conclusion", |r| {
            r.on("/ticks").iter().any(|t| t["status"] == "CONCLUDED")
        })
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut complete = 0;
    let mut frames = 0_usize;
    for recorder in &recorders {
        let ticks = recorder.on("/ticks");
        let got_events = recorder.on("/events").len();
        frames += ticks.len() + got_events + recorder.on("/overlay").len();
        // Events are Reliable: a spectator that is still connected has every one of them.
        if running_ticks(&ticks).len() == committed && got_events == events {
            complete += 1;
        }
    }
    let alive = server.state.hub.stats().sessions as usize;
    eprintln!(
        "SOAK spectators: {SPECTATORS} connected in {connected:.2?}; {committed} ticks / {events} events in {wall:.2?}; \
         {frames} frames delivered ({:.0} frames/s); {complete}/{SPECTATORS} saw every tick and event; {alive} sessions alive at the end",
        frames as f64 / wall.as_secs_f64(),
    );
    assert_eq!(
        alive, SPECTATORS,
        "no spectator was dropped as a slow consumer"
    );
    assert_eq!(complete, SPECTATORS);
    server.shutdown().await.expect("clean shutdown");
}
