//! LLM seats end to end: a match whose seat is played by a model, first through the agent
//! crate's scripted model, then through the real HTTP transport against a mock Ollama.

mod common;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, Router, extract::State, routing::post};
use common::game::{App, fast_settings};
use http::StatusCode;
use serde_json::{Value, json};
use stellar_agent::{
    chat::ChatModelRegistry,
    testkit::{ScriptedChatModel, ScriptedTurn},
};
use stellar_server::{AppState, Settings, matches::AgentRuntime};
use uuid::Uuid;

const PERSONA: &str = "The Iron Duke of Vega, a cautious industrialist.";
const GOAL: &str = "Build mines before anything else";
const CONSTRAINT: &str = "Never attack a neighbour first";

fn llm_settings() -> Settings {
    let mut settings = fast_settings();
    settings.tick.negotiation_timeout = Duration::from_millis(150);
    settings.tick.action_timeout = Duration::from_millis(150);
    settings
}

/// A server whose LLM seats are played by `model`.
fn scripted_app(model: Arc<ScriptedChatModel>) -> App {
    let settings = llm_settings();
    let config = settings.agent.agent_config().expect("agent config");
    let registry = ChatModelRegistry::uniform("scripted", model, 4);
    let state = AppState::builder(settings)
        .agents(AgentRuntime::with_models(Arc::new(registry), config))
        .build()
        .expect("valid settings");
    App::new(state)
}

/// Creates `[LLM, SCRIPTED]`, seats bob (with a persona) on the LLM seat; returns
/// `(game id, seat id)`.
async fn llm_match(app: &App, interval_ms: u64) -> (String, String) {
    let id = app
        .create(
            "alice",
            &json!({ "seed": 5, "seats": ["LLM", "SCRIPTED"], "tickIntervalMs": interval_ms, "joinPolicy": "open" }),
        )
        .await;
    let attached = app
        .post(
            "bob",
            &format!("/api/games/{id}/factions"),
            &json!({
                "customPersona": PERSONA,
                "goals": [GOAL],
                "hardConstraints": [CONSTRAINT],
            }),
        )
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(
        attached["seatId"], "faction-1",
        "the free LLM seat is preferred"
    );
    (id, "faction-1".to_owned())
}

async fn own_view(app: &App, id: &str, seat: &str) -> Value {
    app.get_as("bob", &format!("/api/games/{id}/state?requester={seat}"))
        .await
        .ok(StatusCode::OK)
}

/// A reply that builds a mine on the first free slot the view shows.
fn build_reply(view: &Value) -> String {
    let planet = &view["ownSystems"][0]["ownedPlanets"][0];
    json!({
        "messages": [],
        "actions": [{
            "type": "Build",
            "planet": planet["id"],
            "slot": planet["firstFreeSlot"],
            "buildingType": "MINE",
        }],
    })
    .to_string()
}

/// What each faction submitted, per committed tick: `(tick, faction, action type)`.
async fn submitted(app: &App, id: &str) -> Vec<(i64, String, String)> {
    let rows = app
        .state
        .matches
        .store()
        .tick_log_range(Uuid::parse_str(id).expect("uuid"), 0, i64::MAX, 500)
        .await
        .expect("tick log");
    let mut all = Vec::new();
    for row in rows {
        for entry in row.actions.as_array().expect("actions") {
            let faction = entry["actor"].as_str().expect("actor");
            let kind = entry
                .pointer("/action/type")
                .or_else(|| entry.get("type"))
                .and_then(Value::as_str)
                .unwrap_or_else(|| panic!("an action type in {entry}"))
                .to_owned();
            all.push((row.tick, faction.to_owned(), kind));
        }
    }
    all
}

fn of_seat(actions: &[(i64, String, String)], seat: &str) -> Vec<String> {
    actions
        .iter()
        .filter(|(_, faction, _)| faction == seat)
        .map(|(_, _, kind)| kind.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_valid_model_answer_becomes_the_seats_actions() {
    let model = Arc::new(ScriptedChatModel::default());
    let app = scripted_app(model.clone());
    let (id, seat) = llm_match(&app, 20).await;
    let reply = build_reply(&own_view(&app, &id, &seat).await);
    for _ in 0..64 {
        model.push_reply(reply.clone());
    }
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.settle("alice", &id, 3).await;

    let actions = submitted(&app, &id).await;
    let mine = of_seat(&actions, &seat);
    assert!(
        mine.contains(&"Build".to_owned()),
        "the model's Build was accepted: {actions:?}"
    );
    assert!(
        !of_seat(&actions, "faction-2").is_empty(),
        "the scripted rival plays too"
    );
    let after = own_view(&app, &id, &seat).await;
    assert!(
        after.to_string().contains("MINE")
            || after["ownSystems"][0]["ownedPlanets"][0]["freeSlots"] != 5,
        "the engine applied it: {after}"
    );

    // The owner's persona, goals and hard constraints reach the model — and only the
    // model: no public surface repeats them.
    assert!(model.call_count() >= 1);
    let prompt = model.prompt_text(0);
    for part in [PERSONA, GOAL, CONSTRAINT, "<<<WORLDVIEW_JSON", "faction-1"] {
        assert!(prompt.contains(part), "the prompt lacks {part:?}");
    }
    for public in [
        format!("/api/games/{id}/state"),
        format!("/api/games/{id}/factions"),
        format!("/api/factions/{id}:{seat}"),
        format!("/api/games/{id}/events"),
    ] {
        let body = app.get(&public).await.ok(StatusCode::OK).to_string();
        assert!(
            !body.contains("Iron Duke") && !body.contains("mines before"),
            "{public}"
        );
    }
    let rows = app
        .get(&format!("/api/games/{id}/factions"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(rows[0]["seatType"], "LLM");
    assert_eq!(rows[0]["configured"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_model_holds_at_the_deadline_and_never_stalls_the_match() {
    let model = Arc::new(ScriptedChatModel::with_turns(std::iter::repeat_n(
        ScriptedTurn::Hang,
        256,
    )));
    let app = scripted_app(model.clone());
    let (id, seat) = llm_match(&app, 5).await;
    let started = Instant::now();
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.until_tick(&id, 4).await;
    let elapsed = started.elapsed();
    app.settle("alice", &id, 0).await;

    // Each tick waits for the phase deadlines (150 ms + 150 ms), not for the model.
    assert!(elapsed >= Duration::from_millis(4 * 150), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(8), "{elapsed:?}");
    let actions = submitted(&app, &id).await;
    let mine = of_seat(&actions, &seat);
    assert!(
        mine.iter().all(|kind| kind == "Hold"),
        "a late seat only Holds: {mine:?}"
    );
    assert!(
        of_seat(&actions, "faction-2")
            .iter()
            .any(|kind| kind != "Hold"),
        "the scripted rival was not held back: {actions:?}"
    );
    assert!(model.call_count() >= 4, "the model was asked every tick");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn garbage_from_the_model_is_re_prompted_once_and_then_held() {
    let model = Arc::new(ScriptedChatModel::new([
        "I refuse to answer in JSON.",
        "{\"actions\": [{\"type\": \"LaunchDeathStar\"}], \"messages\": []}",
    ]));
    for _ in 0..64 {
        model.push_reply("<<<not json>>>");
    }
    let app = scripted_app(model.clone());
    let (id, seat) = llm_match(&app, 20).await;
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.settle("alice", &id, 3).await;

    let actions = submitted(&app, &id).await;
    let mine = of_seat(&actions, &seat);
    assert!(
        mine.iter().all(|kind| kind == "Hold"),
        "garbage is never an action: {mine:?}"
    );
    assert!(
        of_seat(&actions, "faction-2")
            .iter()
            .any(|kind| kind != "Hold")
    );
    // One re-prompt per decision, carrying the rejection reason.
    assert!(model.call_count() >= 2);
    let first = model.prompt_text(0);
    let second = model.prompt_text(1);
    assert!(
        second.len() > first.len(),
        "the re-prompt appends a correction notice"
    );
    assert!(second.contains(PERSONA));
    // The untouched opening position: the seat built nothing.
    let view = own_view(&app, &id, &seat).await;
    assert_eq!(view["ownSystems"][0]["ownedPlanets"][0]["freeSlots"], 5);
}

// ---- the real HTTP transport -----------------------------------------------------------

#[derive(Clone, Default)]
struct MockOllama {
    requests: Arc<Mutex<Vec<Value>>>,
}

/// `POST /api/chat`: answers with a Build on the first free slot of the WorldView in the
/// prompt, in Ollama's native response shape.
async fn chat(State(mock): State<MockOllama>, Json(request): Json<Value>) -> Json<Value> {
    let user = request["messages"]
        .as_array()
        .and_then(|messages| {
            messages.iter().rev().find(|m| {
                m["role"] == "user"
                    && m["content"]
                        .as_str()
                        .is_some_and(|c| c.contains("<<<WORLDVIEW_JSON"))
            })
        })
        .and_then(|m| m["content"].as_str())
        .unwrap_or_default()
        .to_owned();
    let view: Value = user
        .split_once("<<<WORLDVIEW_JSON")
        .and_then(|(_, rest)| rest.split_once("WORLDVIEW_JSON>>>"))
        .and_then(|(json, _)| serde_json::from_str(json.trim()).ok())
        .unwrap_or(Value::Null);
    mock.requests.lock().expect("lock").push(request.clone());
    Json(json!({
        "model": request["model"],
        "message": { "role": "assistant", "content": build_reply(&view) },
        "done": true,
        "done_reason": "stop",
        "prompt_eval_count": 10,
        "eval_count": 5,
    }))
}

async fn mock_ollama() -> (SocketAddr, MockOllama) {
    let mock = MockOllama::default();
    let router = Router::new()
        .route("/api/chat", post(chat))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (addr, mock)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_llm_seat_plays_through_the_configured_http_provider() {
    let (addr, mock) = mock_ollama().await;
    let app = App::memory_with(|settings| {
        settings.agent.base_url = format!("http://{addr}");
        settings.agent.models.small = "test-small".to_owned();
        settings.agent.models.large = "test-large".to_owned();
        settings.tick.negotiation_timeout = Duration::from_secs(2);
        settings.tick.action_timeout = Duration::from_secs(2);
    });
    let status = app.get("/api/system/llm").await.ok(StatusCode::OK);
    assert_eq!(status["reachable"], true);
    assert_eq!(status["provider"], "OLLAMA");

    let (id, seat) = llm_match(&app, 20).await;
    // The owner picks the model tier; the registry maps it to the configured model name.
    app.call(
        http::Method::PATCH,
        &format!("/api/factions/{id}:{seat}"),
        Some("bob"),
        Some(&json!({ "modelTier": "LARGE" })),
    )
    .await
    .ok(StatusCode::OK);
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.settle("alice", &id, 3).await;

    let actions = submitted(&app, &id).await;
    assert!(
        of_seat(&actions, &seat).contains(&"Build".to_owned()),
        "the provider's answer was played: {actions:?}"
    );
    let requests = mock.requests.lock().expect("lock").clone();
    assert!(!requests.is_empty());
    let first = &requests[0];
    assert_eq!(first["model"], "test-large");
    assert_eq!(first["stream"], false);
    let system = first["messages"][0]["content"]
        .as_str()
        .expect("system prompt");
    assert_eq!(first["messages"][0]["role"], "system");
    for part in [PERSONA, GOAL, CONSTRAINT] {
        assert!(system.contains(part), "the system prompt lacks {part:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreachable_provider_only_makes_its_seats_hold() {
    // A port nothing listens on.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let dead = listener.local_addr().expect("addr");
    drop(listener);
    let app = App::memory_with(|settings| {
        settings.agent.base_url = format!("http://{dead}");
        settings.agent.retry_backoff = Duration::from_millis(5);
        settings.tick.negotiation_timeout = Duration::from_millis(300);
        settings.tick.action_timeout = Duration::from_millis(300);
    });
    let status = app.get("/api/system/llm").await.ok(StatusCode::OK);
    assert_eq!(
        status["reachable"], false,
        "informational only — the server still serves"
    );

    let (id, seat) = llm_match(&app, 10).await;
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.settle("alice", &id, 4).await;
    let actions = submitted(&app, &id).await;
    let mine = of_seat(&actions, &seat);
    assert!(mine.iter().all(|kind| kind == "Hold"), "{mine:?}");
    assert!(
        of_seat(&actions, "faction-2")
            .iter()
            .any(|kind| kind != "Hold")
    );
}
