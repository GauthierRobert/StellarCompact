//! Router assembly, the middleware stack and the server runtime.
//!
//! ## Adding routes
//!
//! REST handlers live under `/api`. Add a `routes() -> Router<AppState>` function to your
//! module (paths relative to `/api`, e.g. `"/games/{gameId}"`) and merge it in
//! [`api_routes`] — or pass it to [`build_router_with`] without touching this file. Handlers
//! take `State<AppState>` (or any `FromRef` projection), the [`crate::extract`] extractors and
//! [`MaybePrincipal`](crate::auth::MaybePrincipal) / [`RequirePrincipal`](crate::auth::RequirePrincipal),
//! and return `Result<_, ApiError>`.
//!
//! `/api` responses default to `Cache-Control: no-store`; a handler that wants caching (tiles)
//! simply sets its own `Cache-Control`.

use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

use axum::{
    Router,
    extract::{ConnectInfo, DefaultBodyLimit, Request, State},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use http::{HeaderName, HeaderValue, Method, StatusCode, header};
use tokio::net::TcpListener;
use tower::ServiceBuilder;
use tower_http::{
    compression::CompressionLayer,
    cors::{AllowOrigin, CorsLayer},
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
    trace::{DefaultOnResponse, TraceLayer},
};

use crate::{
    app::AppState,
    auth,
    config::{ConfigError, ServerSettings, Settings},
    error::ApiError,
    health::{self, ReadinessCheck},
    matches::{self, MatchService, MatchStore, PostgresStore, StoreError},
    net::{ClientIp, TrustedProxies},
    ratelimit::{KeyedLimiter, Take},
    stomp,
    telemetry::{self, REQUEST_ID_HEADER},
    tiles,
};

/// The server could not start or failed while running.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// Bad configuration.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The listener could not be bound, or the accept loop failed.
    #[error("server I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The database could not be reached or migrated at boot.
    #[error("match store error: {0}")]
    Store(#[from] StoreError),
}

/// Every REST route of the foundation, relative to `/api`.
/// **Extension seam:** merge new route groups here.
pub fn api_routes() -> Router<AppState> {
    Router::new()
        .merge(auth::routes())
        .merge(tiles::routes())
        .merge(matches::api::routes())
}

/// The complete application router with the default routes.
pub fn build_router(state: AppState) -> Router {
    build_router_with(state, Router::new())
}

/// As [`build_router`], with additional `/api`-relative routes merged in.
pub fn build_router_with(state: AppState, extra_api_routes: Router<AppState>) -> Router {
    let server = &state.settings.server;

    let api = api_routes()
        .merge(extra_api_routes)
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ));

    let router = Router::new()
        .nest("/api", api)
        .route("/ws", get(stomp::upgrade))
        .route("/healthz", get(health::healthz))
        .route("/readyz", get(health::readyz))
        .route("/metrics", get(telemetry::metrics_endpoint))
        .method_not_allowed_fallback(method_not_allowed);
    let router = match &server.static_dir {
        Some(dir) => router.fallback_service(static_site(dir, server)),
        None => router.fallback(not_found),
    };
    let edge = Arc::new(Edge::new(&state.settings));

    let request_id = HeaderName::from_static(REQUEST_ID_HEADER);
    let trace = TraceLayer::new_for_http()
        .make_span_with(|request: &Request| {
            let request_id = request
                .headers()
                .get(REQUEST_ID_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            // Path only — the query string may carry an access token.
            tracing::info_span!(
                "http_request",
                method = %request.method(),
                path = %request.uri().path(),
                request_id,
            )
        })
        .on_response(DefaultOnResponse::new().level(tracing::Level::DEBUG));

    // Outermost first.
    let stack = ServiceBuilder::new()
        .layer(middleware::from_fn(sanitize_request_id))
        .layer(SetRequestIdLayer::new(request_id.clone(), MakeRequestUuid))
        .layer(trace)
        .layer(PropagateRequestIdLayer::new(request_id))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .option_layer(server.tls_terminated.then(|| {
            SetResponseHeaderLayer::overriding(
                header::STRICT_TRANSPORT_SECURITY,
                hsts_value(server.hsts_max_age),
            )
        }))
        // The SPA sets its own policy; everything else (JSON, problem+json) is inert.
        .option_layer(server.csp_enabled.then(|| {
            SetResponseHeaderLayer::if_not_present(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(API_CSP),
            )
        }))
        .option_layer(cors_layer(server))
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn(telemetry::track_http))
        .layer(middleware::from_fn_with_state(edge, client_edge))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .layer(DefaultBodyLimit::max(server.max_body_bytes));

    router.layer(stack).with_state(state)
}

/// Builds the CORS layer from `server.cors_allowed_origins` (`None` when the list is empty).
/// Authentication is header-based (never cookies), so credentials are not allowed.
fn cors_layer(server: &ServerSettings) -> Option<CorsLayer> {
    let origins = &server.cors_allowed_origins;
    if origins.is_empty() {
        return None;
    }
    let allow_origin = if origins.iter().any(|o| o == "*") {
        AllowOrigin::any()
    } else {
        AllowOrigin::list(origins.iter().filter_map(|o| HeaderValue::from_str(o).ok()))
    };
    Some(
        CorsLayer::new()
            .allow_origin(allow_origin)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([
                header::AUTHORIZATION,
                header::CONTENT_TYPE,
                header::ACCEPT,
                header::IF_NONE_MATCH,
                HeaderName::from_static(auth::OWNER_TOKEN_HEADER),
                HeaderName::from_static(REQUEST_ID_HEADER),
            ])
            .expose_headers([header::ETAG, HeaderName::from_static(REQUEST_ID_HEADER)])
            .max_age(Duration::from_secs(600)),
    )
}

/// `Content-Security-Policy` of every response that is not the SPA: nothing may load or frame it.
const API_CSP: &str = "default-src 'none'; frame-ancestors 'none'";

/// Longest client-supplied request id kept.
const MAX_REQUEST_ID_BYTES: usize = 64;

/// Whether a client-supplied `x-request-id` is safe to echo and log: 1–64 characters of
/// `[A-Za-z0-9._-]`.
fn is_valid_request_id(value: &[u8]) -> bool {
    !value.is_empty()
        && value.len() <= MAX_REQUEST_ID_BYTES
        && value
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Drops a client-supplied request id that is over-long or carries anything but
/// `[A-Za-z0-9._-]`, so the server generates one instead: the id is echoed in a response
/// header and written to every log line of the request.
async fn sanitize_request_id(mut request: Request, next: Next) -> Response {
    let acceptable = request
        .headers()
        .get(REQUEST_ID_HEADER)
        .is_none_or(|value| is_valid_request_id(value.as_bytes()));
    if !acceptable || request.headers().get_all(REQUEST_ID_HEADER).iter().count() > 1 {
        request.headers_mut().remove(REQUEST_ID_HEADER);
    }
    next.run(request).await
}

fn hsts_value(max_age: Duration) -> HeaderValue {
    HeaderValue::from_str(&format!("max-age={}; includeSubDomains", max_age.as_secs()))
        .unwrap_or_else(|_| HeaderValue::from_static("max-age=31536000; includeSubDomains"))
}

/// Which request budget a path draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Budget {
    /// Probes and metrics: never limited.
    Exempt,
    /// Tiles, system details and static assets: many small cacheable requests per view.
    Bulk,
    /// Everything else under `/api` and the WebSocket upgrade.
    Api,
}

fn budget_of(path: &str) -> Budget {
    if matches!(path, "/healthz" | "/readyz" | "/metrics") {
        return Budget::Exempt;
    }
    let is_tile = path.strip_prefix("/api/galaxy/").is_some_and(|rest| {
        let mut segments = rest.split('/');
        segments.next();
        matches!(segments.next(), Some("tile" | "system"))
    });
    if is_tile || !(path.starts_with("/api/") || path == "/ws") {
        Budget::Bulk
    } else {
        Budget::Api
    }
}

/// The per-client edge of the server: client-address resolution and request budgets.
#[derive(Debug)]
struct Edge {
    proxies: TrustedProxies,
    api: Option<KeyedLimiter<IpAddr>>,
    bulk: Option<KeyedLimiter<IpAddr>>,
}

impl Edge {
    fn new(settings: &Settings) -> Self {
        let limits = &settings.rate_limit;
        let limiter = |per_second: u32, burst: u32| {
            limits.enabled.then(|| {
                KeyedLimiter::new(f64::from(per_second), f64::from(burst), limits.max_keys)
            })
        };
        Self {
            proxies: TrustedProxies::parse(&settings.server.trusted_proxies),
            api: limiter(limits.requests_per_second, limits.burst),
            bulk: limiter(limits.tile_requests_per_second, limits.tile_burst),
        }
    }
}

/// Resolves the client address (stored as [`ClientIp`] for handlers) and applies the
/// per-client request budget: `429` with `Retry-After` once it is spent.
async fn client_edge(State(edge): State<Arc<Edge>>, mut request: Request, next: Next) -> Response {
    let client = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| edge.proxies.client_ip(peer.0.ip(), request.headers()));
    request.extensions_mut().insert(ClientIp(client));
    let limiter = match budget_of(request.uri().path()) {
        Budget::Exempt => None,
        Budget::Bulk => edge.bulk.as_ref(),
        Budget::Api => edge.api.as_ref(),
    };
    // Without a peer address (a router driven directly, as tests do) there is no client to
    // account: the limiter applies to real connections only.
    if let (Some(limiter), Some(key)) = (limiter, ClientIp(client).key())
        && let Take::Limited(wait) = limiter.take(&key)
    {
        metrics::counter!("http_rate_limited_total").increment(1);
        return too_many_requests("request rate limit reached; slow down", wait);
    }
    next.run(request).await
}

/// A `429` problem with `Retry-After` (whole seconds, at least 1).
pub(crate) fn too_many_requests(detail: &str, retry_after: Duration) -> Response {
    with_retry_after(
        ApiError::too_many_requests(detail).into_response(),
        retry_after,
    )
}

/// Adds `Retry-After` (whole seconds, at least 1) to a response.
pub(crate) fn with_retry_after(mut response: Response, retry_after: Duration) -> Response {
    let seconds = retry_after.as_secs_f64().ceil().clamp(1.0, 86_400.0) as u64;
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    response
}

/// Enforces the request deadline and refuses declared-oversize bodies up front.
async fn guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let server = &state.settings.server;
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|len| len > server.max_body_bytes as u64) {
        return ApiError::PayloadTooLarge(
            "the request body exceeds the configured limit".to_owned(),
        )
        .into_response();
    }
    match tokio::time::timeout(server.request_timeout, next.run(request)).await {
        Ok(response) => response,
        Err(_) => ApiError::Timeout.into_response(),
    }
}

async fn not_found() -> ApiError {
    ApiError::not_found("no such resource")
}

async fn method_not_allowed() -> ApiError {
    ApiError::MethodNotAllowed
}

/// The built Angular app: real files first; client-side routes (paths whose last segment has
/// no file extension) fall back to `index.html`; a missing *file* is a plain 404 so a stale
/// bundle URL can never be answered — and cached — with HTML.
fn static_site(dir: &Path, server: &ServerSettings) -> Router {
    let spa_fallback = Router::new()
        .fallback_service(ServeFile::new(dir.join("index.html")))
        .layer(middleware::from_fn(spa_routes_only));
    let policy = server
        .csp_enabled
        .then(|| Arc::new(server.csp_connect_src.clone()));
    Router::new()
        .fallback_service(ServeDir::new(dir).fallback(spa_fallback))
        .layer(middleware::from_fn(static_cache_control))
        .layer(middleware::from_fn_with_state(
            policy,
            spa_content_security_policy,
        ))
}

/// The host a request was addressed to, when it is a plain `host[:port]` (anything else is
/// not echoed into a header).
fn request_host(request: &Request) -> Option<String> {
    let host = request
        .uri()
        .authority()
        .map(|authority| authority.as_str().to_owned())
        .or_else(|| {
            request
                .headers()
                .get(header::HOST)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        })?;
    let plain = !host.is_empty()
        && host.len() <= 255
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'));
    plain.then_some(host)
}

/// The SPA policy. Scripts, styles, fonts and images come from the page's own origin only;
/// `style-src` allows inline styles because Angular injects component styles as `<style>`
/// elements; `connect-src` names the page's own WebSocket origin explicitly (`'self'` does
/// not cover `ws:`/`wss:` in every browser); `blob:`/`data:` cover canvas exports and
/// inlined assets. No inline or evaluated script is allowed.
fn spa_policy(host: Option<&str>, extra_connect: &[String]) -> String {
    let mut connect = String::from("connect-src 'self'");
    if let Some(host) = host {
        connect.push_str(&format!(" ws://{host} wss://{host}"));
    }
    for source in extra_connect {
        connect.push(' ');
        connect.push_str(source);
    }
    format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob:; font-src 'self' data:; {connect}; \
         worker-src 'self' blob:; object-src 'none'; base-uri 'self'; form-action 'self'; \
         frame-ancestors 'none'"
    )
}

async fn spa_content_security_policy(
    State(policy): State<Option<Arc<Vec<String>>>>,
    request: Request,
    next: Next,
) -> Response {
    let Some(extra) = policy else {
        return next.run(request).await;
    };
    let host = request_host(&request);
    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&spa_policy(host.as_deref(), &extra)) {
        response
            .headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, value);
    }
    response
}

async fn spa_routes_only(request: Request, next: Next) -> Response {
    let looks_like_a_file = request
        .uri()
        .path()
        .rsplit('/')
        .next()
        .is_some_and(|segment| segment.contains('.'));
    if looks_like_a_file {
        return ApiError::not_found("no such resource").into_response();
    }
    next.run(request).await
}

async fn static_cache_control(request: Request, next: Next) -> Response {
    let hashed = is_hashed_asset(request.uri().path());
    let mut response = next.run(request).await;
    let cacheable = matches!(
        response.status(),
        StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::NOT_MODIFIED
    );
    if hashed && cacheable {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    } else if !response.headers().contains_key(header::CACHE_CONTROL) {
        // index.html (and anything un-hashed) must be revalidated so deploys take effect.
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    response
}

/// Whether a path names a content-hashed build artefact such as `main-5XKQ7Q2D.js` or
/// `styles.4f3a9c1b.css`: the last `-`/`.`-separated token of the file stem is at least 8
/// alphanumeric characters and contains a digit or an upper-case letter.
fn is_hashed_asset(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or_default();
    let Some((stem, _extension)) = file.rsplit_once('.') else {
        return false;
    };
    let Some(hash) = stem.rsplit(['-', '.']).next().filter(|h| *h != stem) else {
        return false;
    };
    hash.len() >= 8
        && hash.bytes().all(|b| b.is_ascii_alphanumeric())
        && hash
            .bytes()
            .any(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
}

/// Resolves when the process is asked to stop (SIGINT or SIGTERM).
async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

/// Ready once the match store answers.
#[derive(Debug)]
struct StoreReady(Arc<dyn MatchStore>);

#[async_trait::async_trait]
impl ReadinessCheck for StoreReady {
    async fn check(&self) -> Result<(), String> {
        self.0.ping().await.map_err(|e| e.to_string())
    }
}

/// Ready once stored matches were resumed (and the demo match, if any, started).
#[derive(Debug)]
struct BootReady(MatchService);

#[async_trait::async_trait]
impl ReadinessCheck for BootReady {
    async fn check(&self) -> Result<(), String> {
        if self.0.booted() {
            Ok(())
        } else {
            Err("matches are still being resumed".to_owned())
        }
    }
}

/// Boots the default server from `settings` and runs until SIGINT/SIGTERM: connects and
/// migrates the database when `database.url` is set (in-memory store otherwise), resumes
/// stored matches in the background (`/readyz` is 503 until that is done), serves, drains.
///
/// # Errors
/// [`ServeError`] on invalid configuration, an unreachable database, or when the listener
/// cannot be bound.
pub async fn serve(settings: Settings) -> Result<(), ServeError> {
    settings.validate()?;
    let postgres = match &settings.database.url {
        Some(url) => {
            let store = PostgresStore::connect(
                url.expose(),
                settings.database.max_connections,
                settings.matches.keyframe_interval,
            )
            .await?;
            tracing::info!("database connected and migrated");
            Some(Arc::new(store))
        }
        None => {
            tracing::warn!(
                "database.url is not set: matches are kept in memory and lost on restart"
            );
            None
        }
    };
    let mut builder = AppState::builder(settings);
    if let Some(store) = &postgres {
        builder = builder.store(store.clone());
    }
    let state = builder.build()?;
    state
        .readiness
        .register("store", Arc::new(StoreReady(state.matches.store().clone())));
    state
        .readiness
        .register("matches", Arc::new(BootReady(state.matches.clone())));

    if let Some(url) = state.settings.auth.jwks_url.clone() {
        state.readiness.register(
            "auth-keys",
            Arc::new(auth::jwks::KeysReady(state.jwt.clone())),
        );
        auth::jwks::spawn_refresh(
            state.jwt.clone(),
            url,
            state.settings.auth.jwks_refresh,
            state.shutdown.clone(),
        );
    }

    if let Some(bind) = state.settings.metrics.bind {
        let metrics_listener = TcpListener::bind(bind).await?;
        tracing::info!(address = %bind, "metrics listener bound");
        let router = Router::new()
            .route("/metrics", get(telemetry::metrics_unguarded))
            .with_state(state.clone());
        let stop = state.shutdown.clone();
        tokio::spawn(async move {
            if let Err(error) = axum::serve(metrics_listener, router)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
            {
                tracing::error!(%error, "the metrics listener failed");
            }
        });
    }

    let listener = TcpListener::bind(state.settings.server.bind).await?;
    let shutdown = state.shutdown.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        tracing::info!("shutdown signal received");
        shutdown.cancel();
    });
    let matches = state.matches.clone();
    tokio::spawn(async move { matches.boot().await });
    let router = build_router(state.clone());
    let result = serve_on(listener, state, router).await;
    if let Some(store) = postgres {
        store.close().await;
    }
    result
}

/// Serves `router` on `listener` until `state.shutdown` is cancelled, then drains:
/// the listener stops accepting, live STOMP sessions receive an ERROR frame and a close,
/// in-flight requests finish, match loops commit their in-flight tick — all bounded by
/// `server.shutdown_grace`.
///
/// **Extension seam:** build your own state/router (extra routes, match service, …) and call
/// this instead of [`serve`].
///
/// # Errors
/// [`ServeError::Io`] if the accept loop fails.
pub async fn serve_on(
    listener: TcpListener,
    state: AppState,
    router: Router,
) -> Result<(), ServeError> {
    let shutdown = state.shutdown.clone();
    let grace = state.settings.server.shutdown_grace;
    let upkeep = telemetry::spawn_metrics_upkeep(state.metrics.clone(), shutdown.clone());
    if let Ok(address) = listener.local_addr() {
        tracing::info!(%address, dev_login = state.settings.auth.dev_login, "stellar-server listening");
    }

    let sessions = state.sessions.clone();
    let matches = state.matches.clone();
    let drain = async {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown.clone().cancelled_owned())
        .await?;
        sessions.close();
        sessions.wait().await;
        // Match loops finish (and commit) their in-flight tick before the process exits.
        matches.drain(grace).await;
        Ok::<(), std::io::Error>(())
    };
    let deadline = async {
        shutdown.cancelled().await;
        tokio::time::sleep(grace).await;
    };
    let result = tokio::select! {
        result = drain => result.map_err(ServeError::from),
        () = deadline => {
            tracing::warn!(?grace, "shutdown grace period elapsed; exiting with connections still open");
            Ok(())
        }
    };
    upkeep.abort();
    tracing::info!("stellar-server stopped");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_are_a_closed_alphabet_of_bounded_length() {
        for ok in [
            "a",
            "req-1",
            "550e8400-e29b-41d4-a716-446655440000",
            "A.b_c-9",
            &"x".repeat(64),
        ] {
            assert!(is_valid_request_id(ok.as_bytes()), "{ok}");
        }
        for bad in [
            "",
            " ",
            "a b",
            "a\"b",
            "{}",
            "a;b",
            "é",
            "a/b",
            "a=b",
            &"x".repeat(65),
        ] {
            assert!(!is_valid_request_id(bad.as_bytes()), "{bad:?}");
        }
    }

    #[test]
    fn budgets_by_path() {
        for exempt in ["/healthz", "/readyz", "/metrics"] {
            assert_eq!(budget_of(exempt), Budget::Exempt, "{exempt}");
        }
        for bulk in [
            "/api/galaxy/42/tile/3/1/2",
            "/api/galaxy/-7/system/123",
            "/",
            "/main-ABCDEFGH.js",
            "/games/x",
        ] {
            assert_eq!(budget_of(bulk), Budget::Bulk, "{bulk}");
        }
        for api in [
            "/api/games",
            "/api/galaxy/42/prebake",
            "/api/galaxy/some-game/overlay",
            "/api/auth/login",
            "/ws",
        ] {
            assert_eq!(budget_of(api), Budget::Api, "{api}");
        }
    }

    #[test]
    fn the_spa_policy_allows_only_same_origin_code_and_its_own_websocket() {
        let policy = spa_policy(
            Some("play.example.com:8443"),
            &["https://api.example.com".to_owned()],
        );
        assert!(policy.contains("script-src 'self';"), "{policy}");
        assert!(!policy.contains("unsafe-eval"));
        assert!(!policy.contains("script-src 'self' 'unsafe-inline'"));
        assert!(policy.contains(
            "connect-src 'self' ws://play.example.com:8443 wss://play.example.com:8443 https://api.example.com;"
        ));
        assert!(policy.contains("frame-ancestors 'none'"));
        assert!(policy.contains("object-src 'none'"));
        assert!(spa_policy(None, &[]).contains("connect-src 'self';"));
    }

    #[test]
    fn hsts_header_value() {
        assert_eq!(
            hsts_value(Duration::from_secs(31_536_000)),
            "max-age=31536000; includeSubDomains"
        );
    }

    #[test]
    fn hashed_asset_detection() {
        for hashed in [
            "/main-5XKQ7Q2D.js",
            "/chunk-ABCDEFGH.js",
            "/assets/styles.4f3a9c1b.css",
            "/polyfills-FFHMD2TL.js",
            "/media/font-1a2b3c4d5e.woff2",
        ] {
            assert!(is_hashed_asset(hashed), "{hashed}");
        }
        for plain in [
            "/",
            "/index.html",
            "/favicon.ico",
            "/main.js",
            "/assets/my-component.js",
            "/games/abcdefgh12",
            "/assets/logo-small.png",
            "/a-b.c",
        ] {
            assert!(!is_hashed_asset(plain), "{plain}");
        }
    }
}
