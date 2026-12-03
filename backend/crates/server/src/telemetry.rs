//! Observability: structured logs (`tracing`), Prometheus metrics, and the per-request HTTP
//! instrumentation.
//!
//! Tokens and secrets are never logged: request spans record the path only (never the query
//! string), and secret-bearing types redact their `Debug` output.

use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

use axum::{
    extract::{MatchedPath, Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use http::{HeaderValue, Method, header};
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    app::AppState,
    config::{LogFormat, LogSettings},
    error::ProblemMarker,
};

/// Name of the request-id header (accepted from the client, generated otherwise, echoed back).
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Telemetry could not be initialised.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// `log.level` is not a valid filter directive.
    #[error("invalid log.level '{0}': {1}")]
    InvalidLevel(String, String),
    /// A global subscriber is already installed.
    #[error("logging is already initialised")]
    AlreadyInitialised,
}

/// Installs the global `tracing` subscriber. `RUST_LOG`, when set, overrides `log.level`.
///
/// # Errors
/// See [`TelemetryError`].
pub fn init_tracing(log: &LogSettings) -> Result<(), TelemetryError> {
    let filter = match std::env::var("RUST_LOG") {
        Ok(spec) if !spec.trim().is_empty() => EnvFilter::try_new(&spec)
            .map_err(|e| TelemetryError::InvalidLevel(spec, e.to_string()))?,
        _ => EnvFilter::try_new(&log.level)
            .map_err(|e| TelemetryError::InvalidLevel(log.level.clone(), e.to_string()))?,
    };
    let registry = tracing_subscriber::registry().with(filter);
    let result = match log.format {
        LogFormat::Json => registry
            .with(
                tracing_subscriber::fmt::layer()
                    .json()
                    .flatten_event(true)
                    .with_current_span(true)
                    .with_span_list(false),
            )
            .try_init(),
        LogFormat::Pretty => registry.with(tracing_subscriber::fmt::layer()).try_init(),
    };
    result.map_err(|_| TelemetryError::AlreadyInitialised)
}

static METRICS: OnceLock<PrometheusHandle> = OnceLock::new();

const DURATION_BUCKETS: [f64; 12] = [
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 10.0,
];

/// The process-wide Prometheus recorder handle; installs the recorder on first use.
pub fn metrics_handle() -> PrometheusHandle {
    METRICS
        .get_or_init(|| {
            let builder = PrometheusBuilder::new()
                .set_buckets_for_metric(
                    Matcher::Suffix("_duration_seconds".to_owned()),
                    &DURATION_BUCKETS,
                )
                .unwrap_or_else(|_| PrometheusBuilder::new());
            let recorder = builder.build_recorder();
            let handle = recorder.handle();
            if metrics::set_global_recorder(recorder).is_err() {
                tracing::warn!("a metrics recorder is already installed; /metrics will be empty");
            }
            handle
        })
        .clone()
}

/// Periodic recorder maintenance (histogram draining); runs until `shutdown`.
pub fn spawn_metrics_upkeep(
    handle: PrometheusHandle,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                _ = tick.tick() => handle.run_upkeep(),
            }
        }
    })
}

/// `GET /metrics` on the main listener. Served only when `metrics.token` is configured and
/// the request carries it as a bearer token; otherwise the route answers `404` like any
/// unknown path (metrics name routes, counts and timings — not for the public internet).
pub(crate) async fn metrics_endpoint(
    State(state): State<AppState>,
    headers: http::HeaderMap,
) -> Response {
    let authorised = state.settings.metrics.token.as_ref().is_some_and(|token| {
        crate::auth::bearer_token(&headers)
            .ok()
            .flatten()
            .is_some_and(|offered| constant_time_eq(offered.as_bytes(), token.expose().as_bytes()))
    });
    if !authorised {
        return crate::error::ApiError::not_found("no such resource").into_response();
    }
    render_metrics(&state)
}

/// `GET /metrics` on the dedicated `metrics.bind` listener (no token: the listener itself is
/// the access control).
pub(crate) async fn metrics_unguarded(State(state): State<AppState>) -> Response {
    render_metrics(&state)
}

fn render_metrics(state: &AppState) -> Response {
    let mut response = state.metrics.render().into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Compares two byte strings without an early exit on the first difference.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for index in 0..a.len().max(b.len()) {
        let x = a.get(index).copied().unwrap_or(0);
        let y = b.get(index).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

/// Bounded label for the request method (arbitrary method tokens must not create series).
fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::HEAD => "HEAD",
        Method::OPTIONS => "OPTIONS",
        _ => "OTHER",
    }
}

/// Per-request middleware: records `http_requests_total` / `http_request_duration_seconds`
/// (labels: method, matched route template, status) and stamps the request path as
/// `instance` on problem+json responses.
pub(crate) async fn track_http(request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = method_label(request.method());
    // The route *template* (`/api/games/{id}`), never the raw path: bounded cardinality.
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_owned(), |p| p.as_str().to_owned());
    let path = request.uri().path().to_owned();

    let mut response = next.run(request).await;

    if let Some(ProblemMarker(problem)) = response.extensions_mut().remove::<ProblemMarker>()
        && problem.instance.is_none()
    {
        // Re-render the body with `instance`; keep every header inner layers added.
        let mut stamped = problem.with_instance(path).into_response();
        stamped.extensions_mut().remove::<ProblemMarker>();
        for (name, value) in response.headers() {
            if name != header::CONTENT_LENGTH && name != header::CONTENT_TYPE {
                stamped.headers_mut().insert(name.clone(), value.clone());
            }
        }
        response = stamped;
    }

    let status = response.status().as_u16().to_string();
    metrics::counter!("http_requests_total", "method" => method, "route" => route.clone(), "status" => status)
        .increment(1);
    metrics::histogram!("http_request_duration_seconds", "method" => method, "route" => route)
        .record(started.elapsed().as_secs_f64());
    response
}
