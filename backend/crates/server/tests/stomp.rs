//! End-to-end tests of the STOMP-over-WebSocket endpoint: a real server on an ephemeral port,
//! driven by a real WebSocket client.

mod common;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use bytes::Bytes;
use common::{Incoming, QUIET, StompClient, TestServer, WAIT, handshake_status, test_settings};
use stellar_server::{
    AppState,
    stomp::{
        AppMessageError, AppMessageHandler, Delivery, SessionInfo,
        frame::{Command, Frame},
        topics,
    },
};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const GAME: &str = "game-A";

fn json(text: &str) -> Bytes {
    Bytes::copy_from_slice(text.as_bytes())
}

// ---------------------------------------------------------------------------------------------
// Handshake, CONNECT, heart-beats
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn connect_negotiates_subprotocol_version_and_heartbeat() {
    let server = TestServer::start().await;
    let mut client = StompClient::open(&server.ws_url("gameId=game-A"))
        .await
        .unwrap();
    assert_eq!(client.subprotocol.as_deref(), Some("v12.stomp"));

    let connected = client.stomp_connect("0,0").await;
    assert_eq!(connected.command, Command::Connected);
    assert_eq!(connected.get("version"), Some("1.2"));
    assert_eq!(connected.get("heart-beat"), Some("10000,10000"));
    assert!(connected.get("session").is_some());
    assert_eq!(connected.get("user-name"), None, "anonymous spectator");

    server
        .eventually("one session", |s| s.hub.stats().sessions == 1)
        .await;
    drop(client);
    server
        .eventually("session gone", |s| s.hub.stats().sessions == 0)
        .await;
}

#[tokio::test]
async fn older_subprotocol_and_version_are_negotiated() {
    let server = TestServer::start().await;
    let mut client = StompClient::open_with(&server.ws_url(""), "v11.stomp")
        .await
        .unwrap();
    assert_eq!(client.subprotocol.as_deref(), Some("v11.stomp"));
    client
        .send(&Frame::new(Command::Stomp).header("accept-version", "1.1"))
        .await;
    let connected = client.expect_frame().await;
    assert_eq!(connected.get("version"), Some("1.1"));
}

#[tokio::test]
async fn unsupported_version_is_an_error() {
    let server = TestServer::start().await;
    let mut client = StompClient::open(&server.ws_url("")).await.unwrap();
    client
        .send(&Frame::new(Command::Connect).header("accept-version", "3.0"))
        .await;
    let (frames, code) = client.drain_until_closed().await;
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].command, Command::Error);
    assert_eq!(code, Some(1002));
}

#[tokio::test]
async fn server_sends_heartbeats_when_negotiated() {
    let server = TestServer::start_with(|s| s.stomp.heartbeat = Duration::from_millis(50)).await;
    let mut client = StompClient::open(&server.ws_url("")).await.unwrap();
    // Client cannot send heart-beats (0) but wants one every 50 ms.
    let connected = client.stomp_connect("0,50").await;
    assert_eq!(connected.get("heart-beat"), Some("50,50"));
    let mut beats = 0;
    let started = Instant::now();
    while beats < 3 {
        match client.next(WAIT).await.expect("heart-beat arrives") {
            Incoming::Heartbeat => beats += 1,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn no_heartbeats_when_the_client_opts_out() {
    let server = TestServer::start_with(|s| s.stomp.heartbeat = Duration::from_millis(30)).await;
    let mut client = StompClient::open(&server.ws_url("")).await.unwrap();
    client.stomp_connect("0,0").await;
    assert!(
        client.next(QUIET).await.is_none(),
        "neither heart-beats nor a timeout"
    );
}

#[tokio::test]
async fn missed_client_heartbeats_close_the_session() {
    let server = TestServer::start_with(|s| s.stomp.heartbeat = Duration::from_millis(300)).await;
    let mut client = StompClient::open(&server.ws_url("")).await.unwrap();
    // The client promises a heart-beat every 300 ms, wants none back…
    client.stomp_connect("300,0").await;

    // …keeps its promise for a while: the session stays up well past the 2x (600 ms) deadline…
    for _ in 0..9 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        client.send_raw(b"\n".to_vec()).await;
    }
    client.sync().await;

    // …then goes silent.
    let started = Instant::now();
    let (frames, code) = client.drain_until_closed().await;
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].command, Command::Error);
    assert_eq!(frames[0].get("message"), Some("heart-beat timeout"));
    assert_eq!(code, Some(1008));
    assert!(started.elapsed() < Duration::from_secs(2));
    server
        .eventually("session gone", |s| s.hub.stats().sessions == 0)
        .await;
}

#[tokio::test]
async fn client_must_connect_within_the_window() {
    let server =
        TestServer::start_with(|s| s.stomp.connect_timeout = Duration::from_millis(100)).await;
    let mut client = StompClient::open(&server.ws_url("")).await.unwrap();
    let (frames, code) = client.drain_until_closed().await;
    assert_eq!(frames[0].command, Command::Error);
    assert_eq!(
        frames[0].get("message"),
        Some("CONNECT not received in time")
    );
    assert_eq!(code, Some(1008));
}

#[tokio::test]
async fn disconnect_with_receipt_is_acknowledged_then_closed() {
    let server = TestServer::start().await;
    let mut client = StompClient::connect(&server.ws_url("")).await;
    client
        .send(&Frame::new(Command::Disconnect).header("receipt", "bye"))
        .await;
    let (frames, code) = client.drain_until_closed().await;
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].command, Command::Receipt);
    assert_eq!(frames[0].get("receipt-id"), Some("bye"));
    assert_eq!(code, Some(1000));
}

// ---------------------------------------------------------------------------------------------
// Identity at the handshake
// ---------------------------------------------------------------------------------------------

/// Regression (security review, finding 9): the token used to travel in the URL
/// (`?access_token=`), where access logs, proxies and browser history keep it. It is now
/// refused there; the browser sends it in the STOMP CONNECT frame.
#[tokio::test]
async fn a_token_in_the_url_is_refused() {
    let server = TestServer::start().await;
    for query in [
        format!("access_token={}&gameId=game-A", server.token("alice")),
        "access_token=not-a-jwt".to_owned(),
        "access_token=".to_owned(),
    ] {
        let error = StompClient::open(&server.ws_url(&query))
            .await
            .err()
            .expect("upgrade refused");
        assert_eq!(handshake_status(&error), Some(400), "{query}");
    }
    assert_eq!(server.state.hub.stats().sessions, 0);
}

fn forged_token() -> String {
    let mut other = test_settings();
    other.auth.jwt_secret = Some(stellar_server::config::Secret::new(
        "a-completely-different-secret-0123456789abcdef",
    ));
    AppState::new(other)
        .unwrap()
        .jwt
        .mint("alice")
        .unwrap()
        .token
}

#[tokio::test]
async fn a_bad_connect_token_ends_the_session_and_is_never_downgraded_to_anonymous() {
    let server = TestServer::start().await;
    // Garbage, a token signed with another key, and a malformed Authorization header.
    for token in ["not-a-jwt".to_owned(), forged_token()] {
        let mut client = StompClient::open_as(&server.ws_url("gameId=game-A"), &token)
            .await
            .unwrap();
        let answer = client.stomp_connect("0,0").await;
        assert_eq!(answer.command, Command::Error, "{answer:?}");
        let (_, code) = client.drain_until_closed().await;
        assert_eq!(code, Some(1008));
    }
    for (name, value) in [
        ("Authorization", "Basic YWxpY2U6eA=="),
        ("Authorization", "Bearer "),
        ("passcode", "not-a-jwt"),
    ] {
        let mut client = StompClient::open(&server.ws_url("")).await.unwrap();
        client
            .send(
                &Frame::new(Command::Connect)
                    .header("accept-version", "1.2")
                    .header(name, value),
            )
            .await;
        assert_eq!(
            client.expect_frame().await.command,
            Command::Error,
            "{name}"
        );
        let (_, code) = client.drain_until_closed().await;
        assert_eq!(code, Some(1008), "{name}");
    }
    server
        .eventually("sessions released", |s| s.hub.stats().sessions == 0)
        .await;

    // The `Authorization` header of the HTTP upgrade (non-browser clients) is still checked
    // at the upgrade itself.
    let mut request = server.ws_url("").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", "Bearer not-a-jwt".parse().unwrap());
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", "v12.stomp".parse().unwrap());
    let error = tokio_tungstenite::connect_async(request)
        .await
        .err()
        .expect("upgrade refused");
    assert_eq!(handshake_status(&error), Some(401));
}

#[tokio::test]
async fn the_connect_frame_token_is_the_session_identity() {
    let server = TestServer::start().await;
    let token = server.token("alice");
    // `Authorization: Bearer` (the Angular client) …
    let mut client = StompClient::open_as(&server.ws_url("principal=mallory"), &token)
        .await
        .unwrap();
    assert_eq!(
        client.stomp_connect("0,0").await.get("user-name"),
        Some("alice"),
        "from the token, never from the query"
    );
    // … or `passcode` (plain STOMP clients).
    let mut plain = StompClient::open(&server.ws_url("")).await.unwrap();
    plain
        .send(
            &Frame::new(Command::Connect)
                .header("accept-version", "1.2")
                .header("login", "whoever")
                .header("passcode", token.as_str()),
        )
        .await;
    assert_eq!(plain.expect_frame().await.get("user-name"), Some("alice"));

    let mut forged = StompClient::open(&server.ws_url("principal=alice"))
        .await
        .unwrap();
    assert_eq!(
        forged.stomp_connect("0,0").await.get("user-name"),
        None,
        "an unverified principal= is ignored: anonymous spectator"
    );
}

#[tokio::test]
async fn expired_token_is_rejected_at_connect() {
    let mut settings = test_settings();
    settings.auth.ttl = Duration::from_secs(60);
    let clock = Arc::new(stellar_server::clock::ManualClock::at_unix_seconds(
        1_800_000_000,
    ));
    let state = AppState::builder(settings)
        .clock(clock.clone())
        .build()
        .unwrap();
    let server = TestServer::start_state(state).await;
    let token = server.token("alice");

    let mut ok = StompClient::open_as(&server.ws_url(""), &token)
        .await
        .unwrap();
    assert_eq!(
        ok.stomp_connect("0,0").await.get("user-name"),
        Some("alice")
    );

    clock.advance(Duration::from_secs(61));
    let mut late = StompClient::open_as(&server.ws_url(""), &token)
        .await
        .unwrap();
    let answer = late.stomp_connect("0,0").await;
    assert_eq!(answer.command, Command::Error);
    assert_eq!(answer.get("message"), Some("the access token has expired"));
}

/// Regression (security review, finding 4): a client that negotiated no heart-beats
/// (`heart-beat:0,0`) used to be able to hold its session for ever without reading or
/// writing. Every session now has a read deadline; the server's pings let a live client
/// stay.
#[tokio::test]
async fn a_silent_session_without_heartbeats_is_closed_at_the_idle_timeout() {
    let server =
        TestServer::start_with(|s| s.stomp.idle_timeout = Duration::from_millis(300)).await;

    // A peer that holds the socket without servicing it (it never reads, so it never
    // answers a ping) …
    let _stuck = StompClient::connect(&server.ws_url("")).await;
    // … and a live one, which answers the server's WebSocket pings while it is being read.
    let mut live = StompClient::connect(&server.ws_url("")).await;
    let until = tokio::time::Instant::now() + Duration::from_millis(1200);
    while tokio::time::Instant::now() < until {
        assert!(
            live.next_frame(Duration::from_millis(50)).await.is_none(),
            "nothing but pings"
        );
    }
    // Well past the idle timeout: the live session is still there, the stuck one is gone.
    live.sync().await;
    assert_eq!(server.state.hub.stats().sessions, 1);
}

/// Regression (security review, finding 4): one client could take every live-stream slot.
#[tokio::test]
async fn sessions_are_capped_per_address_per_principal_and_in_the_anonymous_pool() {
    // Per address (every test client is 127.0.0.1): refused at the upgrade with 429.
    let server = TestServer::start_with(|s| s.stomp.max_sessions_per_ip = 2).await;
    let _a = StompClient::connect(&server.ws_url("")).await;
    let _b = StompClient::connect(&server.ws_url("")).await;
    let error = StompClient::open(&server.ws_url(""))
        .await
        .err()
        .expect("upgrade refused");
    assert_eq!(handshake_status(&error), Some(429));
    drop(_a);
    server
        .eventually("slot released", |s| s.hub.stats().sessions == 1)
        .await;
    StompClient::connect(&server.ws_url("")).await;

    // Per principal, and a separate smaller anonymous pool: refused at CONNECT.
    let server = TestServer::start_with(|s| {
        s.stomp.max_sessions_per_principal = 1;
        s.stomp.max_anonymous_sessions = 1;
    })
    .await;
    let alice = server.token("alice");
    let _first = StompClient::connect_as(&server.ws_url(""), &alice).await;
    let mut second = StompClient::open_as(&server.ws_url(""), &alice)
        .await
        .unwrap();
    assert_eq!(second.stomp_connect("0,0").await.command, Command::Error);
    let (_, code) = second.drain_until_closed().await;
    assert_eq!(code, Some(1013));

    let _spectator = StompClient::connect(&server.ws_url("")).await;
    let mut crowd = StompClient::open(&server.ws_url("")).await.unwrap();
    assert_eq!(crowd.stomp_connect("0,0").await.command, Command::Error);
    // A full anonymous pool never blocks a signed-in player.
    StompClient::connect_as(&server.ws_url(""), &server.token("bob")).await;
}

#[tokio::test]
async fn invalid_game_id_is_a_400() {
    let server = TestServer::start().await;
    let error = StompClient::open(&server.ws_url("gameId=..%2F..%2Fetc"))
        .await
        .err()
        .expect("upgrade refused");
    assert_eq!(handshake_status(&error), Some(400));
}

#[tokio::test]
async fn session_capacity_is_enforced_at_the_upgrade() {
    let server = TestServer::start_with(|s| s.stomp.max_sessions = 2).await;
    let _a = StompClient::connect(&server.ws_url("")).await;
    let b = StompClient::connect(&server.ws_url("")).await;
    let error = StompClient::open(&server.ws_url(""))
        .await
        .err()
        .expect("refused");
    assert_eq!(handshake_status(&error), Some(503));
    drop(b);
    server
        .eventually("slot freed", |s| s.hub.stats().sessions == 1)
        .await;
    let _c = StompClient::connect(&server.ws_url("")).await;
}

// ---------------------------------------------------------------------------------------------
// Public topics
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn public_topic_fans_out_to_every_subscriber() {
    let server = TestServer::start().await;
    let ticks = topics::ticks(GAME);
    let mut a = StompClient::connect(&server.ws_url("gameId=game-A")).await;
    let mut b = StompClient::connect(&server.ws_url("")).await;
    let mut c = StompClient::connect(&server.ws_url("gameId=game-A")).await;
    a.subscribe_ok("sub-a", &ticks).await;
    b.subscribe_ok("sub-b", &ticks).await;
    c.subscribe_ok("sub-c", &topics::ticks("game-B")).await;

    let body = r#"{"tick":7,"status":"RESOLVED","startedAt":1}"#;
    let outcome = server.state.hub.publish(&ticks, json(body));
    assert_eq!((outcome.delivered, outcome.dropped), (2, 0));

    for (client, id) in [(&mut a, "sub-a"), (&mut b, "sub-b")] {
        let message = client.expect_frame().await;
        assert_eq!(message.command, Command::Message);
        assert_eq!(message.get("subscription"), Some(id));
        assert_eq!(message.get("destination"), Some(ticks.as_str()));
        assert_eq!(message.get("content-type"), Some("application/json"));
        assert!(message.get("message-id").is_some());
        assert_eq!(&message.body[..], body.as_bytes());
    }
    c.expect_silence().await;

    // UNSUBSCRIBE stops delivery.
    a.send(
        &Frame::new(Command::Unsubscribe)
            .header("id", "sub-a")
            .header("receipt", "u1"),
    )
    .await;
    assert_eq!(a.expect_frame().await.command, Command::Receipt);
    assert_eq!(server.state.hub.publish(&ticks, json("{}")).delivered, 1);
    a.expect_silence().await;
    assert_eq!(b.expect_frame().await.command, Command::Message);

    // Topic entries are garbage-collected when the last subscriber leaves.
    drop((a, b, c));
    server
        .eventually("all routes gone", |s| {
            let stats = s.hub.stats();
            stats.sessions == 0 && stats.subscriptions == 0 && stats.topics == 0
        })
        .await;
}

#[tokio::test]
async fn messages_keep_their_order() {
    let server = TestServer::start().await;
    let events = topics::events(GAME);
    let mut client = StompClient::connect(&server.ws_url("")).await;
    client.subscribe_ok("e", &events).await;
    for i in 0..100 {
        let outcome = server.state.hub.publish_with(
            &events,
            json(&format!(r#"{{"tick":{i}}}"#)),
            Delivery::Reliable,
        );
        assert_eq!(outcome.delivered, 1);
    }
    for i in 0..100 {
        let message = client.expect_frame().await;
        assert_eq!(&message.body[..], format!(r#"{{"tick":{i}}}"#).as_bytes());
    }
}

#[tokio::test]
async fn unknown_destinations_are_denied_by_default() {
    let server = TestServer::start().await;
    let mut client = StompClient::connect(&server.ws_url("gameId=game-A")).await;
    for destination in [
        "/topic/games/game-A/secrets",
        "/topic/admin",
        "/queue/faction/faction-1/view",
        "/app/games/game-A/spectate",
        "/user/queue/other",
    ] {
        client.subscribe_denied("x", destination).await;
    }
    assert_eq!(server.state.hub.stats().subscriptions, 0);
}

// ---------------------------------------------------------------------------------------------
// Owner-only WorldView queue — the security crux
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn owner_view_reaches_only_the_verified_owner() {
    let server = TestServer::start().await;
    server
        .state
        .ownership
        .bind("alice", GAME, "faction-1")
        .unwrap();
    server
        .state
        .ownership
        .bind("bob", GAME, "faction-2")
        .unwrap();
    let view = topics::faction_view_subscription("faction-1");
    let events = topics::events(GAME);
    let alice_token = server.token("alice");
    let bob_token = server.token("bob");

    // The owner, in the right game.
    let mut alice =
        StompClient::connect_as(&server.ws_url(&format!("gameId={GAME}")), &alice_token).await;
    alice.subscribe_ok("view", &view).await;

    // A different authenticated player in the same game.
    let mut bob =
        StompClient::connect_as(&server.ws_url(&format!("gameId={GAME}")), &bob_token).await;
    bob.subscribe_denied("view", &view).await;

    // An anonymous spectator.
    let mut anonymous = StompClient::connect(&server.ws_url(&format!("gameId={GAME}"))).await;
    anonymous.subscribe_denied("view", &view).await;

    // An anonymous session claiming to be alice through the legacy query parameter.
    let mut forged =
        StompClient::connect(&server.ws_url(&format!("principal=alice&gameId={GAME}"))).await;
    forged.subscribe_denied("view", &view).await;

    // Alice herself, but with a session pinned to another game (or to none).
    let mut cross_game =
        StompClient::connect_as(&server.ws_url("gameId=game-B"), &alice_token).await;
    cross_game.subscribe_denied("view", &view).await;
    let mut no_game = StompClient::connect_as(&server.ws_url(""), &alice_token).await;
    no_game.subscribe_denied("view", &view).await;

    // A faction nobody owns.
    alice
        .subscribe_denied("unowned", &topics::faction_view_subscription("faction-9"))
        .await;

    // Everyone may still watch the public record.
    let mut others = [
        &mut bob,
        &mut anonymous,
        &mut forged,
        &mut cross_game,
        &mut no_game,
    ];
    for client in &mut others {
        client.subscribe_ok("events", &events).await;
    }
    assert_eq!(
        server.state.hub.stats().subscriptions,
        1 + others.len() as u64
    );

    // Publish alice's private view: exactly one delivery, to alice.
    let secret = r#"{"factionId":"faction-1","treasury":1234}"#;
    let outcome = server.state.hub.publish_to_user(
        "alice",
        &topics::faction_view_user_destination("faction-1"),
        json(secret),
    );
    assert_eq!((outcome.delivered, outcome.dropped), (1, 0));
    let message = alice.expect_frame().await;
    assert_eq!(message.command, Command::Message);
    assert_eq!(message.get("subscription"), Some("view"));
    assert_eq!(message.get("destination"), Some(view.as_str()));
    assert_eq!(&message.body[..], secret.as_bytes());

    // Nobody can obtain it through any public publish path either.
    assert_eq!(server.state.hub.publish(&view, json("{}")).delivered, 0);

    // A public event then proves the others are alive and received *only* that.
    assert_eq!(
        server
            .state
            .hub
            .publish(&events, json(r#"{"type":"WarDeclared"}"#))
            .delivered,
        others.len()
    );
    for client in &mut others {
        let message = client.expect_frame().await;
        assert_eq!(message.get("destination"), Some(events.as_str()));
        assert_eq!(&message.body[..], br#"{"type":"WarDeclared"}"#);
        client.expect_silence().await;
    }
    alice.expect_silence().await;
}

#[tokio::test]
async fn denied_subscribe_without_receipt_is_dropped_silently() {
    let server = TestServer::start().await;
    server
        .state
        .ownership
        .bind("alice", GAME, "faction-1")
        .unwrap();
    let token = server.token("bob");
    let mut bob = StompClient::connect_as(&server.ws_url(&format!("gameId={GAME}")), &token).await;
    bob.send(&Frame::new(Command::Subscribe).header("id", "view").header(
        "destination",
        topics::faction_view_subscription("faction-1"),
    ))
    .await;
    // No ERROR, no close: the next round-trip is answered normally…
    bob.sync().await;
    // …and no subscription exists.
    assert_eq!(server.state.hub.stats().subscriptions, 0);
    let outcome = server.state.hub.publish_to_user(
        "alice",
        &topics::faction_view_user_destination("faction-1"),
        json("{}"),
    );
    assert_eq!(outcome.delivered, 0);
    bob.expect_silence().await;
}

#[tokio::test]
async fn ownership_is_checked_at_subscribe_time_and_scoped_per_game() {
    let server = TestServer::start().await;
    // alice owns faction-1 in game-B only.
    server
        .state
        .ownership
        .bind("alice", "game-B", "faction-1")
        .unwrap();
    let token = server.token("alice");
    let view = topics::faction_view_subscription("faction-1");

    let mut in_a = StompClient::connect_as(&server.ws_url(&format!("gameId={GAME}")), &token).await;
    in_a.subscribe_denied("view", &view).await;

    let mut in_b = StompClient::connect_as(&server.ws_url("gameId=game-B"), &token).await;
    in_b.subscribe_ok("view", &view).await;

    // Both of alice's sessions share the principal, but only the admitted one has a route.
    let outcome = server.state.hub.publish_to_user(
        "alice",
        &topics::faction_view_user_destination("faction-1"),
        json("{}"),
    );
    assert_eq!(outcome.delivered, 1);
    assert_eq!(in_b.expect_frame().await.command, Command::Message);
    in_a.expect_silence().await;
}

// ---------------------------------------------------------------------------------------------
// Protocol violations and limits
// ---------------------------------------------------------------------------------------------

async fn expect_error_and_close(client: &mut StompClient, code: u16) -> Frame {
    let (mut frames, close) = client.drain_until_closed().await;
    let error = frames.pop().expect("an ERROR frame before the close");
    assert_eq!(error.command, Command::Error, "{error:?}");
    assert_eq!(close, Some(code));
    error
}

#[tokio::test]
async fn frames_before_connect_are_a_protocol_error() {
    let server = TestServer::start().await;
    let mut client = StompClient::open(&server.ws_url("")).await.unwrap();
    client
        .send(
            &Frame::new(Command::Subscribe)
                .header("id", "x")
                .header("destination", topics::ticks(GAME)),
        )
        .await;
    expect_error_and_close(&mut client, 1002).await;
    assert_eq!(server.state.hub.stats().subscriptions, 0);
}

#[tokio::test]
async fn garbage_and_malformed_frames_are_a_protocol_error() {
    let server = TestServer::start().await;
    let payloads: [&[u8]; 5] = [
        b"HELLO\n\n\0",
        b"SUBSCRIBE\nid:1\n\n\0",
        b"SUBSCRIBE\nno-colon\n\n\0",
        b"SEND\ndestination:/app/x\n\nunterminated",
        b"MESSAGE\ndestination:/topic/x\n\n\0",
    ];
    for payload in payloads {
        let mut client = StompClient::connect(&server.ws_url("")).await;
        client.send_raw(payload.to_vec()).await;
        expect_error_and_close(&mut client, 1002).await;
    }
    server
        .eventually("sessions gone", |s| s.hub.stats().sessions == 0)
        .await;
}

#[tokio::test]
async fn second_connect_and_duplicate_subscription_ids_are_protocol_errors() {
    let server = TestServer::start().await;
    let mut client = StompClient::connect(&server.ws_url("")).await;
    client
        .send(&Frame::new(Command::Connect).header("accept-version", "1.2"))
        .await;
    expect_error_and_close(&mut client, 1002).await;

    let mut client = StompClient::connect(&server.ws_url("")).await;
    client.subscribe_ok("same", &topics::ticks(GAME)).await;
    client
        .send(
            &Frame::new(Command::Subscribe)
                .header("id", "same")
                .header("destination", topics::events(GAME)),
        )
        .await;
    expect_error_and_close(&mut client, 1002).await;
}

#[tokio::test]
async fn subscription_cap_is_enforced() {
    let server = TestServer::start_with(|s| s.stomp.max_subscriptions = 2).await;
    let mut client = StompClient::connect(&server.ws_url("")).await;
    client.subscribe_ok("1", &topics::ticks(GAME)).await;
    client.subscribe_ok("2", &topics::events(GAME)).await;
    client
        .send(
            &Frame::new(Command::Subscribe)
                .header("id", "3")
                .header("destination", topics::overlay(GAME)),
        )
        .await;
    let error = expect_error_and_close(&mut client, 1008).await;
    assert_eq!(error.get("message"), Some("subscription limit reached"));
    server
        .eventually("routes released", |s| s.hub.stats().subscriptions == 0)
        .await;
}

#[tokio::test]
async fn inbound_rate_limit_is_enforced() {
    let server = TestServer::start_with(|s| {
        s.stomp.inbound_burst = 5;
        s.stomp.inbound_frames_per_second = 1;
    })
    .await;
    let mut client = StompClient::connect(&server.ws_url("")).await;
    for _ in 0..20 {
        client
            .send(&Frame::new(Command::Ack).header("id", "1"))
            .await;
    }
    let error = expect_error_and_close(&mut client, 1008).await;
    assert_eq!(error.get("message"), Some("inbound rate limit exceeded"));
}

#[tokio::test]
async fn oversized_inbound_frames_end_the_session() {
    let server = TestServer::start_with(|s| s.stomp.max_frame_bytes = 2048).await;
    let mut client = StompClient::connect(&server.ws_url("")).await;
    let big = Frame::new(Command::Send)
        .header("destination", "/app/games/g/spectate")
        .body(vec![b'x'; 8192]);
    client.send(&big).await;
    let (_frames, _code) = client.drain_until_closed().await;
    server
        .eventually("session gone", |s| s.hub.stats().sessions == 0)
        .await;
}

// ---------------------------------------------------------------------------------------------
// SEND seam
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct RecordingHandler {
    seen: Mutex<Vec<(SessionInfo, String, Vec<u8>)>>,
    disconnected: AtomicUsize,
}

#[async_trait]
impl AppMessageHandler for RecordingHandler {
    async fn handle(
        &self,
        session: &SessionInfo,
        destination: &str,
        body: Bytes,
    ) -> Result<(), AppMessageError> {
        if body.is_empty() {
            return Err(AppMessageError("empty body".to_owned()));
        }
        self.seen
            .lock()
            .unwrap()
            .push((session.clone(), destination.to_owned(), body.to_vec()));
        Ok(())
    }

    fn on_disconnect(&self, _session: &SessionInfo) {
        self.disconnected.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn send_frames_reach_the_app_handler_and_never_the_broker() {
    let handler = Arc::new(RecordingHandler::default());
    let state = AppState::builder(test_settings())
        .app_messages(handler.clone())
        .build()
        .unwrap();
    let server = TestServer::start_state(state).await;
    let token = server.token("alice");
    let mut client =
        StompClient::connect_as(&server.ws_url(&format!("gameId={GAME}")), &token).await;
    let mut watcher = StompClient::connect(&server.ws_url("")).await;
    watcher.subscribe_ok("t", &topics::ticks(GAME)).await;

    // An application message is handed to the handler with the pinned session identity.
    let bbox = r#"{"minX":-1,"minY":-1,"maxX":1,"maxY":1}"#;
    client
        .send(
            &Frame::new(Command::Send)
                .header("destination", topics::spectate_destination(GAME))
                .header("receipt", "s1")
                .body(bbox),
        )
        .await;
    let receipt = client.expect_frame().await;
    assert_eq!(
        (receipt.command, receipt.get("receipt-id")),
        (Command::Receipt, Some("s1"))
    );
    {
        let seen = handler.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0.principal.as_deref(), Some("alice"));
        assert_eq!(seen[0].0.game_id.as_deref(), Some(GAME));
        assert_eq!(seen[0].1, "/app/games/game-A/spectate");
        assert_eq!(seen[0].2, bbox.as_bytes());
    }

    // A handler rejection is reported only because a receipt was requested; session stays up.
    client
        .send(
            &Frame::new(Command::Send)
                .header("destination", topics::spectate_destination(GAME))
                .header("receipt", "s2"),
        )
        .await;
    let error = client.expect_frame().await;
    assert_eq!(
        (error.command, error.get("receipt-id")),
        (Command::Error, Some("s2"))
    );

    // A client can never publish to a broker destination.
    client
        .send(
            &Frame::new(Command::Send)
                .header("destination", topics::ticks(GAME))
                .header("receipt", "s3")
                .body(r#"{"tick":999999}"#),
        )
        .await;
    let error = client.expect_frame().await;
    assert_eq!(
        (error.command, error.get("receipt-id")),
        (Command::Error, Some("s3"))
    );
    assert_eq!(error.get("message"), Some("destination is not writable"));
    client.sync().await;
    watcher.expect_silence().await;
    assert_eq!(handler.seen.lock().unwrap().len(), 1);

    drop(client);
    drop(watcher);
    let deadline = Instant::now() + WAIT;
    while handler.disconnected.load(Ordering::SeqCst) < 2 {
        assert!(
            Instant::now() < deadline,
            "on_disconnect is called for every session"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Slow consumers and shutdown
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn slow_consumer_is_dropped_then_kicked_without_blocking_the_publisher() {
    let server = TestServer::start_with(|s| {
        s.stomp.session_queue_capacity = 4;
        s.stomp.max_consecutive_drops = 8;
        s.stomp.write_timeout = Duration::from_secs(30);
    })
    .await;
    let overlay = topics::overlay(GAME);

    // The slow client subscribes and then never reads again.
    let mut slow = StompClient::connect(&server.ws_url("")).await;
    slow.subscribe_ok("slow", &overlay).await;

    // The healthy client reads everything.
    let mut fast = StompClient::connect(&server.ws_url("")).await;
    fast.subscribe_ok("fast", &overlay).await;

    let payload = json(&format!(r#"{{"pad":"{}"}}"#, "x".repeat(64 * 1024)));
    let mut published = 0_u32;
    let mut slowest_publish = Duration::ZERO;
    while server.state.hub.stats().sessions_kicked == 0 {
        assert!(published < 20_000, "the slow consumer was never kicked");
        let started = Instant::now();
        let outcome = server.state.hub.publish(&overlay, payload.clone());
        slowest_publish = slowest_publish.max(started.elapsed());
        published += 1;
        assert!(
            outcome.delivered >= 1,
            "the healthy subscriber always gets its copy"
        );
        // Pace on the healthy reader so only the stalled one falls behind.
        let message = fast.expect_frame().await;
        assert_eq!(message.body.len(), payload.len());
    }

    let stats = server.state.hub.stats();
    assert_eq!(stats.sessions_kicked, 1);
    assert!(
        stats.messages_dropped >= 8,
        "messages were dropped before the kick: {stats:?}"
    );
    assert!(
        slowest_publish < Duration::from_millis(250),
        "publish must never wait for a subscriber (slowest: {slowest_publish:?})"
    );

    // The stalled session is removed; the healthy one is untouched and still served.
    server
        .eventually("slow session removed", |s| {
            s.hub.stats().sessions == 1 && s.hub.subscriber_count(&topics::overlay(GAME)) == 1
        })
        .await;
    assert_eq!(
        server
            .state
            .hub
            .publish(&overlay, json(r#"{"asOfTick":1}"#))
            .delivered,
        1
    );
    assert_eq!(&fast.expect_frame().await.body[..], br#"{"asOfTick":1}"#);
    drop(slow);
}

#[tokio::test]
async fn reliable_publish_disconnects_a_subscriber_that_would_miss_it() {
    let server = TestServer::start_with(|s| {
        s.stomp.session_queue_capacity = 2;
        s.stomp.max_consecutive_drops = 1_000_000;
        s.stomp.write_timeout = Duration::from_secs(30);
    })
    .await;
    let events = topics::events(GAME);
    let mut slow = StompClient::connect(&server.ws_url("")).await;
    slow.subscribe_ok("e", &events).await;

    let payload = json(&format!(r#"{{"pad":"{}"}}"#, "x".repeat(256 * 1024)));
    let mut published = 0;
    while server.state.hub.stats().sessions_kicked == 0 {
        assert!(published < 5_000, "never kicked");
        server
            .state
            .hub
            .publish_with(&events, payload.clone(), Delivery::Reliable);
        published += 1;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(
        server.state.hub.stats().messages_dropped,
        1,
        "kicked on the very first miss"
    );
    server
        .eventually("session removed", |s| s.hub.stats().sessions == 0)
        .await;
    drop(slow);
}

#[tokio::test]
async fn graceful_shutdown_notifies_sessions_and_drains() {
    let server = TestServer::start().await;
    let mut a = StompClient::connect(&server.ws_url("")).await;
    let mut b = StompClient::open(&server.ws_url("")).await.unwrap(); // not even CONNECTed yet
    a.subscribe_ok("t", &topics::ticks(GAME)).await;
    let addr = server.addr;
    let hub = server.state.hub.clone();

    let started = Instant::now();
    server.shutdown().await.expect("clean shutdown");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "drain does not wait for the grace period"
    );

    for client in [&mut a, &mut b] {
        let (frames, code) = client.drain_until_closed().await;
        let error = frames.last().expect("an ERROR frame");
        assert_eq!(error.command, Command::Error);
        assert_eq!(error.get("message"), Some("server shutting down"));
        assert_eq!(code, Some(1001));
    }
    let stats = hub.stats();
    assert_eq!(
        (stats.sessions, stats.subscriptions, stats.topics),
        (0, 0, 0)
    );
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "the listener is closed"
    );
}
