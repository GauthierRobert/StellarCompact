//! `GET /api/system/llm` — an informational, readiness-independent reachability probe of the
//! configured model provider. An unreachable provider never blocks a match: LLM seats Hold.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::extract::State;
use serde::Serialize;

use crate::{app::AppState, error::ApiError, extract::ApiJson};

/// How long one probe result is reused.
const PROBE_TTL: Duration = Duration::from_secs(10);
/// How long the TCP connect may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

static LAST: Mutex<Option<(Instant, String, bool)>> = Mutex::new(None);

/// The probe result.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmStatusDto {
    /// The configured provider protocol.
    pub provider: String,
    /// Whether the provider endpoint accepted a TCP connection.
    pub reachable: bool,
    /// The tier seats use when they name none.
    pub default_tier: String,
}

/// `host:port` of a base URL (credentials and path dropped), or `None` when it has no host.
fn authority(base_url: &str) -> Option<String> {
    let (scheme, rest) = base_url.split_once("://").unwrap_or(("http", base_url));
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    if host_port.is_empty() {
        return None;
    }
    let has_port = host_port
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    Some(if has_port {
        host_port.to_owned()
    } else if scheme.eq_ignore_ascii_case("https") {
        format!("{host_port}:443")
    } else {
        format!("{host_port}:80")
    })
}

async fn probe(address: &str) -> bool {
    matches!(
        tokio::time::timeout(PROBE_TIMEOUT, tokio::net::TcpStream::connect(address)).await,
        Ok(Ok(_))
    )
}

pub(super) async fn status(
    State(state): State<AppState>,
) -> Result<ApiJson<LlmStatusDto>, ApiError> {
    let agent = &state.settings.agent;
    let reachable = match authority(&agent.base_url) {
        None => false,
        Some(address) => {
            let cached = LAST
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .filter(|(at, key, _)| *key == address && at.elapsed() < PROBE_TTL)
                .map(|(_, _, up)| *up);
            match cached {
                Some(up) => up,
                None => {
                    let up = probe(&address).await;
                    *LAST.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((Instant::now(), address, up));
                    up
                }
            }
        }
    };
    Ok(ApiJson(LlmStatusDto {
        provider: format!("{:?}", agent.provider).to_ascii_uppercase(),
        reachable,
        default_tier: agent.default_tier.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::authority;

    #[test]
    fn authority_of_a_base_url() {
        assert_eq!(
            authority("http://localhost:11434").as_deref(),
            Some("localhost:11434")
        );
        assert_eq!(
            authority("https://api.example.com/v1").as_deref(),
            Some("api.example.com:443")
        );
        assert_eq!(
            authority("http://user:pw@host/v1").as_deref(),
            Some("host:80")
        );
        assert_eq!(authority("http://").as_deref(), None);
    }
}
