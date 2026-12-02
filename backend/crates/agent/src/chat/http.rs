//! The HTTP exchange both providers share: one pooled client, a hard time
//! budget, a bounded response body and a single jittered retry.

use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE};
use tokio::time::Instant;

use super::ChatError;
use super::config::{AgentConfig, AgentConfigError, ApiKey};

/// How much of an error response body is read and kept.
const ERROR_BODY_READ_LIMIT: usize = 2048;
const ERROR_SNIPPET_CHARS: usize = 200;
const DECODE_MESSAGE_CHARS: usize = 200;

/// Shared by every provider instance built from one [`AgentConfig`], so all
/// tiers reuse one connection pool.
#[derive(Debug, Clone)]
pub(crate) struct HttpCore {
    client: reqwest::Client,
    default_timeout: Duration,
    max_response_bytes: usize,
    retry_backoff: Duration,
}

impl HttpCore {
    pub(crate) fn new(config: &AgentConfig) -> Result<Self, AgentConfigError> {
        let client = reqwest::Client::builder()
            .connect_timeout(config.connect_timeout)
            .pool_max_idle_per_host(config.max_concurrency)
            .pool_idle_timeout(Duration::from_secs(90))
            // A redirect must never carry the prompt or the credential elsewhere.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("stellar-compact-agent")
            .build()
            .map_err(|e| AgentConfigError::HttpClient(e.without_url().to_string()))?;
        Ok(Self {
            client,
            default_timeout: config.request_timeout,
            max_response_bytes: config.max_response_bytes,
            retry_backoff: config.retry_backoff,
        })
    }

    /// POSTs `body` as JSON and returns the raw success body.
    ///
    /// The whole call — both attempts and the pause between them — fits inside
    /// `timeout` (or the configured request timeout). A retry happens at most
    /// once, only for [`ChatError::is_retryable`] failures, and only when at
    /// least as much time as the pause itself would remain afterwards.
    pub(crate) async fn post_json(
        &self,
        url: &reqwest::Url,
        api_key: Option<&ApiKey>,
        body: &serde_json::Value,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, ChatError> {
        let payload = serde_json::to_vec(body)
            .map_err(|e| ChatError::Decode(format!("request not serialisable: {e}")))?;
        let deadline = Instant::now() + timeout.unwrap_or(self.default_timeout);

        let first = self.attempt(url, api_key, &payload, deadline).await;
        let error = match first {
            Err(error) if error.is_retryable() => error,
            other => return other,
        };

        let pause = jittered(self.retry_backoff);
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining <= pause.saturating_mul(2) {
            return Err(error);
        }
        tracing::debug!(error = error.kind(), "retrying model call once");
        tokio::time::sleep(pause).await;
        self.attempt(url, api_key, &payload, deadline).await
    }

    async fn attempt(
        &self,
        url: &reqwest::Url,
        api_key: Option<&ApiKey>,
        payload: &[u8],
        deadline: Instant,
    ) -> Result<Vec<u8>, ChatError> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ChatError::Timeout);
        }
        let exchange = self.exchange(url, api_key, payload, remaining);
        match tokio::time::timeout(remaining, exchange).await {
            Ok(result) => result,
            Err(_elapsed) => Err(ChatError::Timeout),
        }
    }

    async fn exchange(
        &self,
        url: &reqwest::Url,
        api_key: Option<&ApiKey>,
        payload: &[u8],
        remaining: Duration,
    ) -> Result<Vec<u8>, ChatError> {
        let mut request = self
            .client
            .post(url.clone())
            .timeout(remaining)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json")
            .body(payload.to_vec());
        if let Some(key) = api_key.filter(|key| !key.is_empty()) {
            request = request.bearer_auth(key.expose());
        }

        let mut response = request.send().await.map_err(map_transport)?;
        let status = response.status();
        if !status.is_success() {
            let body = read_bounded(&mut response, ERROR_BODY_READ_LIMIT, true)
                .await
                .unwrap_or_default();
            return Err(ChatError::Status {
                code: status.as_u16(),
                body: snippet(&body),
            });
        }

        if response
            .content_length()
            .is_some_and(|len| len > self.max_response_bytes as u64)
        {
            return Err(ChatError::TooLarge {
                limit: self.max_response_bytes,
            });
        }
        read_bounded(&mut response, self.max_response_bytes, false).await
    }
}

/// Reads at most `limit` bytes. Past the limit: stop quietly when `truncate`,
/// otherwise fail with [`ChatError::TooLarge`]. The rest of the body is never
/// buffered — dropping the response closes the stream.
async fn read_bounded(
    response: &mut reqwest::Response,
    limit: usize,
    truncate: bool,
) -> Result<Vec<u8>, ChatError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(map_transport)? {
        let room = limit.saturating_sub(body.len());
        if chunk.len() > room {
            if truncate {
                body.extend_from_slice(&chunk[..room]);
                return Ok(body);
            }
            return Err(ChatError::TooLarge { limit });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn map_transport(error: reqwest::Error) -> ChatError {
    if error.is_timeout() {
        return ChatError::Timeout;
    }
    let connect = error.is_connect();
    // The URL is dropped from the message: it is configuration, and a base URL
    // may embed credentials.
    ChatError::Transport {
        message: clip(&error.without_url().to_string(), DECODE_MESSAGE_CHARS),
        connect,
    }
}

fn jittered(base: Duration) -> Duration {
    base.mul_f64(0.5 + fastrand::f64())
}

/// A short single-line rendering of an error body, safe for logs.
fn snippet(body: &[u8]) -> String {
    clip(&String::from_utf8_lossy(body), ERROR_SNIPPET_CHARS)
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out: String = text
        .chars()
        .take(max_chars)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.chars().nth(max_chars).is_some() {
        out.push('…');
    }
    out
}

pub(crate) fn decode_error(error: &serde_json::Error) -> ChatError {
    ChatError::Decode(clip(&error.to_string(), DECODE_MESSAGE_CHARS))
}

/// Parses and normalises a configured base URL, then appends `path`.
pub(crate) fn endpoint(base_url: &str, path: &str) -> Result<reqwest::Url, AgentConfigError> {
    let base = base_url.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(&format!("{base}/{}", path.trim_start_matches('/')))
        .map_err(|_| AgentConfigError::InvalidBaseUrl)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(AgentConfigError::InvalidBaseUrl);
    }
    Ok(url)
}

/// Per-instance call defaults a provider applies when the request leaves a
/// knob unset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CallDefaults {
    pub(crate) temperature: f64,
    pub(crate) max_output_tokens: u32,
}

impl CallDefaults {
    pub(crate) const fn of(config: &AgentConfig) -> Self {
        Self {
            temperature: config.temperature,
            max_output_tokens: config.max_output_tokens,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_joins_and_validates() {
        assert_eq!(
            endpoint("http://localhost:11434/", "/api/chat")
                .unwrap()
                .as_str(),
            "http://localhost:11434/api/chat"
        );
        assert_eq!(
            endpoint(" https://api.example.com/v1 ", "chat/completions")
                .unwrap()
                .as_str(),
            "https://api.example.com/v1/chat/completions"
        );
        for bad in [
            "",
            "localhost:11434",
            "ftp://host/x",
            "not a url",
            "/relative",
        ] {
            assert_eq!(
                endpoint(bad, "api/chat"),
                Err(AgentConfigError::InvalidBaseUrl),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn snippets_are_single_line_and_bounded() {
        let body = format!("line one\r\nline two\t{}", "x".repeat(500));
        let s = snippet(body.as_bytes());
        assert!(!s.contains('\n') && !s.contains('\r') && !s.contains('\t'));
        assert_eq!(s.chars().count(), ERROR_SNIPPET_CHARS + 1);
        assert!(s.ends_with('…'));
        assert_eq!(snippet(b"short"), "short");
    }

    #[test]
    fn jitter_stays_within_half_to_one_and_a_half() {
        let base = Duration::from_millis(200);
        for _ in 0..200 {
            let d = jittered(base);
            assert!(d >= Duration::from_millis(100) && d <= Duration::from_millis(300));
        }
    }
}
