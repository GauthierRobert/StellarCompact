//! Router-level tests of the game REST API (`docs/specs/rest-api.md`), each run on the
//! in-memory store and — when `STELLAR_TEST_DATABASE_URL` is set — on PostgreSQL.

mod common;

use common::game::App;
use http::{Method, Request, StatusCode};
use serde_json::{Value, json};

const UNKNOWN: &str = "7f1c2a52-5d8e-4c53-9d1b-0f6c1a2b3c4d";

/// Declares every case once per store.
macro_rules! on_both_stores {
    ($($name:ident),* $(,)?) => {
        mod memory {
            $(
                #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
                async fn $name() {
                    super::$name(super::App::memory()).await;
                }
            )*
        }
        mod postgres {
            $(
                #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
                async fn $name() {
                    let Some(app) = super::App::postgres().await else { return };
                    super::$name(app).await;
                }
            )*
        }
    };
}

on_both_stores!(
    create_returns_the_summary_and_is_deterministic_in_the_seed,
    create_without_a_body_uses_the_defaults,
    games_carry_their_galaxy_shape,
    create_validates_its_input,
    create_requires_login_and_reads_require_none,
    list_is_newest_first_and_filters_by_status,
    lifecycle_transitions_and_conflicts,
    lifecycle_is_restricted_to_the_creator,
    seats_are_taken_by_invitation_and_only_before_the_start,
    spectator_state_is_strictly_public,
    world_view_only_for_the_verified_seat_owner,
    events_page_with_a_forward_cursor,
    leaderboard_ranks_every_faction,
    factions_listing_reports_seats,
    replay_is_deterministic_and_hash_verified,
    faction_config_attach_view_and_patch,
    two_owners_get_separate_seats_and_a_full_match_refuses,
    my_games_lists_owned_seats,
    overlay_snapshot_and_diff,
    unknown_matches_are_404_everywhere,
);

fn fast(extra: Value) -> Value {
    let mut body = json!({ "tickIntervalMs": 2 });
    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        body.extend(extra.clone());
    }
    body
}

async fn create_returns_the_summary_and_is_deterministic_in_the_seed(app: App) {
    let body = json!({ "seed": 7, "factionCount": 3, "balanceProfile": "small-default" });
    let reply = app.post("alice", "/api/games", &body).await;
    let created = reply.ok(StatusCode::CREATED);
    assert_eq!(created["gameSeed"], 7);
    assert_eq!(created["status"], "CREATED");
    assert_eq!(created["tick"], 0);
    assert_eq!(created["balanceProfile"], "small-default");
    assert_eq!(
        created["factions"],
        json!(["faction-1", "faction-2", "faction-3"])
    );
    let first = created["gameId"].as_str().expect("id").to_owned();

    let second = app.create("alice", &body).await;
    assert_ne!(first, second);
    // Same (seed, factionCount, profile) ⇒ the same opening position.
    let overlay = |id: &str| format!("/api/galaxy/{id}/overlay?bbox=-1e9,-1e9,1e9,1e9");
    let a = app.get(&overlay(&first)).await.ok(StatusCode::OK);
    let b = app.get(&overlay(&second)).await.ok(StatusCode::OK);
    assert_eq!(a["systems"], b["systems"]);
    assert!(!a["systems"].as_array().expect("systems").is_empty());

    // The largest seed a JSON number carries exactly round-trips.
    let max = json!({ "seed": 9_007_199_254_740_991_i64 });
    let created = app
        .post("alice", "/api/games", &max)
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(created["gameSeed"], 9_007_199_254_740_991_i64);
    let min = json!({ "seed": -9_007_199_254_740_991_i64 });
    let created = app
        .post("alice", "/api/games", &min)
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(created["gameSeed"], -9_007_199_254_740_991_i64);
}

async fn create_without_a_body_uses_the_defaults(app: App) {
    let created = app
        .post_empty("alice", "/api/games")
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(created["balanceProfile"], "small-default");
    assert_eq!(created["factions"], json!(["faction-1", "faction-2"]));
    let seed = created["gameSeed"].as_i64().expect("a derived seed");
    assert!(seed.unsigned_abs() <= 9_007_199_254_740_991);
    let other = app
        .post("alice", "/api/games", &json!({}))
        .await
        .ok(StatusCode::CREATED);
    assert_ne!(
        other["gameSeed"], created["gameSeed"],
        "seeds come from the OS RNG"
    );
}

async fn games_carry_their_galaxy_shape(app: App) {
    // Default: the small galaxy, described in full so a client needs no table of shapes.
    let small = app
        .post("alice", "/api/games", &json!({ "seed": 7 }))
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(small["galaxyShape"], "small");
    assert_eq!(small["size"], "SMALL");
    assert_eq!(
        small["galaxy"],
        json!({ "shape": "small", "rMax": 1000.0, "starListMinLevel": 3, "maxLevel": 20,
                "expectedStars": 683.2 })
    );

    let body = json!({ "seed": 7, "factionCount": 4, "galaxyShape": "colossal", "size": "LARGE" });
    let created = app
        .post("alice", "/api/games", &body)
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(created["galaxyShape"], "colossal");
    assert_eq!(created["size"], "LARGE");
    assert_eq!(created["galaxy"]["rMax"], json!(2_048_000.0));
    assert_eq!(created["galaxy"]["starListMinLevel"], json!(14));
    assert!(created["galaxy"]["expectedStars"].as_f64().expect("count") > 1e9);
    let id = created["gameId"].as_str().expect("id").to_owned();

    // The shape is stored with the match: the head and the listing report it.
    let head = app
        .get(&format!("/api/games/{id}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(head["galaxyShape"], "colossal");
    assert_eq!(head["galaxy"], created["galaxy"]);
    let listed = app.get("/api/games").await.ok(StatusCode::OK);
    let row = listed
        .as_array()
        .expect("games")
        .iter()
        .find(|g| g["gameId"] == json!(id))
        .expect("listed");
    assert_eq!(row["galaxyShape"], "colossal");

    // The match is laid out in a bounded region of the huge galaxy, away from the origin
    // block the small galaxy uses, with the usual handful of active systems.
    let overlay = app
        .get(&format!("/api/galaxy/{id}/overlay?bbox=-1e9,-1e9,1e9,1e9"))
        .await
        .ok(StatusCode::OK);
    let systems = overlay["systems"].as_array().expect("systems");
    // Four homes and what `small-default` deals four factions at LARGE.
    let per_faction = stellar_engine::config::BalanceProfile::small_default()
        .bootstrap
        .neutrals_for("large");
    assert_eq!(systems.len(), 4 + 4 * per_faction);

    // Same inputs, same opening; a different shape is a different match.
    let again = app.create("alice", &body).await;
    let other = app
        .get(&format!(
            "/api/galaxy/{again}/overlay?bbox=-1e9,-1e9,1e9,1e9"
        ))
        .await
        .ok(StatusCode::OK);
    assert_eq!(overlay["systems"], other["systems"]);

    for (shape, status) in [
        ("COLOSSAL", StatusCode::CREATED),
        (" large ", StatusCode::CREATED),
        ("", StatusCode::CREATED),
        ("galactic", StatusCode::BAD_REQUEST),
    ] {
        let reply = app
            .post("alice", "/api/games", &json!({ "galaxyShape": shape }))
            .await;
        assert_eq!(reply.status, status, "galaxyShape={shape:?}");
    }
}

async fn create_validates_its_input(app: App) {
    let bad = |body: Value| {
        let app = app.clone();
        async move { app.post("alice", "/api/games", &body).await }
    };
    let detail = bad(json!({ "seats": ["SCRIPTED", "HUMAN"] }))
        .await
        .problem(StatusCode::BAD_REQUEST);
    assert_eq!(
        detail,
        "unknown seat type: HUMAN (allowed: [SCRIPTED, AGGRESSIVE, LLM])"
    );
    let detail = bad(json!({ "factionCount": 3, "seats": ["SCRIPTED"] }))
        .await
        .problem(StatusCode::BAD_REQUEST);
    assert_eq!(
        detail,
        "seats length (1) must equal the (clamped) factionCount (3)"
    );
    for seed in [
        json!(9_007_199_254_740_992_i64),
        json!(-9_007_199_254_740_992_i64),
        json!(1.5),
        json!("42"),
        json!(1e300),
    ] {
        bad(json!({ "seed": seed }))
            .await
            .problem(StatusCode::BAD_REQUEST);
    }
    bad(json!({ "balanceProfile": "no-such-profile" }))
        .await
        .problem(StatusCode::NOT_FOUND);
    bad(json!({ "size": "GIGANTIC" }))
        .await
        .problem(StatusCode::BAD_REQUEST);
    bad(json!([1, 2, 3])).await.problem(StatusCode::BAD_REQUEST);

    // factionCount is clamped, never rejected.
    let clamped = bad(json!({ "factionCount": 99 }))
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(clamped["factions"].as_array().map(Vec::len), Some(8));
    let clamped = bad(json!({ "factionCount": -3 }))
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(clamped["factions"].as_array().map(Vec::len), Some(2));

    // A body over the per-route limit is refused before it is parsed.
    let huge = json!({ "seats": vec!["SCRIPTED"; 4000] });
    bad(huge).await.problem(StatusCode::PAYLOAD_TOO_LARGE);
    let malformed = Request::builder()
        .method(Method::POST)
        .uri("/api/games")
        .header("authorization", format!("Bearer {}", app.token("alice")))
        .body(axum::body::Body::from("{not json"))
        .expect("request");
    app.send(malformed).await.problem(StatusCode::BAD_REQUEST);
}

async fn create_requires_login_and_reads_require_none(app: App) {
    app.call(Method::POST, "/api/games", None, Some(&json!({})))
        .await
        .problem(StatusCode::UNAUTHORIZED);
    let id = app.create("alice", &json!({})).await;
    for path in [
        format!("/api/games/{id}"),
        format!("/api/games/{id}/state"),
        format!("/api/games/{id}/events"),
        format!("/api/games/{id}/leaderboard"),
        format!("/api/games/{id}/factions"),
        "/api/games".to_owned(),
    ] {
        app.get(&path).await.ok(StatusCode::OK);
    }
    app.get("/api/me/games")
        .await
        .problem(StatusCode::UNAUTHORIZED);
}

async fn list_is_newest_first_and_filters_by_status(app: App) {
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(app.create("alice", &fast(json!({}))).await);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    app.post_empty("alice", &format!("/api/games/{}/start", ids[1]))
        .await
        .ok(StatusCode::OK);
    app.post_empty("alice", &format!("/api/games/{}/pause", ids[1]))
        .await
        .ok(StatusCode::OK);

    let listed = app.get("/api/games").await.ok(StatusCode::OK);
    let listed: Vec<&str> = listed
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|g| g["gameId"].as_str())
        .collect();
    assert_eq!(listed, [&ids[2], &ids[1], &ids[0]]);

    let paused = app.get("/api/games?status=paused").await.ok(StatusCode::OK);
    assert_eq!(paused.as_array().map(Vec::len), Some(1));
    assert_eq!(paused[0]["gameId"], ids[1].as_str());
    assert_eq!(paused[0]["status"], "PAUSED");
    let created = app
        .get("/api/games?status=CREATED&limit=1")
        .await
        .ok(StatusCode::OK);
    assert_eq!(created.as_array().map(Vec::len), Some(1));
    assert_eq!(created[0]["gameId"], ids[2].as_str());
    // limit is clamped, an unknown status is a client error.
    assert_eq!(
        app.get("/api/games?limit=0")
            .await
            .ok(StatusCode::OK)
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    app.get("/api/games?limit=100000").await.ok(StatusCode::OK);
    app.get("/api/games?status=BOGUS")
        .await
        .problem(StatusCode::BAD_REQUEST);
}

async fn lifecycle_transitions_and_conflicts(app: App) {
    let id = app.create("alice", &fast(json!({ "seed": 11 }))).await;
    let path = |verb: &str| format!("/api/games/{id}/{verb}");
    app.post_empty("alice", &path("pause"))
        .await
        .problem(StatusCode::CONFLICT);
    app.post_empty("alice", &path("resume"))
        .await
        .problem(StatusCode::CONFLICT);

    let started = app
        .post_empty("alice", &path("start"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(started["status"], "RUNNING");
    app.post_empty("alice", &path("start"))
        .await
        .problem(StatusCode::CONFLICT);
    app.post_empty("alice", &path("resume"))
        .await
        .problem(StatusCode::CONFLICT);
    app.until_tick(&id, 3).await;

    let paused = app
        .post_empty("alice", &path("pause"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(paused["status"], "PAUSED");
    let at = paused["tick"].as_i64().expect("tick");
    assert!(at >= 3);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        app.summary(&id).await["tick"],
        at,
        "a paused match does not advance"
    );
    app.post_empty("alice", &path("pause"))
        .await
        .problem(StatusCode::CONFLICT);
    app.post_empty("alice", &path("start"))
        .await
        .problem(StatusCode::CONFLICT);

    let resumed = app
        .post_empty("alice", &path("resume"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(resumed["status"], "RUNNING");
    app.until_tick(&id, at + 3).await;
    app.post_empty("alice", &path("pause"))
        .await
        .ok(StatusCode::OK);
}

/// Regression (security review, finding 1): any logged-in user could claim a free seat of
/// anyone's match, and any seat owner could start, pause and resume it.
async fn lifecycle_is_restricted_to_the_creator(app: App) {
    let id = app
        .create("alice", &fast(json!({ "joinPolicy": "open" })))
        .await;
    let start = format!("/api/games/{id}/start");
    let access = |user: &'static str| {
        let app = &app;
        let path = format!("/api/games/{id}/access");
        async move { app.get_as(user, &path).await.ok(StatusCode::OK) }
    };
    app.call(Method::POST, &start, None, None)
        .await
        .problem(StatusCode::UNAUTHORIZED);
    app.post_empty("mallory", &start)
        .await
        .problem(StatusCode::FORBIDDEN);
    // Owning a seat grants no control over the match.
    app.post("bob", &format!("/api/games/{id}/factions"), &json!({}))
        .await
        .ok(StatusCode::CREATED);
    app.post_empty("bob", &start)
        .await
        .problem(StatusCode::FORBIDDEN);
    assert_eq!(app.summary(&id).await["status"], "CREATED");
    assert_eq!(access("bob").await["canControl"], false);
    assert_eq!(access("alice").await["canControl"], true);
    assert_eq!(access("alice").await["isCreator"], true);

    app.post_empty("alice", &start).await.ok(StatusCode::OK);
    for action in ["pause", "resume"] {
        for stranger in ["mallory", "bob"] {
            app.post_empty(stranger, &format!("/api/games/{id}/{action}"))
                .await
                .problem(StatusCode::FORBIDDEN);
        }
    }
    assert_eq!(app.summary(&id).await["status"], "RUNNING");
    app.post_empty("alice", &format!("/api/games/{id}/pause"))
        .await
        .ok(StatusCode::OK);
    // An operator (`auth.admin_principals`) may control any match.
    app.post_empty(common::ADMIN, &format!("/api/games/{id}/resume"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(access(common::ADMIN).await["canControl"], true);
    assert_eq!(access(common::ADMIN).await["isCreator"], false);

    // The summary and the list carry the same two flags for the caller — from the
    // server, so a creator on another device gets its controls — and never the name
    // of the creator.
    let flags = |summary: &Value| {
        (
            summary["isCreator"].as_bool().expect("isCreator"),
            summary["canControl"].as_bool().expect("canControl"),
        )
    };
    for (user, expected) in [
        (Some("alice"), (true, true)),
        (Some("bob"), (false, false)),
        (Some(common::ADMIN), (false, true)),
        (None, (false, false)),
    ] {
        let get = |path: String| {
            let app = &app;
            async move {
                match user {
                    Some(user) => app.get_as(user, &path).await.ok(StatusCode::OK),
                    None => app
                        .call(Method::GET, &path, None, None)
                        .await
                        .ok(StatusCode::OK),
                }
            }
        };
        let one = get(format!("/api/games/{id}")).await;
        assert_eq!(flags(&one), expected, "summary as {user:?}");
        let listed = get("/api/games?limit=100".to_owned()).await;
        let row = listed
            .as_array()
            .expect("a list")
            .iter()
            .find(|row| row["gameId"] == id.as_str())
            .expect("the match is listed");
        assert_eq!(flags(row), expected, "list as {user:?}");
        assert!(
            !listed.to_string().contains("alice"),
            "the creator is not named"
        );
        assert!(row.get("createdBy").is_none());
    }
}

/// Regression (security review, finding 1): seats are taken by invitation, and only before
/// the match first starts.
async fn seats_are_taken_by_invitation_and_only_before_the_start(app: App) {
    // The default policy is `invite`; the code is returned once, to the creator.
    let created = app
        .post("alice", "/api/games", &fast(json!({ "factionCount": 3 })))
        .await
        .ok(StatusCode::CREATED);
    let id = created["gameId"].as_str().expect("id").to_owned();
    let code = created["joinCode"].as_str().expect("join code").to_owned();
    assert_eq!(created["joinPolicy"], "invite");
    assert_eq!(code.len(), 16);
    assert!(
        code.bytes()
            .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b))
    );
    let attach = format!("/api/games/{id}/factions");
    let access = format!("/api/games/{id}/access");

    // The code is in no public payload, and only its creator (or an operator) can read it.
    let summary = app.summary(&id).await;
    assert_eq!(summary["joinPolicy"], "invite");
    for public in [
        summary.to_string(),
        app.get("/api/games").await.ok(StatusCode::OK).to_string(),
        app.get(&access).await.ok(StatusCode::OK).to_string(),
        app.get_as("mallory", &access)
            .await
            .ok(StatusCode::OK)
            .to_string(),
        app.get(&format!("/api/games/{id}/factions"))
            .await
            .ok(StatusCode::OK)
            .to_string(),
    ] {
        assert!(!public.contains(&code), "{public}");
        assert!(!public.contains("joinCode"), "{public}");
    }
    assert_eq!(
        app.get_as("alice", &access).await.ok(StatusCode::OK)["joinCode"],
        code.as_str()
    );
    assert_eq!(
        app.get_as(common::ADMIN, &access).await.ok(StatusCode::OK)["joinCode"],
        code.as_str()
    );

    // Without the code — or with a wrong one — a stranger gets no seat.
    for body in [
        json!({}),
        json!({ "joinCode": "AAAAAAAAAAAAAAAA" }),
        json!({ "joinCode": "" }),
        json!({ "joinCode": code.to_lowercase() }),
    ] {
        app.post("mallory", &attach, &body)
            .await
            .problem(StatusCode::FORBIDDEN);
    }
    app.post("mallory", &attach, &json!({ "joinCode": 7 }))
        .await
        .problem(StatusCode::BAD_REQUEST);
    assert_eq!(app.state.ownership.owner_of(&id, "faction-1"), None);
    // The creator needs none; an invitee presents the code.
    app.post("alice", &attach, &json!({}))
        .await
        .ok(StatusCode::CREATED);
    let bob = app
        .post(
            "bob",
            &attach,
            &json!({ "joinCode": code, "customPersona": "An invited guest." }),
        )
        .await
        .ok(StatusCode::CREATED);
    let handle = bob["factionId"].as_str().expect("handle").to_owned();
    assert_eq!(
        app.get_as("bob", &format!("/api/factions/{handle}"))
            .await
            .ok(StatusCode::OK)["persona"],
        "An invited guest.",
        "the join code is not part of the configuration"
    );

    // Once started nobody joins — not with the code, not in an open match, not when paused.
    assert_eq!(app.get(&access).await.ok(StatusCode::OK)["joinable"], true);
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.post("carol", &attach, &json!({ "joinCode": code }))
        .await
        .problem(StatusCode::CONFLICT);
    app.post_empty("alice", &format!("/api/games/{id}/pause"))
        .await
        .ok(StatusCode::OK);
    app.post("carol", &attach, &json!({ "joinCode": code }))
        .await
        .problem(StatusCode::CONFLICT);
    assert_eq!(app.get(&access).await.ok(StatusCode::OK)["joinable"], false);

    let open = app
        .post(
            "alice",
            "/api/games",
            &fast(json!({ "joinPolicy": "OPEN" })),
        )
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(open["joinPolicy"], "open");
    assert_eq!(open.get("joinCode"), None, "an open match has no code");
    let open_id = open["gameId"].as_str().expect("id");
    app.post_empty("alice", &format!("/api/games/{open_id}/start"))
        .await
        .ok(StatusCode::OK);
    app.post(
        "carol",
        &format!("/api/games/{open_id}/factions"),
        &json!({}),
    )
    .await
    .problem(StatusCode::CONFLICT);
    app.post("alice", "/api/games", &json!({ "joinPolicy": "friends" }))
        .await
        .problem(StatusCode::BAD_REQUEST);
}

/// Regression (security review, finding 5): one account could fill the server with matches,
/// model seats and running loops.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creators_have_quotas() {
    for app in apps_with(|settings| {
        settings.matches.max_unfinished_per_principal = 3;
        settings.matches.max_llm_seats_per_principal = 2;
        settings.matches.max_running_per_principal = 1;
    })
    .await
    {
        creators_have_quotas_on(app).await;
    }
}

/// The app on the in-memory store and, when a test database is configured, on PostgreSQL.
async fn apps_with(customize: impl Fn(&mut stellar_server::Settings)) -> Vec<App> {
    let mut apps = vec![App::memory_with(&customize)];
    if let Some(schema) = common::game::TestSchema::create().await {
        let mut settings = common::game::fast_settings();
        customize(&mut settings);
        apps.push(App::on_schema(&schema, settings).await);
    }
    apps
}

async fn creators_have_quotas_on(app: App) {
    let llm = json!({ "seats": ["LLM", "SCRIPTED"] });
    let first = app.create("quentin", &fast(llm.clone())).await;
    let second = app.create("quentin", &fast(llm.clone())).await;
    let refused = app
        .post("quentin", "/api/games", &fast(llm))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.contains("LLM seats"), "{refused}");
    let third = app.create("quentin", &fast(json!({}))).await;
    let refused = app
        .post("quentin", "/api/games", &fast(json!({})))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.contains("unfinished"), "{refused}");
    // Another creator is unaffected; an operator is exempt.
    app.create("rita", &fast(json!({}))).await;
    for _ in 0..4 {
        app.create(common::ADMIN, &fast(json!({}))).await;
    }

    app.post_empty("quentin", &format!("/api/games/{first}/start"))
        .await
        .ok(StatusCode::OK);
    let refused = app
        .post_empty("quentin", &format!("/api/games/{third}/start"))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.contains("running"), "{refused}");
    assert_eq!(app.summary(&third).await["status"], "CREATED");
    app.post_empty("quentin", &format!("/api/games/{first}/pause"))
        .await
        .ok(StatusCode::OK);
    app.post_empty("quentin", &format!("/api/games/{third}/start"))
        .await
        .ok(StatusCode::OK);
    app.post_empty("quentin", &format!("/api/games/{first}/resume"))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS);
    let _ = second;
}

/// Regression (security review, finding 5): abandoned matches used to stay for ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_matches_are_retired() {
    for app in apps_with(|settings| {
        settings.matches.idle_archive_after = std::time::Duration::from_millis(1500);
    })
    .await
    {
        idle_matches_are_retired_on(app).await;
    }
}

async fn idle_matches_are_retired_on(app: App) {
    let never_started = app.create("alice", &fast(json!({}))).await;
    let paused = app.create("rita", &fast(json!({}))).await;
    app.post_empty("rita", &format!("/api/games/{paused}/start"))
        .await
        .ok(StatusCode::OK);
    app.until_tick(&paused, 2).await;
    app.post_empty("rita", &format!("/api/games/{paused}/pause"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(
        app.state.matches.retire_idle().await,
        0,
        "nothing is idle yet"
    );
    tokio::time::sleep(std::time::Duration::from_millis(1700)).await;
    // A match that is ticking, and one touched a moment ago, are not idle.
    let running = app.create("sam", &fast(json!({}))).await;
    app.post_empty("sam", &format!("/api/games/{running}/start"))
        .await
        .ok(StatusCode::OK);
    let fresh = app.create("sam", &fast(json!({}))).await;
    assert_eq!(app.state.matches.retire_idle().await, 2);
    assert_eq!(app.summary(&fresh).await["status"], "CREATED");

    app.get(&format!("/api/games/{never_started}"))
        .await
        .problem(StatusCode::NOT_FOUND);
    assert_eq!(app.summary(&paused).await["status"], "ARCHIVED");
    app.get(&format!("/api/games/{paused}/replay"))
        .await
        .ok(StatusCode::OK);
    app.post_empty("rita", &format!("/api/games/{paused}/resume"))
        .await
        .problem(StatusCode::CONFLICT);
    assert_eq!(app.summary(&running).await["status"], "RUNNING");
    assert_eq!(app.state.matches.retire_idle().await, 0);
}

async fn spectator_state_is_strictly_public(app: App) {
    let id = app
        .create("alice", &fast(json!({ "factionCount": 3 })))
        .await;
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.until_tick(&id, 2).await;
    let state = app
        .get(&format!("/api/games/{id}/state"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(state["gameId"], id.as_str());
    assert_eq!(state["status"], "RUNNING");
    assert_eq!(state["reputations"].as_array().map(Vec::len), Some(3));
    assert_eq!(state["factions"].as_array().map(Vec::len), Some(3));
    // The public victory rule: the profile's condition, its threshold, hold and hard limit.
    let victory = &state["victory"];
    assert_eq!(victory["condition"], "DOMINATION");
    assert_eq!(victory["enabled"], true);
    assert_eq!(victory["thresholds"]["systemPct"], 0.55);
    assert_eq!(victory["holdTicks"], 65);
    assert_eq!(victory["hardTickLimit"], 400);
    assert!(victory["holds"].is_array());

    // Nothing a seat owner's WorldView carries may appear in any public payload.
    let events = app
        .get(&format!("/api/games/{id}/events"))
        .await
        .ok(StatusCode::OK);
    let leaderboard = app
        .get(&format!("/api/games/{id}/leaderboard"))
        .await
        .ok(StatusCode::OK);
    let factions = app
        .get(&format!("/api/games/{id}/factions"))
        .await
        .ok(StatusCode::OK);
    let overlay = app
        .get(&format!(
            "/api/galaxy/{id}/overlay?bbox=-1e12,-1e12,1e12,1e12"
        ))
        .await
        .ok(StatusCode::OK);
    let summary = app.summary(&id).await;
    for (what, payload) in [
        ("state", &state),
        ("events", &events),
        ("leaderboard", &leaderboard),
        ("factions", &factions),
        ("overlay", &overlay),
        ("summary", &summary),
    ] {
        let text = payload.to_string();
        for private in OWNER_ONLY_KEYS {
            // The overlay's public `routes` (which systems a route touches) is not the
            // owner's route list (ids, volume, status).
            if what == "overlay" && *private == "routes" {
                continue;
            }
            assert!(
                !text.contains(&format!("\"{private}\":")),
                "{private} leaked in {what}: {text}"
            );
        }
    }
    app.post_empty("alice", &format!("/api/games/{id}/pause"))
        .await
        .ok(StatusCode::OK);
}

/// Every key that exists only in a seat owner's `WorldView`.
const OWNER_ONLY_KEYS: &[&str] = &[
    "self",
    "ownSystems",
    "ownFleets",
    "neighbours",
    "stockpiles",
    "inbox",
    "pendingOffers",
    "atWarWith",
    "shipBuilds",
    "routes",
    "sightedRoutes",
    "tradeOffers",
    "orders",
    "tradeHubs",
    "victoryHolds",
    "rules",
    "buildings",
    "biome",
    "hasTerraformer",
    "terraformReady",
    "terraformsTo",
    "canCapture",
    "strength",
    "surveyed",
];

async fn world_view_only_for_the_verified_seat_owner(app: App) {
    let id = app
        .create("alice", &fast(json!({ "joinPolicy": "open" })))
        .await;
    let attached = app
        .post("bob", &format!("/api/games/{id}/factions"), &json!({}))
        .await
        .ok(StatusCode::CREATED);
    let seat = attached["seatId"].as_str().expect("seat").to_owned();
    let other = if seat == "faction-1" {
        "faction-2"
    } else {
        "faction-1"
    };
    let view = |faction: &str| format!("/api/games/{id}/state?requester={faction}");

    let own = app.get_as("bob", &view(&seat)).await.ok(StatusCode::OK);
    assert_eq!(own["self"]["id"], seat.as_str());
    assert!(own["self"]["stockpiles"].is_object());
    assert!(own["ownSystems"].as_array().is_some_and(|s| !s.is_empty()));
    // Built with the match's balance profile: the price list and the profile-derived fields.
    let rules = &own["rules"];
    assert_eq!(rules["victoryCondition"], "DOMINATION");
    assert_eq!(rules["victoryHoldTicks"], 65);
    assert!(rules["ships"].as_object().is_some_and(|s| !s.is_empty()));
    assert!(rules["colonyCost"].is_object());
    assert!(own["ownSystems"][0]["ownedPlanets"][0]["biome"].is_string());

    // The fix over the Java service: `requester` alone proves nothing.
    app.get(&view(&seat))
        .await
        .problem(StatusCode::UNAUTHORIZED);
    app.get_as("mallory", &view(&seat))
        .await
        .problem(StatusCode::FORBIDDEN);
    app.get_as("bob", &view(other))
        .await
        .problem(StatusCode::FORBIDDEN);
    app.get_as("alice", &view(other))
        .await
        .problem(StatusCode::FORBIDDEN);
    app.get_as("bob", &view("faction-99"))
        .await
        .problem(StatusCode::NOT_FOUND);
    app.get_as(
        "bob",
        &format!("/api/games/{UNKNOWN}/state?requester={seat}"),
    )
    .await
    .problem(StatusCode::NOT_FOUND);
}

async fn events_page_with_a_forward_cursor(app: App) {
    let id = app
        .create("alice", &fast(json!({ "seed": 5, "factionCount": 4, "seats": ["AGGRESSIVE", "SCRIPTED", "AGGRESSIVE", "SCRIPTED"] })))
        .await;
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.settle("alice", &id, 40).await;

    let everything = app.all_events(&id, 1000).await;
    assert!(!everything.is_empty(), "four bots produce public events");
    let keys: Vec<(i64, i64)> = everything
        .iter()
        .map(|e| {
            (
                e["tick"].as_i64().expect("tick"),
                e["seq"].as_i64().expect("seq"),
            )
        })
        .collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(keys, sorted, "ordered by (tick, seq), no duplicates");
    for event in &everything {
        assert!(event["type"].is_string());
        assert!(event["parties"].is_array());
        assert!(event.get("systemId").is_some());
    }
    // Any page size walks the same log.
    for page in [1, 3, 7] {
        assert_eq!(
            app.all_events(&id, page).await,
            everything,
            "page size {page}"
        );
    }

    let from = keys[keys.len() / 2].0;
    let tail = app
        .get(&format!("/api/games/{id}/events?fromTick={from}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(tail["fromTick"], from);
    assert_eq!(tail["gameId"], id.as_str());
    assert_eq!(tail["nextFromTick"], -1);
    let tail = tail["events"].as_array().expect("events");
    assert!(tail.iter().all(|e| e["tick"].as_i64() >= Some(from)));
    assert_eq!(tail.len(), keys.iter().filter(|k| k.0 >= from).count());

    // limit is clamped (never an error); a negative fromTick reads from the start.
    for query in ["limit=0", "limit=-5", "limit=999999", "fromTick=-9"] {
        app.get(&format!("/api/games/{id}/events?{query}"))
            .await
            .ok(StatusCode::OK);
    }
    app.get(&format!("/api/games/{id}/events?limit=abc"))
        .await
        .problem(StatusCode::BAD_REQUEST);
    let beyond = app
        .get(&format!("/api/games/{id}/events?fromTick=1000000"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(beyond["events"], json!([]));
    assert_eq!(beyond["nextFromTick"], -1);
}

async fn leaderboard_ranks_every_faction(app: App) {
    let id = app
        .create("alice", &fast(json!({ "factionCount": 4 })))
        .await;
    let board = app
        .get(&format!("/api/games/{id}/leaderboard"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(board["gameId"], id.as_str());
    assert_eq!(board["tick"], 0);
    let entries = board["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 4);
    for (index, entry) in entries.iter().enumerate() {
        assert_eq!(entry["rank"], index + 1);
        assert!(entry["factionId"].is_string());
        assert!(entry["score"].is_number());
    }
    let scores: Vec<f64> = entries.iter().filter_map(|e| e["score"].as_f64()).collect();
    assert!(scores.windows(2).all(|w| w[0] >= w[1]), "score descending");
}

async fn factions_listing_reports_seats(app: App) {
    let id = app
        .create(
            "alice",
            &json!({ "factionCount": 3, "seats": ["SCRIPTED", "LLM", "AGGRESSIVE"], "joinPolicy": "open" }),
        )
        .await;
    app.post("bob", &format!("/api/games/{id}/factions"), &json!({}))
        .await
        .ok(StatusCode::CREATED);
    let rows = app
        .get(&format!("/api/games/{id}/factions"))
        .await
        .ok(StatusCode::OK);
    let rows = rows.as_array().expect("array");
    assert_eq!(rows.len(), 3);
    let seat_types: Vec<&str> = rows.iter().filter_map(|r| r["seatType"].as_str()).collect();
    assert_eq!(seat_types, ["SCRIPTED", "LLM", "AGGRESSIVE"]);
    let mut ranks: Vec<u64> = rows.iter().filter_map(|r| r["rank"].as_u64()).collect();
    ranks.sort_unstable();
    assert_eq!(ranks, [1, 2, 3]);
    let mut tints = std::collections::BTreeSet::new();
    for row in rows {
        assert_eq!(row["status"], "ACTIVE");
        assert!(row["name"].is_string());
        assert!(row["score"].is_number());
        assert_eq!(
            row["systems"], 1,
            "every faction starts with its home system"
        );
        tints.insert(row["tint"].as_str().expect("tint").to_owned());
        // A free LLM seat is preferred by an attaching owner.
        assert_eq!(row["configured"], row["factionId"] == "faction-2", "{row}");
    }
    assert_eq!(tints.len(), 3, "distinct tints");
    assert!(
        !rows.iter().any(|r| r.to_string().contains("bob")),
        "owners are never listed"
    );
}

async fn replay_is_deterministic_and_hash_verified(app: App) {
    let id = app
        .create("alice", &fast(json!({ "seed": 21, "factionCount": 3, "seats": ["AGGRESSIVE", "SCRIPTED", "AGGRESSIVE"] })))
        .await;
    // Nothing resolved yet: nothing to replay.
    app.get(&format!("/api/games/{id}/replay"))
        .await
        .problem(StatusCode::NOT_FOUND);
    app.get(&format!("/api/games/{id}/replay/0"))
        .await
        .problem(StatusCode::NOT_FOUND);

    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    let stopped = app.settle("alice", &id, 80).await;
    // The public tick counts resolved ticks; once concluded it is the concluding tick.
    let resolved =
        stopped["tick"].as_i64().expect("tick") + i64::from(stopped["status"] == "CONCLUDED");
    assert!(resolved >= 8, "{stopped}");

    let manifest = app
        .get(&format!("/api/games/{id}/replay"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(manifest["gameId"], id.as_str());
    assert_eq!(manifest["profile"], "small-default");
    assert_eq!(manifest["tickCount"], resolved);
    let first = manifest["firstTick"].as_i64().expect("firstTick");
    let last = manifest["lastTick"].as_i64().expect("lastTick");
    assert_eq!(last - first + 1, resolved);

    // The last frame equals the live read model: same leaderboard, same reputations.
    let frame = app
        .get(&format!("/api/games/{id}/replay/{last}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(frame["tick"], last);
    assert!(frame["stateHash"].as_str().is_some_and(|h| h.len() == 64));
    let board = app
        .get(&format!("/api/games/{id}/leaderboard"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(frame["leaderboard"], board["entries"]);
    let state = app
        .get(&format!("/api/games/{id}/state"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(frame["reputations"], state["reputations"]);

    // Every frame is reproducible, in any order (cache hit or fresh fold), and carries the
    // events the log has for its tick.
    let events = app.all_events(&id, 1000).await;
    let mut seen = Vec::new();
    for tick in [first, first + 1, last / 2, last - 1, last - 2, 3] {
        let a = app
            .get(&format!("/api/games/{id}/replay/{tick}"))
            .await
            .ok(StatusCode::OK);
        let b = app
            .get(&format!("/api/games/{id}/replay/{tick}"))
            .await
            .ok(StatusCode::OK);
        assert_eq!(a, b);
        assert_eq!(a["tick"], tick);
        let expected: Vec<&Value> = events.iter().filter(|e| e["tick"] == tick).collect();
        let got: Vec<&Value> = a["events"].as_array().expect("events").iter().collect();
        assert_eq!(got, expected, "tick {tick}");
        seen.push(a["stateHash"].clone());
    }
    seen.sort_by_key(Value::to_string);
    seen.dedup();
    assert_eq!(seen.len(), 6, "every tick has its own state hash");

    // Out-of-range ticks clamp to the nearest frame; a non-number is a client error.
    let clamped = app
        .get(&format!("/api/games/{id}/replay/999999"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(clamped["tick"], last);
    let clamped = app
        .get(&format!("/api/games/{id}/replay/-4"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(clamped["tick"], first);
    app.get(&format!("/api/games/{id}/replay/abc"))
        .await
        .problem(StatusCode::BAD_REQUEST);
}

async fn faction_config_attach_view_and_patch(app: App) {
    let id = app
        .create("alice", &fast(json!({ "joinPolicy": "open" })))
        .await;
    let attach = format!("/api/games/{id}/factions");
    app.call(Method::POST, &attach, None, Some(&json!({})))
        .await
        .problem(StatusCode::UNAUTHORIZED);
    app.post("bob", &format!("/api/games/{UNKNOWN}/factions"), &json!({}))
        .await
        .problem(StatusCode::NOT_FOUND);
    app.post(
        "bob",
        &attach,
        &json!({ "customPersona": "x".repeat(50_000) }),
    )
    .await
    .problem(StatusCode::BAD_REQUEST);

    let attached = app
        .post(
            "bob",
            &attach,
            &json!({
                "customPersona": "A patient merchant prince.",
                "goals": ["Dominate trade", "Avoid war"],
                "hardConstraints": ["Never break a treaty"],
                "modelTier": "MEDIUM"
            }),
        )
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(attached["gameId"], id.as_str());
    let seat = attached["seatId"].as_str().expect("seat").to_owned();
    let handle = attached["factionId"].as_str().expect("handle").to_owned();
    assert_eq!(handle, format!("{id}:{seat}"));
    let path = format!("/api/factions/{handle}");

    let own = app.get_as("bob", &path).await.ok(StatusCode::OK);
    assert_eq!(own["owner"], true);
    assert_eq!(own["configured"], true);
    assert_eq!(own["persona"], "A patient merchant prince.");
    assert_eq!(own["goals"], json!(["Dominate trade", "Avoid war"]));
    assert_eq!(own["hardConstraints"], json!(["Never break a treaty"]));
    assert_eq!(own["modelTier"], "MEDIUM");

    // Everyone else — anonymous included — sees the redacted view.
    for redacted in [app.get(&path).await, app.get_as("mallory", &path).await] {
        let view = redacted.ok(StatusCode::OK);
        assert_eq!(view["owner"], false);
        assert_eq!(view["configured"], true);
        assert_eq!(view["persona"], Value::Null);
        assert_eq!(view["goals"], json!([]));
        assert_eq!(view["hardConstraints"], json!([]));
        assert_eq!(view["modelTier"], Value::Null);
        assert!(!view.to_string().contains("merchant"));
    }
    for unknown in [
        format!("/api/factions/{UNKNOWN}:faction-1"),
        format!("/api/factions/{id}:faction-99"),
        "/api/factions/nonsense".to_owned(),
    ] {
        app.get(&unknown).await.problem(StatusCode::NOT_FOUND);
    }

    // PATCH: owner only; present fields replace, absent ones are kept.
    let patch = json!({ "goals": ["Survive"] });
    app.call(Method::PATCH, &path, None, Some(&patch))
        .await
        .problem(StatusCode::UNAUTHORIZED);
    app.call(Method::PATCH, &path, Some("mallory"), Some(&patch))
        .await
        .problem(StatusCode::FORBIDDEN);
    let patched = app
        .call(Method::PATCH, &path, Some("bob"), Some(&patch))
        .await
        .ok(StatusCode::OK);
    assert_eq!(patched["goals"], json!(["Survive"]));
    assert_eq!(patched["persona"], "A patient merchant prince.");
    assert_eq!(patched["hardConstraints"], json!(["Never break a treaty"]));
    assert_eq!(patched["modelTier"], "MEDIUM");
    assert_eq!(app.get_as("bob", &path).await.ok(StatusCode::OK), patched);

    // Re-attaching updates the same seat while the match is not running…
    let again = app
        .post("bob", &attach, &json!({ "customPersona": "A warlord." }))
        .await
        .ok(StatusCode::CREATED);
    assert_eq!(again["seatId"], seat.as_str());
    assert_eq!(
        app.get_as("bob", &path).await.ok(StatusCode::OK)["persona"],
        "A warlord."
    );

    // …and is refused, like PATCH, once the match has started.
    app.post_empty("alice", &format!("/api/games/{id}/start"))
        .await
        .ok(StatusCode::OK);
    app.call(Method::PATCH, &path, Some("bob"), Some(&patch))
        .await
        .problem(StatusCode::CONFLICT);
    app.post("bob", &attach, &json!({}))
        .await
        .problem(StatusCode::CONFLICT);
    app.call(Method::PATCH, &path, Some("mallory"), Some(&patch))
        .await
        .problem(StatusCode::FORBIDDEN);
    // Regression (security review, finding 2): pausing used to thaw the directives, so an
    // owner could pause, feed what the public spectator stream showed into the persona and
    // goals, and resume. Directives stay frozen from the first start until CONCLUDED.
    app.post_empty("alice", &format!("/api/games/{id}/pause"))
        .await
        .ok(StatusCode::OK);
    let access = app
        .get_as("bob", &format!("/api/games/{id}/access"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(access["directivesLocked"], true);
    assert_eq!(access["joinable"], false);
    for body in [
        json!({ "modelTier": "LARGE" }),
        json!({ "goals": ["Exploit what the leaderboard showed"] }),
        json!({ "customPersona": "Now a raider." }),
    ] {
        let refused = app
            .call(Method::PATCH, &path, Some("bob"), Some(&body))
            .await
            .problem(StatusCode::CONFLICT);
        assert!(refused.contains("frozen"), "{refused}");
    }
    app.post("bob", &attach, &json!({ "customPersona": "Now a raider." }))
        .await
        .problem(StatusCode::CONFLICT);
    let kept = app.get_as("bob", &path).await.ok(StatusCode::OK);
    assert_eq!(kept["persona"], "A warlord.");
    assert_eq!(
        kept["goals"],
        json!([]),
        "as the last pre-start attach left them"
    );
    assert_eq!(kept["modelTier"], "SMALL");
}

async fn two_owners_get_separate_seats_and_a_full_match_refuses(app: App) {
    let id = app
        .create("alice", &json!({ "factionCount": 2, "joinPolicy": "open" }))
        .await;
    let attach = format!("/api/games/{id}/factions");
    let empty = json!({});
    let (bob, carol) = tokio::join!(
        app.post("bob", &attach, &empty),
        app.post("carol", &attach, &empty),
    );
    let bob = bob.ok(StatusCode::CREATED);
    let carol = carol.ok(StatusCode::CREATED);
    assert_ne!(bob["seatId"], carol["seatId"]);
    app.post("dave", &attach, &json!({}))
        .await
        .problem(StatusCode::FORBIDDEN);
    // The STOMP gate reads the same ownership.
    for (user, seat) in [("bob", &bob["seatId"]), ("carol", &carol["seatId"])] {
        let seat = seat.as_str().expect("seat");
        assert_eq!(
            app.state.ownership.owner_of(&id, seat).as_deref(),
            Some(user)
        );
    }
}

async fn my_games_lists_owned_seats(app: App) {
    let empty = app.get_as("bob", "/api/me/games").await.ok(StatusCode::OK);
    assert_eq!(empty, json!({ "username": "bob", "games": [] }));
    let first = app
        .create("alice", &json!({ "seed": 3, "joinPolicy": "open" }))
        .await;
    let second = app
        .create("alice", &json!({ "seed": 4, "joinPolicy": "open" }))
        .await;
    for id in [&first, &second] {
        app.post("bob", &format!("/api/games/{id}/factions"), &json!({}))
            .await
            .ok(StatusCode::CREATED);
    }
    let mine = app.get_as("bob", "/api/me/games").await.ok(StatusCode::OK);
    assert_eq!(mine["username"], "bob");
    let games = mine["games"].as_array().expect("games");
    assert_eq!(games.len(), 2);
    let mut ids: Vec<&str> = games.iter().filter_map(|g| g["gameId"].as_str()).collect();
    ids.sort_unstable();
    let mut expected = [first.as_str(), second.as_str()];
    expected.sort_unstable();
    assert_eq!(ids, expected);
    for game in games {
        let id = game["gameId"].as_str().expect("id");
        assert_eq!(
            game["factionId"],
            format!("{id}:{}", game["seatId"].as_str().expect("seat"))
        );
        assert_eq!(game["status"], "CREATED");
        assert_eq!(game["tick"], 0);
        assert_eq!(game["balanceProfile"], "small-default");
        assert!(game["gameSeed"].is_i64());
    }
    assert_eq!(
        app.get_as("alice", "/api/me/games")
            .await
            .ok(StatusCode::OK)["games"],
        json!([]),
        "creating a match does not seat its creator"
    );
}

async fn overlay_snapshot_and_diff(app: App) {
    let id = app
        .create("alice", &fast(json!({ "seed": 9, "factionCount": 4, "seats": ["AGGRESSIVE", "AGGRESSIVE", "SCRIPTED", "SCRIPTED"] })))
        .await;
    let all = format!("/api/galaxy/{id}/overlay?bbox=-1e12,-1e12,1e12,1e12");
    let opening = app.get(&all).await.ok(StatusCode::OK);
    assert_eq!(opening["gameId"], id.as_str());
    assert_eq!(opening["asOfTick"], 0);
    assert_eq!(opening["sinceTick"], 0);
    assert_eq!(opening["bbox"]["minX"], -1e12);
    assert!(opening["blockades"].is_array());
    let systems = opening["systems"].as_array().expect("systems");
    let owned = systems.iter().filter(|s| !s["owner"].is_null()).count();
    assert_eq!(owned, 4, "one home system per faction");
    for system in systems {
        let star = system["starId"].as_str().expect("starId is a string");
        assert!(
            star.parse::<u64>().is_ok(),
            "an unsigned decimal string: {star}"
        );
        assert!(system["systemId"].is_string());
        assert!(system["x"].is_f64() && system["y"].is_f64());
        assert!(system["contested"].is_boolean());
        assert!(system["fleets"].is_array());
        assert!(
            system["routes"]
                .as_array()
                .is_some_and(|r| r.iter().all(|x| x["toSystemId"].is_string()))
        );
        assert_eq!(system["owner"].is_null(), system["tint"].is_null());
    }

    // The bbox filters (both spellings agree, corners in any order).
    let home = systems
        .iter()
        .find(|s| !s["owner"].is_null())
        .expect("a home");
    let (x, y) = (
        home["x"].as_f64().expect("x"),
        home["y"].as_f64().expect("y"),
    );
    let tight = app
        .get(&format!(
            "/api/galaxy/{id}/overlay?bbox={},{},{},{}",
            x + 0.001,
            y + 0.001,
            x - 0.001,
            y - 0.001
        ))
        .await
        .ok(StatusCode::OK);
    assert_eq!(tight["systems"], json!([home]));
    let separate = app
        .get(&format!(
            "/api/galaxy/{id}/overlay?minX={}&minY={}&maxX={}&maxY={}",
            x - 0.001,
            y - 0.001,
            x + 0.001,
            y + 0.001
        ))
        .await
        .ok(StatusCode::OK);
    assert_eq!(separate["systems"], tight["systems"]);
    for bad in [
        "",
        "?bbox=1,2,3",
        "?bbox=a,b,c,d",
        "?bbox=1,2,3,NaN",
        "?minX=1&minY=2",
        "?bbox=1,2,3,4&sinceTick=x",
    ] {
        app.get(&format!("/api/galaxy/{id}/overlay{bad}"))
            .await
            .problem(StatusCode::BAD_REQUEST);
    }

    // Run a little, snapshot, run on: the diff since the snapshot, applied to it, must
    // reproduce the later full snapshot (a system that reverted is in the diff too).
    let start = format!("/api/games/{id}/start");
    app.post_empty("alice", &start).await.ok(StatusCode::OK);
    let early = app.settle("alice", &id, 4).await;
    let held = app.get(&all).await.ok(StatusCode::OK);
    let held_at = held["asOfTick"].as_i64().expect("asOfTick");
    assert!(held_at >= 4);
    assert_ne!(
        held["systems"], opening["systems"],
        "the bots change the map"
    );
    if early["status"] == "PAUSED" {
        app.post_empty("alice", &format!("/api/games/{id}/resume"))
            .await
            .ok(StatusCode::OK);
    }
    let stopped = app.settle("alice", &id, held_at + 40).await;
    let full = app.get(&all).await.ok(StatusCode::OK);
    let as_of = full["asOfTick"].as_i64().expect("asOfTick");
    assert_eq!(
        as_of,
        stopped["tick"].as_i64().expect("tick") + i64::from(stopped["status"] == "CONCLUDED"),
        "asOfTick counts committed ticks"
    );

    let by_id = |snapshot: &Value| -> std::collections::BTreeMap<String, Value> {
        snapshot["systems"]
            .as_array()
            .expect("systems")
            .iter()
            .map(|s| (s["systemId"].as_str().expect("id").to_owned(), s.clone()))
            .collect()
    };
    let diff = app
        .get(&format!("{all}&sinceTick={held_at}"))
        .await
        .ok(StatusCode::OK);
    assert_eq!(diff["asOfTick"], as_of);
    assert_eq!(diff["sinceTick"], held_at);
    let changed = by_id(&diff);
    let mut patched = by_id(&held);
    assert!(as_of == held_at || !changed.is_empty());
    assert!(changed.len() <= patched.len());
    patched.extend(changed);
    assert_eq!(patched, by_id(&full));

    // Nothing changed since the head: an empty diff.
    let none = app
        .get(&format!("{all}&sinceTick={}", as_of + 1))
        .await
        .ok(StatusCode::OK);
    assert_eq!(none["systems"], json!([]));
    assert_eq!(none["asOfTick"], as_of);
}

async fn unknown_matches_are_404_everywhere(app: App) {
    for path in [
        format!("/api/games/{UNKNOWN}"),
        format!("/api/games/{UNKNOWN}/state"),
        format!("/api/games/{UNKNOWN}/events"),
        format!("/api/games/{UNKNOWN}/leaderboard"),
        format!("/api/games/{UNKNOWN}/factions"),
        format!("/api/games/{UNKNOWN}/replay"),
        format!("/api/games/{UNKNOWN}/replay/3"),
        format!("/api/galaxy/{UNKNOWN}/overlay?bbox=0,0,1,1"),
        "/api/games/not-a-uuid".to_owned(),
        "/api/galaxy/42/overlay?bbox=0,0,1,1".to_owned(),
    ] {
        app.get(&path).await.problem(StatusCode::NOT_FOUND);
    }
    for verb in ["start", "pause", "resume"] {
        app.post_empty("alice", &format!("/api/games/{UNKNOWN}/{verb}"))
            .await
            .problem(StatusCode::NOT_FOUND);
    }
}
