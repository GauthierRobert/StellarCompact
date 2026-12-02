//! Liveness (`/healthz`) and pluggable readiness (`/readyz`).

use std::{
    fmt,
    sync::{Arc, RwLock},
    time::Duration,
};

use async_trait::async_trait;
use axum::extract::State;
use serde::Serialize;

use crate::{app::AppState, error::ApiError, extract::ApiJson};

/// How long one readiness check may take before it counts as failed.
const CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// A dependency that must be up before the instance takes traffic (database, match resume…).
#[async_trait]
pub trait ReadinessCheck: Send + Sync + fmt::Debug {
    /// `Ok` when ready.
    ///
    /// # Errors
    /// A reason, logged server-side only.
    async fn check(&self) -> Result<(), String>;
}

type NamedCheck = (String, Arc<dyn ReadinessCheck>);

/// The set of readiness checks. Cloning shares the set.
#[derive(Debug, Clone, Default)]
pub struct Readiness {
    checks: Arc<RwLock<Vec<NamedCheck>>>,
}

impl Readiness {
    /// Adds a named check (may be called at any time, also after the router is built).
    pub fn register(&self, name: impl Into<String>, check: Arc<dyn ReadinessCheck>) {
        self.checks
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .push((name.into(), check));
    }

    /// Runs every check (each bounded by a timeout); returns `(name, result)` in registration
    /// order.
    pub async fn evaluate(&self) -> Vec<(String, Result<(), String>)> {
        let checks = self
            .checks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut results = Vec::with_capacity(checks.len());
        for (name, check) in checks {
            let result = match tokio::time::timeout(CHECK_TIMEOUT, check.check()).await {
                Ok(result) => result,
                Err(_) => Err("timed out".to_owned()),
            };
            results.push((name, result));
        }
        results
    }
}

/// `/healthz` and successful `/readyz` body.
#[derive(Debug, Serialize)]
pub(crate) struct StatusBody {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    checks: Option<std::collections::BTreeMap<String, &'static str>>,
}

/// `GET /healthz` — 200 for as long as the process serves requests.
pub(crate) async fn healthz() -> ApiJson<StatusBody> {
    ApiJson(StatusBody {
        status: "ok",
        checks: None,
    })
}

/// `GET /readyz` — 200 when every readiness check passes, else 503 problem+json.
pub(crate) async fn readyz(State(state): State<AppState>) -> Result<ApiJson<StatusBody>, ApiError> {
    if state.shutdown.is_cancelled() {
        return Err(ApiError::unavailable("not ready: shutting down"));
    }
    let results = state.readiness.evaluate().await;
    let mut failing = Vec::new();
    let mut checks = std::collections::BTreeMap::new();
    for (name, result) in results {
        match result {
            Ok(()) => {
                checks.insert(name, "ok");
            }
            Err(reason) => {
                tracing::warn!(check = %name, %reason, "readiness check failing");
                failing.push(name);
            }
        }
    }
    if failing.is_empty() {
        Ok(ApiJson(StatusBody {
            status: "ready",
            checks: Some(checks),
        }))
    } else {
        // Check names only: failure reasons may contain internals and stay in the logs.
        Err(ApiError::unavailable(format!(
            "not ready: {}",
            failing.join(", ")
        )))
    }
}
