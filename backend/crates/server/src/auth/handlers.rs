//! `POST /api/auth/login`, `GET /api/auth/me`.

use std::{
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

use axum::{
    Router,
    extract::State,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use super::{
    is_valid_username,
    jwt::JwtService,
    principal::{PrincipalSource, RequirePrincipal},
};
use crate::{app::AppState, config::Settings, error::ApiError, extract::ApiJson};

/// Login request body. No password: this is the dev flow.
#[derive(Debug, Clone, Deserialize)]
pub struct LoginRequest {
    /// Requested principal name.
    #[serde(default)]
    pub username: Option<String>,
}

/// Login response body.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginResponse {
    /// The signed JWT.
    pub token: String,
    /// The principal name (`sub`).
    pub username: String,
    /// Expiry instant, ISO-8601 UTC (`2026-01-01T12:00:00Z`).
    pub expires_at: String,
    /// Always `"Bearer"`.
    pub token_type: &'static str,
}

impl std::fmt::Debug for LoginResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginResponse")
            .field("token", &"[REDACTED]")
            .field("username", &self.username)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// `GET /api/auth/me` body.
#[derive(Debug, Clone, Serialize)]
pub struct MeResponse {
    /// The authenticated principal name.
    pub username: String,
}

/// Routes mounted under `/api`.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/login", post(login))
        .route("/auth/me", get(me))
}

async fn login(
    State(settings): State<Arc<Settings>>,
    State(jwt): State<Arc<JwtService>>,
    ApiJson(request): ApiJson<LoginRequest>,
) -> Result<ApiJson<LoginResponse>, ApiError> {
    if !settings.auth.dev_login {
        // Indistinguishable from a route that does not exist.
        return Err(ApiError::not_found("no such resource"));
    }
    let username = request
        .username
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if !is_valid_username(username) {
        return Err(ApiError::bad_request(
            "username must match ^[A-Za-z0-9_.-]{1,32}$ (letters, digits, _ . -; 1-32 chars)",
        ));
    }
    let minted = jwt.mint(username).map_err(ApiError::internal)?;
    tracing::info!(username, "dev login");
    metrics::counter!("auth_logins_total").increment(1);
    Ok(ApiJson(LoginResponse {
        token: minted.token,
        username: minted.claims.sub,
        expires_at: iso8601_utc(minted.claims.exp),
        token_type: "Bearer",
    }))
}

async fn me(
    RequirePrincipal(principal): RequirePrincipal,
) -> Result<ApiJson<MeResponse>, ApiError> {
    // `me` reports a *verified* identity; the unverified dev stand-in header does not count.
    if principal.source != PrincipalSource::Jwt {
        return Err(ApiError::unauthorized("a bearer token is required"));
    }
    Ok(ApiJson(MeResponse {
        username: principal.name,
    }))
}

/// Formats Unix seconds as `YYYY-MM-DDTHH:MM:SSZ`.
fn iso8601_utc(unix_seconds: u64) -> String {
    humantime::format_rfc3339_seconds(UNIX_EPOCH + Duration::from_secs(unix_seconds)).to_string()
}

#[cfg(test)]
mod tests {
    use super::iso8601_utc;

    #[test]
    fn iso8601_formatting() {
        assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601_utc(1_800_000_000), "2027-01-15T08:00:00Z");
    }
}
