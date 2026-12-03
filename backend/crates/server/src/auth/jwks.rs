//! Keeps the verification keys of an external issuer fresh: fetches `auth.jwks_url` at boot,
//! then every `auth.jwks_refresh`, and early (rate-limited) when a token names a key id the
//! server does not hold yet — a key rotation at the issuer.
//!
//! A failed fetch keeps the keys already loaded. Until the first successful fetch every token
//! is invalid and the `auth-keys` readiness check reports not ready.

use std::{sync::Arc, time::Duration};

use tokio_util::sync::CancellationToken;

use super::jwt::JwtService;
use crate::health::ReadinessCheck;

/// Largest JWKS document accepted.
const MAX_JWKS_BYTES: usize = 256 * 1024;
/// Deadline of one fetch.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Delay between attempts while no key has been loaded yet.
const BOOT_RETRY: Duration = Duration::from_secs(5);
/// Minimum spacing of fetches triggered by unknown key ids.
const MIN_EARLY_REFRESH: Duration = Duration::from_secs(30);

/// Fetches `url` and returns the body (bounded, UTF-8).
async fn fetch(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let mut response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("the issuer answered {}", response.status()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("reading the response failed: {e}"))?
    {
        if body.len() + chunk.len() > MAX_JWKS_BYTES {
            return Err(format!("the JWKS document exceeds {MAX_JWKS_BYTES} bytes"));
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| "the JWKS document is not UTF-8".to_owned())
}

/// One fetch-and-install round.
///
/// # Errors
/// A log-safe message; the key set is unchanged.
pub async fn refresh_once(
    client: &reqwest::Client,
    jwt: &JwtService,
    url: &str,
) -> Result<usize, String> {
    let document = fetch(client, url).await?;
    jwt.set_jwks(&document)
}

/// Spawns the refresh loop; it runs until `shutdown`.
pub fn spawn_refresh(
    jwt: Arc<JwtService>,
    url: String,
    every: Duration,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = match reqwest::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .connect_timeout(FETCH_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(2))
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                tracing::error!(%error, "the JWKS client could not be built; no token will verify");
                return;
            }
        };
        let mut last_fetch = tokio::time::Instant::now();
        loop {
            let wait = match refresh_once(&client, &jwt, &url).await {
                Ok(keys) => {
                    tracing::info!(keys, "JWKS loaded");
                    every
                }
                Err(error) => {
                    tracing::warn!(%error, keys = jwt.key_count(), "JWKS refresh failed; keeping the current keys");
                    if jwt.key_count() == 0 {
                        BOOT_RETRY
                    } else {
                        every
                    }
                }
            };
            last_fetch = last_fetch.max(tokio::time::Instant::now());
            let early = async {
                jwt.unknown_key_seen().await;
                tokio::time::sleep_until(last_fetch + MIN_EARLY_REFRESH).await;
            };
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = tokio::time::sleep(wait) => {}
                () = early => {}
            }
        }
    })
}

/// Ready once at least one verification key is loaded.
#[derive(Debug)]
pub struct KeysReady(pub Arc<JwtService>);

#[async_trait::async_trait]
impl ReadinessCheck for KeysReady {
    async fn check(&self) -> Result<(), String> {
        if self.0.key_count() > 0 {
            Ok(())
        } else {
            Err("no token verification key is loaded yet".to_owned())
        }
    }
}
