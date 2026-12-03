//! Router-level HTTP tests: auth, health, metrics, problem+json errors, middleware.

mod common;

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use axum::{
    Router,
    body::Body,
    extract::State,
    routing::{get, post},
};
use common::test_settings;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::{Value, json};
use stellar_server::{
    ApiError, AppState, Settings,
    auth::{MaybePrincipal, RequirePrincipal},
    clock::ManualClock,
    config::Secret,
    extract::{ApiJson, ApiPath, ApiQuery},
    health::ReadinessCheck,
    http::{build_router, build_router_with},
};
use tower::ServiceExt;

const NOW: u64 = 1_800_000_000;
const METRICS_TOKEN: &str = "metrics-token-0123456789abcdef";

fn with_metrics_token(settings: &mut Settings) {
    settings.metrics.token = Some(Secret::new(METRICS_TOKEN));
}

/// A request as it arrives over a real connection from `peer` (the per-client edge only
/// accounts requests that have a peer address).
fn from_peer(peer: [u8; 4], request: http::request::Builder) -> Request<Body> {
    let mut request = request.body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            peer, 40_000,
        ))));
    request
}

struct App {
    router: Router,
    state: AppState,
    clock: Arc<ManualClock>,
}

fn app_with(customize: impl FnOnce(&mut Settings), extra: Router<AppState>) -> App {
    let mut settings = test_settings();
    customize(&mut settings);
    let clock = Arc::new(ManualClock::at_unix_seconds(NOW));
    let state = AppState::builder(settings)
        .clock(clock.clone())
        .build()
        .unwrap();
    App {
        router: build_router_with(state.clone(), extra),
        state,
        clock,
    }
}

fn app() -> App {
    app_with(|_| {}, Router::new())
}

struct Reply {
    status: StatusCode,
    headers: http::HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "body is not JSON ({e}): {:?}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// Asserts an RFC 9457 problem document and returns it.
    fn problem(&self, status: StatusCode) -> Value {
        assert_eq!(
            self.status,
            status,
            "{:?}",
            String::from_utf8_lossy(&self.body)
        );
        assert_eq!(
            self.header("content-type"),
            Some("application/problem+json")
        );
        let body = self.json();
        assert_eq!(body["type"], "about:blank");
        assert_eq!(body["status"], status.as_u16());
        assert_eq!(body["title"], status.canonical_reason().unwrap());
        assert!(body["detail"].is_string());
        body
    }
}

impl App {
    async fn send(&self, request: Request<Body>) -> Reply {
        let response: Response<_> = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.unwrap().to_bytes().to_vec(),
        }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send(Request::get(path).body(Body::empty()).unwrap())
            .await
    }

    async fn get_bearer(&self, path: &str, token: &str) -> Reply {
        self.send(
            Request::get(path)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    async fn post_json(&self, path: &str, body: &str) -> Reply {
        self.send(
            Request::post(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
    }

    async fn login(&self, username: &str) -> Reply {
        self.post_json(
            "/api/auth/login",
            &json!({ "username": username }).to_string(),
        )
        .await
    }
}

// ---------------------------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn login_mints_a_token_that_me_accepts() {
    let app = app();
    let reply = app.login("alice").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let body = reply.json();
    assert_eq!(body["username"], "alice");
    assert_eq!(body["tokenType"], "Bearer");
    assert_eq!(
        body["expiresAt"], "2027-01-15T20:00:00Z",
        "now + 12h, ISO-8601 UTC"
    );
    let token = body["token"].as_str().unwrap();
    assert_eq!(token.split('.').count(), 3);
    assert_eq!(
        body.as_object().unwrap().len(),
        4,
        "exactly token/username/expiresAt/tokenType"
    );

    let claims = app.state.jwt.verify(token).unwrap();
    assert_eq!(
        (claims.sub.as_str(), claims.iat, claims.exp),
        ("alice", NOW, NOW + 12 * 3600)
    );
    assert_eq!(claims.iss, "stellar-compact-dev");

    let me = app.get_bearer("/api/auth/me", token).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.json(), json!({ "username": "alice" }));
}

#[tokio::test]
async fn login_trims_and_validates_the_username() {
    let app = app();
    assert_eq!(
        app.login("  bob_1.2-x  ").await.json()["username"],
        "bob_1.2-x"
    );
    for bad in ["", "   ", "a b", "é", "a/b", "<script>", &"x".repeat(33)] {
        let reply = app.login(bad).await;
        let problem = reply.problem(StatusCode::BAD_REQUEST);
        assert!(
            problem["detail"]
                .as_str()
                .unwrap()
                .contains("username must match"),
            "{bad:?}"
        );
        assert_eq!(problem["instance"], "/api/auth/login");
    }
}

#[tokio::test]
async fn malformed_login_bodies_are_problem_json_400() {
    let app = app();
    for body in ["", "{", "[]", "\"alice\"", r#"{"username":5}"#] {
        app.post_json("/api/auth/login", body)
            .await
            .problem(StatusCode::BAD_REQUEST);
    }
    // Valid JSON without a username, and a missing content type.
    app.post_json("/api/auth/login", "{}")
        .await
        .problem(StatusCode::BAD_REQUEST);
    let no_content_type = app
        .send(
            Request::post("/api/auth/login")
                .body(Body::from(r#"{"username":"alice"}"#))
                .unwrap(),
        )
        .await;
    no_content_type.problem(StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn login_is_absent_when_dev_login_is_off() {
    let app = app_with(
        |s| {
            s.auth.dev_login = false;
            s.auth.jwt_secret = Some(Secret::new("prod-secret-prod-secret-prod-secret-0123"));
        },
        Router::new(),
    );
    app.login("alice").await.problem(StatusCode::NOT_FOUND);
    // Tokens from the real issuer path still work.
    let token = app.state.jwt.mint("alice").unwrap().token;
    assert_eq!(
        app.get_bearer("/api/auth/me", &token).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn me_requires_a_valid_unexpired_bearer_token() {
    let app = app();
    let missing = app.get("/api/auth/me").await;
    missing.problem(StatusCode::UNAUTHORIZED);
    assert_eq!(missing.header("www-authenticate"), Some("Bearer"));

    app.get_bearer("/api/auth/me", "garbage")
        .await
        .problem(StatusCode::UNAUTHORIZED);

    let basic = app
        .send(
            Request::get("/api/auth/me")
                .header(header::AUTHORIZATION, "Basic YWxpY2U6eA==")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    basic.problem(StatusCode::UNAUTHORIZED);

    let token = app.login("alice").await.json()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        app.get_bearer("/api/auth/me", &token).await.status,
        StatusCode::OK
    );
    app.clock.advance(Duration::from_secs(12 * 3600));
    let expired = app.get_bearer("/api/auth/me", &token).await;
    let problem = expired.problem(StatusCode::UNAUTHORIZED);
    assert!(problem["detail"].as_str().unwrap().contains("expired"));

    // The unverified dev stand-in header is not an authenticated identity for `me`.
    let stand_in = app
        .send(
            Request::get("/api/auth/me")
                .header("X-Owner-Token", "alice")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    stand_in.problem(StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------------------------------------
// Extension seam: extra routes, principal extractors, typed extractors
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct Paging {
    limit: u32,
}

#[derive(Deserialize)]
struct Echo {
    value: String,
}

fn extra_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/whoami",
            get(|MaybePrincipal(p): MaybePrincipal| async move {
                ApiJson(json!({ "principal": p.map(|p| p.name) }))
            }),
        )
        .route(
            "/private",
            get(|RequirePrincipal(p): RequirePrincipal| async move { ApiJson(json!({ "principal": p.name })) }),
        )
        .route(
            "/items/{id}",
            get(|ApiPath(id): ApiPath<u32>, ApiQuery(q): ApiQuery<Paging>| async move {
                ApiJson(json!({ "id": id, "limit": q.limit }))
            }),
        )
        .route(
            "/echo",
            post(|ApiJson(body): ApiJson<Echo>| async move { ApiJson(json!({ "value": body.value })) }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                "late"
            }),
        )
        .route(
            "/boom",
            get(|| async { Err::<(), _>(ApiError::internal("connection string postgres://u:hunter2@db")) }),
        )
        .route(
            "/conflict",
            get(|State(_): State<AppState>| async { Err::<(), _>(ApiError::conflict("already started")) }),
        )
        .route(
            "/cached",
            get(|| async { ([(header::CACHE_CONTROL, "public, max-age=60")], "cached") }),
        )
}

#[tokio::test]
async fn principal_extractors_follow_the_documented_precedence() {
    let app = app_with(|_| {}, extra_routes());
    assert_eq!(
        app.get("/api/whoami").await.json(),
        json!({ "principal": null })
    );
    app.get("/api/private")
        .await
        .problem(StatusCode::UNAUTHORIZED);

    let with_header = |path: &str, token: Option<&str>, owner: Option<&str>| {
        let mut request = Request::get(path);
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(owner) = owner {
            request = request.header("X-Owner-Token", owner);
        }
        request.body(Body::empty()).unwrap()
    };

    // Dev stand-in header alone.
    let reply = app
        .send(with_header("/api/private", None, Some("carol")))
        .await;
    assert_eq!(reply.json(), json!({ "principal": "carol" }));

    // A verified bearer wins over the stand-in.
    let token = app.state.jwt.mint("alice").unwrap().token;
    let reply = app
        .send(with_header("/api/whoami", Some(&token), Some("carol")))
        .await;
    assert_eq!(reply.json(), json!({ "principal": "alice" }));

    // An invalid bearer is a 401 — never a silent downgrade to the stand-in or to anonymous.
    app.send(with_header("/api/whoami", Some("bad"), Some("carol")))
        .await
        .problem(StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn owner_token_stand_in_is_ignored_outside_dev_mode() {
    let app = app_with(
        |s| {
            s.auth.dev_login = false;
            s.auth.jwt_secret = Some(Secret::new("prod-secret-prod-secret-prod-secret-0123"));
        },
        extra_routes(),
    );
    let request = || {
        Request::get("/api/private")
            .header("X-Owner-Token", "carol")
            .body(Body::empty())
            .unwrap()
    };
    app.send(request()).await.problem(StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn extractor_rejections_are_problem_json_400() {
    let app = app_with(|_| {}, extra_routes());
    assert_eq!(
        app.get("/api/items/7?limit=5").await.json(),
        json!({ "id": 7, "limit": 5 })
    );
    app.get("/api/items/not-a-number?limit=5")
        .await
        .problem(StatusCode::BAD_REQUEST);
    app.get("/api/items/7")
        .await
        .problem(StatusCode::BAD_REQUEST);
    app.get("/api/items/7?limit=many")
        .await
        .problem(StatusCode::BAD_REQUEST);
    app.post_json("/api/echo", r#"{"value":1}"#)
        .await
        .problem(StatusCode::BAD_REQUEST);
    assert_eq!(
        app.post_json("/api/echo", r#"{"value":"hi"}"#).await.json(),
        json!({ "value": "hi" })
    );
}

#[tokio::test]
async fn errors_are_problem_json_and_internal_causes_do_not_leak() {
    let app = app_with(|_| {}, extra_routes());

    let boom = app.get("/api/boom").await;
    let problem = boom.problem(StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!String::from_utf8_lossy(&boom.body).contains("hunter2"));
    assert_eq!(problem["detail"], "an internal error occurred");
    assert_eq!(problem["instance"], "/api/boom");

    let conflict = app.get("/api/conflict").await.problem(StatusCode::CONFLICT);
    assert_eq!(conflict["detail"], "already started");

    let unknown_api = app
        .get("/api/no/such/thing")
        .await
        .problem(StatusCode::NOT_FOUND);
    assert_eq!(unknown_api["instance"], "/api/no/such/thing");
    app.get("/nowhere").await.problem(StatusCode::NOT_FOUND);

    let wrong_method = app
        .send(
            Request::delete("/api/auth/login")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    wrong_method.problem(StatusCode::METHOD_NOT_ALLOWED);
    let wrong_method = app
        .send(Request::post("/healthz").body(Body::empty()).unwrap())
        .await;
    wrong_method.problem(StatusCode::METHOD_NOT_ALLOWED);

    // /ws without an upgrade is a 400, not a hang.
    app.get("/ws").await.problem(StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn request_timeout_and_body_limit() {
    let app = app_with(
        |s| {
            s.server.request_timeout = Duration::from_millis(50);
            s.server.max_body_bytes = 64;
        },
        extra_routes(),
    );
    app.get("/api/slow")
        .await
        .problem(StatusCode::REQUEST_TIMEOUT);

    let big = format!(r#"{{"value":"{}"}}"#, "x".repeat(200));
    // Declared length over the limit…
    let declared = app
        .send(
            Request::post("/api/echo")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, big.len())
                .body(Body::from(big.clone()))
                .unwrap(),
        )
        .await;
    declared.problem(StatusCode::PAYLOAD_TOO_LARGE);
    // …and a streamed body that only reveals its size while being read.
    let chunks: Vec<Result<Vec<u8>, std::io::Error>> =
        big.as_bytes().chunks(16).map(|c| Ok(c.to_vec())).collect();
    let streamed = app
        .send(
            Request::post("/api/echo")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from_stream(futures_util::stream::iter(chunks)))
                .unwrap(),
        )
        .await;
    streamed.problem(StatusCode::PAYLOAD_TOO_LARGE);
}

// ---------------------------------------------------------------------------------------------
// Health, readiness, metrics
// ---------------------------------------------------------------------------------------------

#[derive(Debug)]
struct Flag(std::sync::atomic::AtomicBool);

#[async_trait]
impl ReadinessCheck for Flag {
    async fn check(&self) -> Result<(), String> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            Ok(())
        } else {
            Err("connection refused to db.internal:5432".to_owned())
        }
    }
}

#[tokio::test]
async fn healthz_and_readyz() {
    let app = app();
    let health = app.get("/healthz").await;
    assert_eq!(health.status, StatusCode::OK);
    assert_eq!(health.json(), json!({ "status": "ok" }));

    assert_eq!(
        app.get("/readyz").await.json(),
        json!({ "status": "ready", "checks": {} })
    );

    let database = Arc::new(Flag(false.into()));
    app.state.readiness.register("database", database.clone());
    let not_ready = app.get("/readyz").await;
    let problem = not_ready.problem(StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(problem["detail"], "not ready: database");
    assert!(!String::from_utf8_lossy(&not_ready.body).contains("db.internal"));
    assert_eq!(
        app.get("/healthz").await.status,
        StatusCode::OK,
        "liveness is independent"
    );

    database.0.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        app.get("/readyz").await.json(),
        json!({ "status": "ready", "checks": { "database": "ok" } })
    );

    app.state.shutdown.cancel();
    app.get("/readyz")
        .await
        .problem(StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(app.get("/healthz").await.status, StatusCode::OK);
}

#[tokio::test]
async fn metrics_expose_http_and_stomp_series() {
    let app = app_with(with_metrics_token, extra_routes());
    app.login("alice").await;
    app.get("/api/items/41?limit=1").await;
    app.get("/api/definitely/not/here").await;
    let _session = app.state.hub.register(None).unwrap();

    let metrics = app.get_bearer("/metrics", METRICS_TOKEN).await;
    assert_eq!(metrics.status, StatusCode::OK);
    assert!(
        metrics
            .header("content-type")
            .unwrap()
            .starts_with("text/plain")
    );
    let text = String::from_utf8(metrics.body).unwrap();
    assert!(text.contains("http_requests_total"), "{text}");
    assert!(text.contains(r#"route="/api/auth/login""#), "{text}");
    assert!(
        text.contains(r#"route="/api/items/{id}""#),
        "route label is the template, not the raw path: {text}"
    );
    assert!(!text.contains("/api/items/41"));
    assert!(
        !text.contains("definitely"),
        "unmatched paths must not become label values"
    );
    assert!(
        text.contains("http_request_duration_seconds_bucket"),
        "{text}"
    );
    assert!(text.contains("stomp_sessions"), "{text}");
    assert!(text.contains("auth_logins_total"), "{text}");
}

// ---------------------------------------------------------------------------------------------
// Middleware: request id, security headers, cache-control, CORS, compression
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn request_id_is_generated_or_propagated() {
    let app = app();
    let generated = app.get("/healthz").await;
    let id = generated.header("x-request-id").expect("generated id");
    assert_eq!(id.len(), 36, "a UUID");

    let propagated = app
        .send(
            Request::get("/api/nope")
                .header("x-request-id", "trace-123")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(
        propagated.header("x-request-id"),
        Some("trace-123"),
        "also on error responses"
    );
}

#[tokio::test]
async fn security_and_cache_headers() {
    let app = app_with(|_| {}, extra_routes());
    for path in [
        "/healthz",
        "/api/auth/me",
        "/api/whoami",
        "/nowhere",
        "/metrics",
    ] {
        let reply = app.get(path).await;
        assert_eq!(
            reply.header("x-content-type-options"),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(reply.header("x-frame-options"), Some("DENY"), "{path}");
        assert_eq!(
            reply.header("referrer-policy"),
            Some("no-referrer"),
            "{path}"
        );
    }
    assert_eq!(
        app.get("/api/whoami").await.header("cache-control"),
        Some("no-store")
    );
    assert_eq!(
        app.get("/api/nope").await.header("cache-control"),
        Some("no-store")
    );
    assert_eq!(
        app.get("/api/cached").await.header("cache-control"),
        Some("public, max-age=60"),
        "a handler's own Cache-Control wins over the /api default"
    );
}

#[tokio::test]
async fn cors_follows_the_configured_origins() {
    let app = app_with(
        |s| s.server.cors_allowed_origins = vec!["http://localhost:4200".to_owned()],
        Router::new(),
    );
    let preflight = |origin: &str| {
        Request::builder()
            .method(Method::OPTIONS)
            .uri("/api/auth/login")
            .header(header::ORIGIN, origin)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(
                header::ACCESS_CONTROL_REQUEST_HEADERS,
                "authorization,content-type",
            )
            .body(Body::empty())
            .unwrap()
    };
    let allowed = app.send(preflight("http://localhost:4200")).await;
    assert_eq!(allowed.status, StatusCode::OK);
    assert_eq!(
        allowed.header("access-control-allow-origin"),
        Some("http://localhost:4200")
    );
    let methods = allowed.header("access-control-allow-methods").unwrap();
    assert!(methods.contains("POST") && methods.contains("PATCH"));
    assert!(
        allowed
            .header("access-control-allow-headers")
            .unwrap()
            .to_ascii_lowercase()
            .contains("authorization")
    );
    assert_eq!(allowed.header("access-control-allow-credentials"), None);

    let denied = app.send(preflight("https://evil.example")).await;
    assert_eq!(denied.header("access-control-allow-origin"), None);

    // Simple requests get the header too — including error responses.
    let simple = app
        .send(
            Request::get("/api/auth/me")
                .header(header::ORIGIN, "http://localhost:4200")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(simple.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        simple.header("access-control-allow-origin"),
        Some("http://localhost:4200")
    );
    assert!(
        simple
            .header("access-control-expose-headers")
            .unwrap()
            .to_ascii_lowercase()
            .contains("etag")
    );
}

#[tokio::test]
async fn cors_wildcard_and_disabled() {
    let any = app_with(
        |s| s.server.cors_allowed_origins = vec!["*".to_owned()],
        Router::new(),
    );
    let request = || {
        Request::get("/healthz")
            .header(header::ORIGIN, "https://anything.example")
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        any.send(request())
            .await
            .header("access-control-allow-origin"),
        Some("*")
    );

    let none = app();
    assert_eq!(
        none.send(request())
            .await
            .header("access-control-allow-origin"),
        None
    );
}

#[tokio::test]
async fn responses_are_compressed_on_request() {
    let app = app_with(with_metrics_token, extra_routes());
    for _ in 0..5 {
        app.get("/api/whoami").await;
    }
    for encoding in ["gzip", "br"] {
        let reply = app
            .send(
                Request::get("/metrics")
                    .header(header::AUTHORIZATION, format!("Bearer {METRICS_TOKEN}"))
                    .header(header::ACCEPT_ENCODING, encoding)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(reply.header("content-encoding"), Some(encoding));
    }
    assert_eq!(
        app.get_bearer("/metrics", METRICS_TOKEN)
            .await
            .header("content-encoding"),
        None
    );
}

// ---------------------------------------------------------------------------------------------
// Security review regressions (findings 8 and 9): metrics exposure, request ids, CSP/HSTS,
// per-client request budgets.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn metrics_are_not_public_by_default_and_take_a_token_when_configured() {
    // Default: no token and no separate bind ⇒ the public listener has no /metrics at all.
    let closed = app();
    closed.get("/metrics").await.problem(StatusCode::NOT_FOUND);
    closed
        .get_bearer("/metrics", METRICS_TOKEN)
        .await
        .problem(StatusCode::NOT_FOUND);

    let guarded = app_with(with_metrics_token, Router::new());
    guarded.get("/metrics").await.problem(StatusCode::NOT_FOUND);
    guarded
        .get_bearer("/metrics", "metrics-token-0123456789abcdeX")
        .await
        .problem(StatusCode::NOT_FOUND);
    // A user JWT is not the scrape token.
    let user = guarded.login("alice").await.json()["token"]
        .as_str()
        .expect("token")
        .to_owned();
    guarded
        .get_bearer("/metrics", &user)
        .await
        .problem(StatusCode::NOT_FOUND);
    assert_eq!(
        guarded.get_bearer("/metrics", METRICS_TOKEN).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_hostile_request_id_is_replaced_not_echoed() {
    let app = app();
    let long = "a".repeat(65);
    for hostile in [
        "has space",
        "new\tline",
        "<script>",
        "semi;colon",
        long.as_str(),
        "",
    ] {
        let reply = app
            .send(
                Request::get("/healthz")
                    .header("x-request-id", hostile)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        let id = reply.header("x-request-id").expect("an id");
        assert_ne!(id, hostile);
        assert_eq!(id.len(), 36, "replaced by a generated UUID: {hostile:?}");
    }
    let ok = "A-ok_id.42";
    let reply = app
        .send(
            Request::get("/healthz")
                .header("x-request-id", ok)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(reply.header("x-request-id"), Some(ok));
}

#[tokio::test]
async fn csp_and_hsts_follow_the_configuration() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("csp-site-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "<html>stellar</html>").unwrap();

    let plain = app_with(|s| s.server.static_dir = Some(dir.clone()), Router::new());
    let api = plain.get("/api/auth/me").await;
    assert_eq!(
        api.header("content-security-policy"),
        Some("default-src 'none'; frame-ancestors 'none'")
    );
    assert_eq!(
        api.header("strict-transport-security"),
        None,
        "no HSTS unless the deployment says TLS is terminated in front"
    );
    let page = plain
        .send(
            Request::get("/")
                .header(header::HOST, "play.example.test")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let csp = page.header("content-security-policy").expect("SPA policy");
    for directive in [
        "default-src 'self'",
        "script-src 'self'",
        "object-src 'none'",
        "frame-ancestors 'none'",
        "base-uri 'self'",
    ] {
        assert!(csp.contains(directive), "{directive} missing from {csp}");
    }
    assert!(!csp.contains("script-src 'self' 'unsafe"), "{csp}");
    assert!(csp.contains("connect-src 'self'"), "{csp}");

    let tls = app_with(
        |s| {
            s.server.tls_terminated = true;
            s.server.hsts_max_age = Duration::from_secs(600);
            s.server.csp_connect_src = vec!["https://llm.example.test".to_owned()];
            s.server.static_dir = Some(dir.clone());
        },
        Router::new(),
    );
    assert_eq!(
        tls.get("/healthz")
            .await
            .header("strict-transport-security"),
        Some("max-age=600; includeSubDomains")
    );
    assert!(
        tls.get("/")
            .await
            .header("content-security-policy")
            .unwrap()
            .contains("https://llm.example.test")
    );

    let off = app_with(
        |s| {
            s.server.csp_enabled = false;
            s.server.static_dir = Some(dir.clone());
        },
        Router::new(),
    );
    assert_eq!(off.get("/").await.header("content-security-policy"), None);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_client_over_its_request_budget_gets_429_with_retry_after() {
    let app = app_with(
        |s| {
            s.rate_limit.requests_per_second = 1;
            s.rate_limit.burst = 3;
            s.rate_limit.tile_requests_per_second = 100;
            s.rate_limit.tile_burst = 100;
        },
        extra_routes(),
    );
    let noisy = [203, 0, 113, 7];
    for _ in 0..3 {
        let reply = app
            .send(from_peer(noisy, Request::get("/api/whoami")))
            .await;
        assert_eq!(reply.status, StatusCode::OK);
    }
    let limited = app
        .send(from_peer(noisy, Request::get("/api/whoami")))
        .await;
    limited.problem(StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = limited.header("retry-after").unwrap().parse().unwrap();
    assert!((1..=2).contains(&wait), "{wait}");

    // Another client is unaffected; probes are exempt; tiles have their own, larger budget.
    let quiet = app
        .send(from_peer([203, 0, 113, 8], Request::get("/api/whoami")))
        .await;
    assert_eq!(quiet.status, StatusCode::OK);
    for _ in 0..20 {
        let probe = app.send(from_peer(noisy, Request::get("/healthz"))).await;
        assert_eq!(probe.status, StatusCode::OK);
        let tile = app
            .send(from_peer(noisy, Request::get("/api/galaxy/1/tile/0/0/0")))
            .await;
        assert_eq!(tile.status, StatusCode::OK);
    }

    let disabled = app_with(|s| s.rate_limit.enabled = false, extra_routes());
    for _ in 0..500 {
        let reply = disabled
            .send(from_peer(noisy, Request::get("/api/whoami")))
            .await;
        assert_eq!(reply.status, StatusCode::OK);
    }
}

#[tokio::test]
async fn forwarded_for_is_only_honoured_from_a_trusted_proxy() {
    let limits = |s: &mut Settings| {
        s.rate_limit.requests_per_second = 1;
        s.rate_limit.burst = 2;
    };
    let spoof = |peer: [u8; 4], claimed: &str| {
        from_peer(
            peer,
            Request::get("/api/whoami").header("x-forwarded-for", claimed),
        )
    };

    // Not configured: the header is ignored, so rotating it buys no extra budget.
    let direct = app_with(limits, extra_routes());
    let mut statuses = Vec::new();
    for i in 0..4 {
        let reply = direct
            .send(spoof([198, 51, 100, 1], &format!("10.9.9.{i}")))
            .await;
        statuses.push(reply.status);
    }
    assert_eq!(statuses[3], StatusCode::TOO_MANY_REQUESTS, "{statuses:?}");

    // Configured: clients behind the proxy are told apart by the forwarded address…
    let proxied = app_with(
        |s| {
            limits(s);
            s.server.trusted_proxies = vec!["198.51.100.0/24".to_owned()];
        },
        extra_routes(),
    );
    for i in 0..4 {
        let reply = proxied
            .send(spoof([198, 51, 100, 1], &format!("203.0.113.{i}")))
            .await;
        assert_eq!(reply.status, StatusCode::OK);
    }
    // …and a peer outside the trusted range still cannot speak for anyone else.
    let mut statuses = Vec::new();
    for i in 0..4 {
        let reply = proxied
            .send(spoof([192, 0, 2, 50], &format!("203.0.113.{i}")))
            .await;
        statuses.push(reply.status);
    }
    assert_eq!(statuses[3], StatusCode::TOO_MANY_REQUESTS, "{statuses:?}");
}

// Static site with SPA fallback
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn static_site_with_spa_fallback_and_cache_policy() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("static-site-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<html>stellar</html>").unwrap();
    std::fs::write(dir.join("main-5XKQ7Q2D.js"), "console.log('app')").unwrap();
    std::fs::write(dir.join("assets/logo.svg"), "<svg/>").unwrap();

    let app = app_with(|s| s.server.static_dir = Some(dir.clone()), Router::new());

    let index = app.get("/").await;
    assert_eq!(index.status, StatusCode::OK);
    assert_eq!(index.body, b"<html>stellar</html>");
    assert_eq!(index.header("cache-control"), Some("no-cache"));
    assert_eq!(index.header("x-content-type-options"), Some("nosniff"));

    let bundle = app.get("/main-5XKQ7Q2D.js").await;
    assert_eq!(bundle.status, StatusCode::OK);
    assert_eq!(
        bundle.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert!(
        bundle
            .header("content-type")
            .unwrap()
            .contains("javascript")
    );

    let logo = app.get("/assets/logo.svg").await;
    assert_eq!(
        logo.header("cache-control"),
        Some("no-cache"),
        "un-hashed asset"
    );

    // Client-side routes fall back to index.html…
    let deep_link = app.get("/games/game-A/faction/2").await;
    assert_eq!(deep_link.status, StatusCode::OK);
    assert_eq!(deep_link.body, b"<html>stellar</html>");
    assert_eq!(deep_link.header("cache-control"), Some("no-cache"));
    // …but a missing *file* (e.g. a bundle from a previous deploy) is a 404, never HTML
    // cached as an immutable script…
    let stale = app.get("/main-OLDHASH1.js").await;
    stale.problem(StatusCode::NOT_FOUND);
    assert_eq!(stale.header("cache-control"), Some("no-store"));
    // …while the API keeps answering with problem+json, never with HTML.
    app.get("/api/unknown").await.problem(StatusCode::NOT_FOUND);
    assert_eq!(app.get("/healthz").await.json(), json!({ "status": "ok" }));
    // No path traversal out of the static root.
    let traversal = app.get("/../Cargo.toml").await;
    assert!(!String::from_utf8_lossy(&traversal.body).contains("[package]"));

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn app_state_refuses_unbootable_settings() {
    let mut settings = Settings::default();
    settings.auth.dev_login = false;
    assert!(
        AppState::new(settings.clone()).is_err(),
        "no secret outside dev mode"
    );
    settings.auth.jwt_secret = Some(Secret::new(stellar_server::config::DEV_JWT_SECRET));
    assert!(
        AppState::new(settings).is_err(),
        "placeholder secret outside dev mode"
    );
    let _ = build_router(AppState::new(test_settings()).unwrap());
}
