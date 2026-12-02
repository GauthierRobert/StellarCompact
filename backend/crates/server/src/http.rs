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

use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{DefaultBodyLimit, Request, State},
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
        Some(dir) => router.fallback_service(static_site(dir)),
        None => router.fallback(not_found),
    };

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
        .option_layer(cors_layer(server))
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn(telemetry::track_http))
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
fn static_site(dir: &Path) -> Router {
    let spa_fallback = Router::new()
        .fallback_service(ServeFile::new(dir.join("index.html")))
        .layer(middleware::from_fn(spa_routes_only));
    Router::new()
        .fallback_service(ServeDir::new(dir).fallback(spa_fallback))
        .layer(middleware::from_fn(static_cache_control))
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
    use super::is_hashed_asset;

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
