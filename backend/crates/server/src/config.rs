//! Typed server configuration.
//!
//! Layering (later wins):
//!
//! 1. built-in defaults ([`Settings::default`]),
//! 2. an optional TOML file — the path in `STELLAR_CONFIG` (must exist when set), otherwise
//!    `config/default.toml` relative to the working directory when present,
//! 3. environment variables `STELLAR_*` with `__` as the nesting separator
//!    (`STELLAR_AUTH__JWT_SECRET` → `auth.jwt_secret`).
//!
//! Durations are humantime strings (`"5s"`, `"12h"`, `"250ms"`). Secrets are wrapped in
//! [`Secret`], which never prints its content.

use std::{fmt, net::SocketAddr, path::PathBuf, time::Duration};

use figment::{
    Figment,
    providers::{Env, Format, Toml},
};
use serde::Deserialize;

/// The well-known development JWT secret (identical to the former Spring default). It is only
/// ever used when `auth.dev_login = true` and no secret is configured.
pub const DEV_JWT_SECRET: &str = "dev-only-insecure-stellar-compact-jwt-secret-change-me";

/// Minimum HS256 key length (bytes) accepted outside dev mode.
pub const MIN_JWT_SECRET_BYTES: usize = 32;

/// Largest seed magnitude that survives a JSON number (2^53 − 1).
pub const MAX_SAFE_SEED: u64 = (1 << 53) - 1;

/// Environment variable naming an explicit TOML config file.
pub const CONFIG_PATH_ENV: &str = "STELLAR_CONFIG";

/// Environment prefix for overrides.
pub const ENV_PREFIX: &str = "STELLAR_";

const DEFAULT_CONFIG_FILE: &str = "config/default.toml";

/// A configuration value that must never be logged. `Debug` prints `[REDACTED]`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// Wraps a secret value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret content. Call sites must never log the result.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Configuration failures (loading or validation). The process must not start on any of these.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The layered sources could not be read or did not match the typed schema.
    #[error("configuration could not be loaded: {0}")]
    Load(String),
    /// The configuration parsed but is not acceptable.
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

/// Root settings object.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// HTTP listener and middleware limits.
    pub server: ServerSettings,
    /// JWT / dev login.
    pub auth: AuthSettings,
    /// PostgreSQL (absent ⇒ in-memory store).
    pub database: DatabaseSettings,
    /// Tick cadence and per-phase deadlines.
    pub tick: TickSettings,
    /// LLM provider (pure configuration — provider neutrality).
    pub agent: AgentSettings,
    /// Optional self-starting demo match.
    pub demo: DemoSettings,
    /// Tile cache.
    pub tiles: TileSettings,
    /// Logging.
    pub log: LogSettings,
    /// STOMP-over-WebSocket limits.
    pub stomp: StompSettings,
    /// Match service limits (running cap, creation rate, tick-interval bounds, retries).
    pub matches: MatchSettings,
    /// Per-client HTTP request rate limits.
    pub rate_limit: RateLimitSettings,
    /// Where (and whether) `/metrics` is served.
    pub metrics: MetricsSettings,
    /// What spectators see, and how late.
    pub spectator: SpectatorSettings,
    /// Sovereign display-name rules.
    pub names: NameSettings,
}

/// `server.*`
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerSettings {
    /// Listen address. Loopback by default; a deployment sets it (the container image sets
    /// `0.0.0.0:8080`).
    pub bind: SocketAddr,
    /// Exact origins allowed by CORS; `"*"` allows any origin; empty disables CORS.
    pub cors_allowed_origins: Vec<String>,
    /// Directory of the built Angular app (served with SPA fallback) when set.
    pub static_dir: Option<PathBuf>,
    /// Per-request handler deadline.
    #[serde(with = "humantime_serde")]
    pub request_timeout: Duration,
    /// Maximum accepted request body size.
    pub max_body_bytes: usize,
    /// How long shutdown waits for in-flight requests and live sessions to drain.
    #[serde(with = "humantime_serde")]
    pub shutdown_grace: Duration,
    /// Reverse proxies whose `X-Forwarded-For` is honoured: exact IPs or CIDR blocks
    /// (`10.0.0.0/8`). Empty (the default) ⇒ the header is never read and the client address
    /// is always the TCP peer.
    pub trusted_proxies: Vec<String>,
    /// Set when TLS is terminated in front of this server (a proxy or load balancer): enables
    /// `Strict-Transport-Security`. Never sent otherwise.
    pub tls_terminated: bool,
    /// `max-age` of `Strict-Transport-Security` (only with `tls_terminated`).
    #[serde(with = "humantime_serde")]
    pub hsts_max_age: Duration,
    /// Sends a `Content-Security-Policy` with the SPA and every other response.
    pub csp_enabled: bool,
    /// Extra `connect-src` sources of the SPA policy (e.g. an API or WebSocket origin that is
    /// not the page's own). The page's own origin, `ws://` and `wss://` forms included, is
    /// always allowed.
    pub csp_connect_src: Vec<String>,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 8080)),
            cors_allowed_origins: Vec::new(),
            static_dir: None,
            request_timeout: Duration::from_secs(30),
            max_body_bytes: 1024 * 1024,
            shutdown_grace: Duration::from_secs(10),
            trusted_proxies: Vec::new(),
            tls_terminated: false,
            hsts_max_age: Duration::from_secs(365 * 24 * 60 * 60),
            csp_enabled: true,
            csp_connect_src: Vec::new(),
        }
    }
}

/// The signature algorithm access tokens must carry. It is selected by configuration only:
/// a token's own `alg` header never chooses the verification path (no algorithm confusion).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum JwtAlgorithm {
    /// HMAC-SHA256 with the shared `auth.jwt_secret` (the default; the server can mint).
    #[serde(rename = "HS256", alias = "hs256")]
    Hs256,
    /// RSA PKCS#1 v1.5 with SHA-256, verified with a configured public key / JWKS.
    #[serde(rename = "RS256", alias = "rs256")]
    Rs256,
    /// ECDSA P-256 with SHA-256, verified with a configured public key / JWKS.
    #[serde(rename = "ES256", alias = "es256")]
    Es256,
    /// Ed25519, verified with a configured public key / JWKS.
    #[serde(rename = "EdDSA", alias = "eddsa", alias = "EDDSA")]
    EdDsa,
}

impl JwtAlgorithm {
    /// Whether tokens are verified with a public key (issued by an external identity provider).
    #[must_use]
    pub const fn is_asymmetric(self) -> bool {
        !matches!(self, Self::Hs256)
    }
}

/// `auth.*`
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthSettings {
    /// HS256 signing secret. Required (≥ 32 bytes, not the dev placeholder) unless `dev_login`
    /// or an asymmetric `algorithm`.
    pub jwt_secret: Option<Secret>,
    /// Signature algorithm of accepted tokens: `HS256` (default), `RS256`, `ES256`, `EdDSA`.
    pub algorithm: JwtAlgorithm,
    /// PEM public key (SPKI `BEGIN PUBLIC KEY`) verifying externally issued tokens.
    pub public_key_pem: Option<String>,
    /// Path of a PEM public key file (read once at boot).
    pub public_key_file: Option<PathBuf>,
    /// Path of a JWKS document (the issuer's published key set, read once at boot).
    pub jwks_file: Option<PathBuf>,
    /// URL of the issuer's JWKS document (fetched at boot and every `jwks_refresh`).
    pub jwks_url: Option<String>,
    /// How often `jwks_url` is fetched again.
    #[serde(with = "humantime_serde")]
    pub jwks_refresh: Duration,
    /// `aud` a token must carry (checked only when set).
    pub audience: Option<String>,
    /// The claim that names the principal (`sub` by default; e.g. `preferred_username`).
    pub principal_claim: String,
    /// Principals with the operator role: may prebake tiles and control matches that have no
    /// creator (the demo match). Only a verified token grants it.
    pub admin_principals: Vec<String>,
    /// Allows `dev_login` on a listener that is not loopback-only. Off by default: the server
    /// refuses to boot with the password-less login reachable from other hosts.
    pub dev_login_allow_public: bool,
    /// `iss` claim minted and required.
    pub issuer: String,
    /// Token lifetime.
    #[serde(with = "humantime_serde")]
    pub ttl: Duration,
    /// Enables the username-only dev login and the `X-Owner-Token` stand-in.
    pub dev_login: bool,
    /// When `true` (the default) every mutating endpoint — create/start/pause/resume a match,
    /// attach/patch a Sovereign configuration, prebake — requires an authenticated principal
    /// (`401` otherwise). A development profile may set it to `false` to allow anonymous
    /// match creation and lifecycle control; seat ownership always needs a principal.
    pub require_login_for_writes: bool,
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self {
            jwt_secret: None,
            algorithm: JwtAlgorithm::Hs256,
            public_key_pem: None,
            public_key_file: None,
            jwks_file: None,
            jwks_url: None,
            jwks_refresh: Duration::from_secs(600),
            audience: None,
            principal_claim: "sub".to_owned(),
            admin_principals: Vec::new(),
            dev_login_allow_public: false,
            issuer: "stellar-compact-dev".to_owned(),
            ttl: Duration::from_secs(12 * 60 * 60),
            dev_login: false,
            require_login_for_writes: true,
        }
    }
}

impl AuthSettings {
    /// Whether `principal` holds the operator role (`auth.admin_principals`).
    #[must_use]
    pub fn is_admin(&self, principal: &str) -> bool {
        self.admin_principals.iter().any(|admin| admin == principal)
    }

    /// The secret actually used for signing (HS256 only); see the type docs.
    #[must_use]
    pub fn effective_secret(&self) -> Option<Secret> {
        match &self.jwt_secret {
            Some(secret) if !secret.expose().is_empty() => Some(secret.clone()),
            _ if self.dev_login => Some(Secret::new(DEV_JWT_SECRET)),
            _ => None,
        }
    }
}

/// `database.*`
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DatabaseSettings {
    /// PostgreSQL URL (may embed a password, hence [`Secret`]). Absent ⇒ in-memory store.
    pub url: Option<Secret>,
    /// Pool size.
    pub max_connections: u32,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            url: None,
            max_connections: 10,
        }
    }
}

/// `tick.*`
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TickSettings {
    /// Wall-clock cadence between ticks.
    #[serde(with = "humantime_serde")]
    pub interval: Duration,
    /// Shared deadline of the negotiation phase.
    #[serde(with = "humantime_serde")]
    pub negotiation_timeout: Duration,
    /// Shared deadline of the action phase.
    #[serde(with = "humantime_serde")]
    pub action_timeout: Duration,
    /// Negotiation rounds per tick.
    pub negotiation_rounds: u32,
    /// Most negotiation messages one recipient's inbox holds.
    pub inbox_max_messages: usize,
    /// Most messages one sender may put into one recipient's inbox per tick.
    pub inbox_max_messages_per_sender: usize,
    /// Total text budget of one recipient's inbox, in characters (UTF-16 units). When the
    /// senders together exceed it, each sender is trimmed to a fair share.
    pub inbox_max_chars: usize,
}

impl Default for TickSettings {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(5),
            negotiation_timeout: Duration::from_secs(3),
            action_timeout: Duration::from_secs(8),
            negotiation_rounds: 1,
            inbox_max_messages: 64,
            inbox_max_messages_per_sender: 4,
            inbox_max_chars: 4000,
        }
    }
}

/// Which chat-completion wire protocol to speak. Pure configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentProvider {
    /// Local Ollama (default).
    Ollama,
    /// Any OpenAI-compatible endpoint.
    Openai,
}

/// `agent.models.*` — model name per reasoning tier.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentModels {
    /// Cheap/fast tier.
    pub small: String,
    /// Default tier.
    pub medium: String,
    /// Most capable tier.
    pub large: String,
}

impl Default for AgentModels {
    fn default() -> Self {
        Self {
            small: "llama3.2".to_owned(),
            medium: "llama3.2".to_owned(),
            large: "llama3.2".to_owned(),
        }
    }
}

/// `agent.*`
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentSettings {
    /// Provider protocol.
    pub provider: AgentProvider,
    /// Provider base URL.
    pub base_url: String,
    /// Provider API key (optional; never logged).
    pub api_key: Option<Secret>,
    /// Model routing.
    pub models: AgentModels,
    /// Per-call HTTP deadline.
    #[serde(with = "humantime_serde")]
    pub request_timeout: Duration,
    /// Sampling temperature.
    pub temperature: f64,
    /// Output token cap.
    pub max_output_tokens: u32,
    /// Tier used by seats that do not name one: `SMALL`, `MEDIUM` or `LARGE`.
    pub default_tier: String,
    /// TCP/TLS connect timeout of the provider client.
    #[serde(with = "humantime_serde")]
    pub connect_timeout: Duration,
    /// Maximum model calls in flight across all tiers and matches.
    pub max_concurrency: usize,
    /// Maximum model calls one match may have in flight, so a single match can never hold
    /// every slot of `max_concurrency`.
    pub max_concurrency_per_match: usize,
    /// Upper bound on one provider response body, in bytes.
    pub max_response_bytes: usize,
    /// Base delay before the transport's single retry.
    #[serde(with = "humantime_serde")]
    pub retry_backoff: Duration,
    /// Prompt budget in (estimated) tokens; `0` disables the budget.
    pub prompt_max_tokens: u32,
    /// Characters per token assumed by the prompt-size estimate.
    pub prompt_chars_per_token: u32,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            provider: AgentProvider::Ollama,
            base_url: "http://localhost:11434".to_owned(),
            api_key: None,
            models: AgentModels::default(),
            request_timeout: Duration::from_secs(20),
            temperature: 0.7,
            max_output_tokens: 1024,
            default_tier: "SMALL".to_owned(),
            connect_timeout: Duration::from_secs(5),
            max_concurrency: 4,
            max_concurrency_per_match: 2,
            max_response_bytes: 1024 * 1024,
            retry_backoff: Duration::from_millis(250),
            prompt_max_tokens: 8192,
            prompt_chars_per_token: 4,
        }
    }
}

impl AgentSettings {
    /// The agent runtime's configuration. Pure mapping: provider, endpoint and model names
    /// stay configuration, never code.
    ///
    /// # Errors
    /// [`ConfigError::Invalid`] when the tier name does not parse.
    pub fn agent_config(&self) -> Result<stellar_agent::chat::AgentConfig, ConfigError> {
        use stellar_agent::{
            chat::{AgentConfig, ApiKey, ProviderKind, TierModels},
            prompt::PromptBudget,
        };
        let default_tier = self.default_tier.parse().map_err(|_| {
            ConfigError::Invalid("agent.default_tier must be SMALL, MEDIUM or LARGE".to_owned())
        })?;
        Ok(AgentConfig {
            provider: match self.provider {
                AgentProvider::Ollama => ProviderKind::Ollama,
                AgentProvider::Openai => ProviderKind::OpenAiCompat,
            },
            base_url: self.base_url.clone(),
            api_key: self
                .api_key
                .as_ref()
                .map(|key| ApiKey::new(key.expose()))
                .filter(|key| !key.is_empty()),
            models: TierModels {
                small: self.models.small.clone(),
                medium: self.models.medium.clone(),
                large: self.models.large.clone(),
            },
            default_tier,
            request_timeout: self.request_timeout,
            connect_timeout: self.connect_timeout,
            temperature: self.temperature,
            max_output_tokens: self.max_output_tokens,
            max_concurrency: self.max_concurrency,
            max_response_bytes: self.max_response_bytes,
            retry_backoff: self.retry_backoff,
            prompt: PromptBudget {
                max_tokens: self.prompt_max_tokens,
                chars_per_token: self.prompt_chars_per_token,
            },
        })
    }
}

/// `matches.*` — bounds of the match service.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MatchSettings {
    /// Maximum matches ticking at once on this instance (start/resume beyond it → `429`).
    pub max_running: usize,
    /// Matches one principal (or one client address, when anonymous) may create per minute.
    pub create_per_minute: u32,
    /// Lower clamp of a match's `tickIntervalMs`.
    #[serde(with = "humantime_serde")]
    pub min_tick_interval: Duration,
    /// Upper clamp of a match's `tickIntervalMs`.
    #[serde(with = "humantime_serde")]
    pub max_tick_interval: Duration,
    /// A match without a running loop is dropped from memory after this long without a
    /// read (it stays readable through the store).
    #[serde(with = "humantime_serde")]
    pub idle_evict_after: Duration,
    /// Matches the in-memory store keeps (oldest finished ones are dropped first).
    pub memory_store_max_games: usize,
    /// A `KEYFRAME` snapshot is kept every this many ticks (`0` = never) so replay can seek.
    pub keyframe_interval: u32,
    /// Attempts for one tick commit that keeps failing transiently, before the match pauses.
    pub commit_attempts: u32,
    /// First back-off between commit attempts (doubles each time).
    #[serde(with = "humantime_serde")]
    pub commit_backoff: Duration,
    /// Cap of the commit back-off.
    #[serde(with = "humantime_serde")]
    pub commit_backoff_max: Duration,
    /// Replay frames cached across matches.
    pub replay_cache_frames: usize,
    /// Replay folds allowed to run at once.
    pub replay_concurrency: usize,
    /// Replay folds one client (principal, else client address) may have queued or running.
    pub replay_folds_per_client: usize,
    /// Matches one principal may have `RUNNING` at once (start/resume beyond it → `429`).
    pub max_running_per_principal: usize,
    /// Unfinished matches (`CREATED`…`PAUSED`) one principal may have created.
    pub max_unfinished_per_principal: usize,
    /// `LLM` seats across the unfinished matches one principal created.
    pub max_llm_seats_per_principal: usize,
    /// A match that never started (`CREATED`/`LOBBY`) or sits `PAUSED` is archived after this
    /// long without any change (`0s` = never).
    #[serde(with = "humantime_serde")]
    pub idle_archive_after: Duration,
}

impl Default for MatchSettings {
    fn default() -> Self {
        Self {
            max_running: 64,
            create_per_minute: 30,
            min_tick_interval: Duration::from_millis(50),
            max_tick_interval: Duration::from_secs(600),
            idle_evict_after: Duration::from_secs(600),
            memory_store_max_games: 512,
            keyframe_interval: 64,
            commit_attempts: 5,
            commit_backoff: Duration::from_millis(100),
            commit_backoff_max: Duration::from_secs(2),
            replay_cache_frames: 512,
            replay_concurrency: 2,
            replay_folds_per_client: 1,
            max_running_per_principal: 4,
            max_unfinished_per_principal: 16,
            max_llm_seats_per_principal: 16,
            idle_archive_after: Duration::from_secs(7 * 24 * 60 * 60),
        }
    }
}

/// Largest accepted `spectator.delay_ticks`: every running match keeps that many resolved
/// states in memory, and a restart re-resolves that many ticks per unfinished match.
pub const MAX_SPECTATOR_DELAY_TICKS: u32 = 1024;

/// `spectator.*` — the public (spectator) projection of a match.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpectatorSettings {
    /// Ticks by which everything public about an unfinished match lags the authoritative
    /// state (`0` = live). Owner-only views are never delayed; a concluded match is public
    /// in full.
    pub delay_ticks: u32,
}

/// Most entries of `names.reserved_words`.
pub const MAX_RESERVED_WORDS: usize = 256;

/// `names.*` — rules for the display names seat owners give their Sovereigns.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NameSettings {
    /// Words a display name may not contain as a whole word (compared case-insensitively
    /// after compatibility normalisation). Letters and digits only.
    pub reserved_words: Vec<String>,
}

impl Default for NameSettings {
    fn default() -> Self {
        Self {
            reserved_words: [
                "admin",
                "administrator",
                "moderator",
                "operator",
                "official",
                "system",
                "server",
                "engine",
                "referee",
                "spectator",
                "stellar",
            ]
            .map(str::to_owned)
            .to_vec(),
        }
    }
}

/// `demo.*`
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DemoSettings {
    /// Start a demo match on boot.
    pub autostart: bool,
    /// Seats in the demo match.
    pub faction_count: u32,
    /// Balance profile name.
    pub balance_profile: String,
    /// Game seed (at most 2^53 − 1 so it survives JSON).
    pub seed: u64,
    /// Tick cadence of the demo match; absent ⇒ `tick.interval`.
    #[serde(default, with = "humantime_serde::option")]
    pub tick_interval: Option<Duration>,
}

impl Default for DemoSettings {
    fn default() -> Self {
        Self {
            autostart: false,
            faction_count: 4,
            balance_profile: "small-default".to_owned(),
            seed: 42,
            tick_interval: None,
        }
    }
}

/// `tiles.*`
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TileSettings {
    /// Maximum cached tiles (memory is `O(capacity)`, never `O(catalog)`).
    pub cache_capacity: usize,
    /// Most tile generations queued or running at once; a miss beyond it is `503` with
    /// `Retry-After` instead of an unbounded backlog.
    pub max_pending_generations: usize,
    /// The `Retry-After` of that `503`.
    #[serde(with = "humantime_serde")]
    pub busy_retry_after: Duration,
}

impl Default for TileSettings {
    fn default() -> Self {
        Self {
            cache_capacity: 4096,
            max_pending_generations: 256,
            busy_retry_after: Duration::from_secs(1),
        }
    }
}

/// `rate_limit.*` — per-client-address token buckets in front of every route.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RateLimitSettings {
    /// Turns the limiter on.
    pub enabled: bool,
    /// Sustained requests per second per client address (everything but tiles).
    pub requests_per_second: u32,
    /// Burst allowance per client address.
    pub burst: u32,
    /// Sustained tile / system-detail requests per second per client address (a map viewport
    /// is many small cacheable requests, so this budget is much larger).
    pub tile_requests_per_second: u32,
    /// Tile burst allowance per client address.
    pub tile_burst: u32,
    /// Distinct client addresses tracked at once. Beyond it, the least recently seen bucket
    /// is recycled — the limiter never locks everyone out because its table is full.
    pub max_keys: usize,
}

impl Default for RateLimitSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            requests_per_second: 30,
            burst: 120,
            tile_requests_per_second: 300,
            tile_burst: 1200,
            max_keys: 100_000,
        }
    }
}

/// `metrics.*` — `/metrics` is **not** served unless one of these is set.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MetricsSettings {
    /// A separate listener that serves only `GET /metrics` (e.g. `127.0.0.1:9464`).
    pub bind: Option<SocketAddr>,
    /// When set, `GET /metrics` on the main listener answers requests carrying
    /// `Authorization: Bearer <token>` (and `404` for everyone else).
    pub token: Option<Secret>,
}

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// One JSON object per line (production).
    Json,
    /// Human-readable (development).
    Pretty,
}

/// `log.*`
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogSettings {
    /// Output format.
    pub format: LogFormat,
    /// A `tracing` filter directive, e.g. `info` or `info,stellar_server=debug`.
    /// `RUST_LOG`, when set, takes precedence.
    pub level: String,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            format: LogFormat::Json,
            level: "info".to_owned(),
        }
    }
}

/// `stomp.*` — every bound of the live-stream transport.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StompSettings {
    /// Server heart-beat: how often the server can send and wants to receive (0 disables).
    #[serde(with = "humantime_serde")]
    pub heartbeat: Duration,
    /// The client must send CONNECT within this window after the upgrade.
    #[serde(with = "humantime_serde")]
    pub connect_timeout: Duration,
    /// A single socket write may not take longer than this.
    #[serde(with = "humantime_serde")]
    pub write_timeout: Duration,
    /// Maximum size of one inbound STOMP frame / WebSocket message.
    pub max_frame_bytes: usize,
    /// Maximum subscriptions per session.
    pub max_subscriptions: usize,
    /// Maximum concurrently connected sessions (further upgrades get 503).
    pub max_sessions: usize,
    /// Per-session outbound queue length (messages).
    pub session_queue_capacity: usize,
    /// A session whose queue overflowed this many consecutive times is disconnected.
    pub max_consecutive_drops: u32,
    /// Sustained inbound frames per second per session.
    pub inbound_frames_per_second: u32,
    /// Inbound frame burst allowance per session.
    pub inbound_burst: u32,
    /// A session that sends nothing at all (no frame, heart-beat or WebSocket pong) for this
    /// long is closed — whatever heart-beat it negotiated, `0,0` included. The server pings
    /// sessions without client heart-beats so a live but quiet client stays connected.
    #[serde(with = "humantime_serde")]
    pub idle_timeout: Duration,
    /// Maximum concurrent sessions from one client address.
    pub max_sessions_per_ip: usize,
    /// Maximum concurrent sessions of one authenticated principal.
    pub max_sessions_per_principal: usize,
    /// Maximum concurrent anonymous (spectator) sessions — a pool smaller than
    /// `max_sessions`, so anonymous connections can never crowd out authenticated owners.
    pub max_anonymous_sessions: usize,
}

impl Default for StompSettings {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_secs(10),
            connect_timeout: Duration::from_secs(10),
            write_timeout: Duration::from_secs(10),
            max_frame_bytes: 64 * 1024,
            max_subscriptions: 64,
            max_sessions: 10_000,
            session_queue_capacity: 256,
            max_consecutive_drops: 256,
            inbound_frames_per_second: 20,
            inbound_burst: 100,
            idle_timeout: Duration::from_secs(60),
            max_sessions_per_ip: 32,
            max_sessions_per_principal: 16,
            max_anonymous_sessions: 8000,
        }
    }
}

impl Settings {
    /// Loads the layered configuration from the process environment (see module docs).
    ///
    /// # Errors
    /// [`ConfigError::Load`] when a source is unreadable or does not match the schema.
    pub fn load() -> Result<Self, ConfigError> {
        let explicit = std::env::var_os(CONFIG_PATH_ENV).map(PathBuf::from);
        let file = match explicit {
            Some(path) => {
                if !path.is_file() {
                    return Err(ConfigError::Load(format!(
                        "{CONFIG_PATH_ENV} points to '{}', which is not a readable file",
                        path.display()
                    )));
                }
                Some(path)
            }
            None => {
                let default = PathBuf::from(DEFAULT_CONFIG_FILE);
                default.is_file().then_some(default)
            }
        };
        let mut figment = Figment::new();
        if let Some(path) = file {
            figment = figment.merge(Toml::file_exact(path));
        }
        figment = figment.merge(Self::env_provider(Env::prefixed(ENV_PREFIX)));
        Self::from_figment(&figment)
    }

    /// Loads from an in-memory TOML document plus explicit `(name, value)` environment pairs
    /// (names include the `STELLAR_` prefix). Used by tests and tooling; the process
    /// environment is not consulted.
    ///
    /// # Errors
    /// [`ConfigError::Load`] when the sources do not match the schema.
    pub fn from_sources(toml: &str, env: &[(&str, &str)]) -> Result<Self, ConfigError> {
        let mut figment = Figment::new().merge(Toml::string(toml));
        for (name, value) in env {
            let Some(stripped) = strip_prefix_ignore_case(name, ENV_PREFIX) else {
                continue;
            };
            if stripped.eq_ignore_ascii_case("CONFIG") {
                continue;
            }
            // Same mapping the `Env` provider applies: lower-case, `__` nests, values are
            // parsed leniently (bool / number / array / string).
            let key = stripped.to_ascii_lowercase().replace("__", ".");
            let parsed: figment::value::Value = value
                .parse()
                .unwrap_or_else(|_| figment::value::Value::from(*value));
            figment = figment.merge((key, parsed));
        }
        Self::from_figment(&figment)
    }

    fn env_provider(env: Env) -> Env {
        // STELLAR_CONFIG selects the file; it is not itself a setting.
        env.ignore(&["CONFIG"]).split("__")
    }

    fn from_figment(figment: &Figment) -> Result<Self, ConfigError> {
        figment
            .extract::<Self>()
            .map_err(|e| ConfigError::Load(e.to_string()))
    }

    /// Refuses configurations that must not boot.
    ///
    /// # Errors
    /// [`ConfigError::Invalid`] describing the first problem found. The message never contains
    /// a secret value.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |msg: &str| Err(ConfigError::Invalid(msg.to_owned()));

        if self.auth.dev_login
            && !self.server.bind.ip().is_loopback()
            && !self.auth.dev_login_allow_public
        {
            return invalid(
                "auth.dev_login is on but server.bind is not a loopback address: anyone who can \
                 reach the port could log in as any user. Bind to 127.0.0.1, or set \
                 STELLAR_AUTH__DEV_LOGIN_ALLOW_PUBLIC=true if the port is not publicly reachable",
            );
        }
        if self.auth.algorithm.is_asymmetric() {
            if self.auth.dev_login {
                return invalid(
                    "auth.dev_login mints HS256 tokens and cannot be combined with an asymmetric \
                     auth.algorithm",
                );
            }
            let sources = [
                self.auth.public_key_pem.is_some(),
                self.auth.public_key_file.is_some(),
                self.auth.jwks_file.is_some(),
                self.auth.jwks_url.is_some(),
            ]
            .iter()
            .filter(|set| **set)
            .count();
            if sources != 1 {
                return invalid(
                    "an asymmetric auth.algorithm needs exactly one key source: \
                     auth.public_key_pem, auth.public_key_file, auth.jwks_file or auth.jwks_url",
                );
            }
            if let Some(url) = &self.auth.jwks_url
                && !(url.starts_with("https://") || url.starts_with("http://"))
            {
                return invalid("auth.jwks_url must be an http(s) URL");
            }
            if self.auth.jwks_refresh < Duration::from_secs(10) {
                return invalid("auth.jwks_refresh must be at least 10s");
            }
        } else if self.auth.public_key_pem.is_some()
            || self.auth.public_key_file.is_some()
            || self.auth.jwks_file.is_some()
            || self.auth.jwks_url.is_some()
        {
            return invalid(
                "auth.public_key_* / auth.jwks_* are set but auth.algorithm is HS256; set \
                 auth.algorithm to RS256, ES256 or EdDSA to verify externally issued tokens",
            );
        }
        if self.auth.principal_claim.trim().is_empty() {
            return invalid("auth.principal_claim must not be blank");
        }
        if self
            .auth
            .audience
            .as_deref()
            .is_some_and(|a| a.trim().is_empty())
        {
            return invalid("auth.audience must not be blank when set");
        }
        if self
            .auth
            .admin_principals
            .iter()
            .any(|p| p.trim().is_empty())
        {
            return invalid("auth.admin_principals must not contain a blank name");
        }

        if !self.auth.dev_login && !self.auth.algorithm.is_asymmetric() {
            let secret = self
                .auth
                .jwt_secret
                .as_ref()
                .map(Secret::expose)
                .unwrap_or_default();
            if secret.is_empty() {
                return invalid(
                    "auth.jwt_secret (STELLAR_AUTH__JWT_SECRET) is required when auth.dev_login \
                     is false; set a random secret of at least 32 bytes, or set \
                     STELLAR_AUTH__DEV_LOGIN=true for local development",
                );
            }
            if secret == DEV_JWT_SECRET {
                return invalid(
                    "auth.jwt_secret is the well-known development placeholder; refusing to \
                     start with auth.dev_login=false",
                );
            }
            if secret.len() < MIN_JWT_SECRET_BYTES {
                return invalid("auth.jwt_secret must be at least 32 bytes long");
            }
        }
        if self.auth.issuer.trim().is_empty() {
            return invalid("auth.issuer must not be blank");
        }
        if self.auth.ttl.is_zero() {
            return invalid("auth.ttl must be greater than zero");
        }
        if self.server.request_timeout.is_zero() {
            return invalid("server.request_timeout must be greater than zero");
        }
        if self.server.max_body_bytes == 0 {
            return invalid("server.max_body_bytes must be greater than zero");
        }
        if let Some(bad) = self
            .server
            .trusted_proxies
            .iter()
            .find(|entry| entry.parse::<crate::net::IpNet>().is_err())
        {
            return Err(ConfigError::Invalid(format!(
                "server.trusted_proxies: '{bad}' is not an IP address or CIDR block"
            )));
        }
        if self.server.tls_terminated && self.server.hsts_max_age.is_zero() {
            return invalid("server.hsts_max_age must be greater than zero");
        }
        if self.server.csp_connect_src.iter().any(|source| {
            source.is_empty()
                || source.bytes().any(|b| {
                    b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b';' | b',')
                })
        }) {
            return invalid("server.csp_connect_src entries must be single CSP source expressions");
        }
        if self
            .metrics
            .token
            .as_ref()
            .is_some_and(|t| t.expose().len() < 16)
        {
            return invalid("metrics.token must be at least 16 characters long");
        }
        let r = &self.rate_limit;
        if r.enabled
            && (r.requests_per_second == 0
                || r.burst == 0
                || r.tile_requests_per_second == 0
                || r.tile_burst == 0
                || r.max_keys == 0)
        {
            return invalid("rate_limit.* values must all be at least 1 when rate_limit.enabled");
        }
        if self
            .server
            .cors_allowed_origins
            .iter()
            .any(|o| o != "*" && http::HeaderValue::from_str(o).is_err())
        {
            return invalid(
                "server.cors_allowed_origins contains a value that is not a valid origin",
            );
        }
        if self.database.max_connections == 0 {
            return invalid("database.max_connections must be at least 1");
        }
        if self.tick.interval.is_zero() {
            return invalid("tick.interval must be greater than zero");
        }
        if self.agent.base_url.trim().is_empty() {
            return invalid("agent.base_url must not be blank");
        }
        if !(0.0..=2.0).contains(&self.agent.temperature) {
            return invalid("agent.temperature must be within 0.0..=2.0");
        }
        if self.demo.autostart && self.demo.faction_count < 2 {
            return invalid("demo.faction_count must be at least 2 when demo.autostart is on");
        }
        if self.demo.seed > MAX_SAFE_SEED {
            return invalid("demo.seed must be at most 2^53 - 1");
        }
        if self
            .agent
            .default_tier
            .parse::<stellar_agent::chat::ModelTier>()
            .is_err()
        {
            return invalid("agent.default_tier must be SMALL, MEDIUM or LARGE");
        }
        if self.agent.max_concurrency_per_match == 0
            || self.agent.max_concurrency_per_match > self.agent.max_concurrency
        {
            return invalid(
                "agent.max_concurrency_per_match must be within 1..=agent.max_concurrency",
            );
        }
        if self.tick.inbox_max_messages == 0
            || self.tick.inbox_max_messages_per_sender == 0
            || self.tick.inbox_max_chars == 0
        {
            return invalid("tick.inbox_* limits must all be at least 1");
        }
        if self.agent.max_concurrency == 0
            || self.agent.max_response_bytes == 0
            || self.agent.max_output_tokens == 0
            || self.agent.request_timeout.is_zero()
            || self.agent.connect_timeout.is_zero()
        {
            return invalid(
                "agent.max_concurrency, max_response_bytes, max_output_tokens, request_timeout \
                 and connect_timeout must all be greater than zero",
            );
        }
        let m = &self.matches;
        if m.max_running == 0
            || m.create_per_minute == 0
            || m.memory_store_max_games == 0
            || m.commit_attempts == 0
            || m.replay_cache_frames == 0
            || m.replay_concurrency == 0
            || m.replay_folds_per_client == 0
            || m.max_running_per_principal == 0
            || m.max_unfinished_per_principal == 0
            || m.max_llm_seats_per_principal == 0
        {
            return invalid(
                "matches.max_running, create_per_minute, memory_store_max_games, \
                 commit_attempts, replay_cache_frames, replay_concurrency, \
                 replay_folds_per_client and the per-principal caps must be at least 1",
            );
        }
        if m.min_tick_interval.is_zero() || m.min_tick_interval > m.max_tick_interval {
            return invalid(
                "matches.min_tick_interval must be greater than zero and at most \
                 matches.max_tick_interval",
            );
        }
        if self.spectator.delay_ticks > MAX_SPECTATOR_DELAY_TICKS {
            return Err(ConfigError::Invalid(format!(
                "spectator.delay_ticks must be at most {MAX_SPECTATOR_DELAY_TICKS}"
            )));
        }
        let reserved = &self.names.reserved_words;
        if reserved.len() > MAX_RESERVED_WORDS
            || reserved
                .iter()
                .any(|word| word.is_empty() || !word.chars().all(char::is_alphanumeric))
        {
            return Err(ConfigError::Invalid(format!(
                "names.reserved_words must be at most {MAX_RESERVED_WORDS} words of letters \
                 and digits only"
            )));
        }
        if self.tiles.cache_capacity == 0 || self.tiles.max_pending_generations == 0 {
            return invalid(
                "tiles.cache_capacity and tiles.max_pending_generations must be at least 1",
            );
        }
        let s = &self.stomp;
        if s.max_frame_bytes < 1024 {
            return invalid("stomp.max_frame_bytes must be at least 1024");
        }
        if s.max_subscriptions == 0
            || s.max_sessions == 0
            || s.session_queue_capacity == 0
            || s.max_consecutive_drops == 0
            || s.inbound_frames_per_second == 0
            || s.inbound_burst == 0
            || s.max_sessions_per_ip == 0
            || s.max_sessions_per_principal == 0
            || s.max_anonymous_sessions == 0
        {
            return invalid("stomp.* limits must all be at least 1");
        }
        if s.connect_timeout.is_zero() || s.write_timeout.is_zero() || s.idle_timeout.is_zero() {
            return invalid(
                "stomp.connect_timeout, stomp.write_timeout and stomp.idle_timeout must be \
                 greater than zero",
            );
        }
        Ok(())
    }
}

fn strip_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &value[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRONG: &str = "0123456789abcdef0123456789abcdef-strong";

    #[test]
    fn defaults_are_as_documented() {
        let s = Settings::default();
        assert_eq!(s.server.bind.to_string(), "127.0.0.1:8080");
        assert!(s.server.cors_allowed_origins.is_empty());
        assert_eq!(s.auth.ttl, Duration::from_secs(12 * 3600));
        assert!(!s.auth.dev_login);
        assert_eq!(s.tick.interval, Duration::from_secs(5));
        assert_eq!(s.tick.negotiation_timeout, Duration::from_secs(3));
        assert_eq!(s.tick.action_timeout, Duration::from_secs(8));
        assert_eq!(s.tick.negotiation_rounds, 1);
        assert_eq!(s.agent.provider, AgentProvider::Ollama);
        assert!(!s.demo.autostart);
        assert_eq!(s.log.format, LogFormat::Json);
    }

    #[test]
    fn spectator_delay_and_reserved_names_are_validated() {
        let mut s = Settings::default();
        s.auth.dev_login = true;
        assert_eq!(s.spectator.delay_ticks, 0, "live by default");
        s.spectator.delay_ticks = MAX_SPECTATOR_DELAY_TICKS;
        s.validate().expect("the maximum is accepted");
        s.spectator.delay_ticks += 1;
        assert!(s.validate().is_err());
        s.spectator.delay_ticks = 3;
        s.names.reserved_words = vec!["two words".to_owned()];
        assert!(s.validate().is_err());
        s.names.reserved_words = vec![String::new()];
        assert!(s.validate().is_err());
        s.names.reserved_words = Vec::new();
        s.validate().expect("no reserved word at all is fine");

        let env = Settings::from_sources(
            "",
            &[
                ("STELLAR_SPECTATOR__DELAY_TICKS", "5"),
                ("STELLAR_NAMES__RESERVED_WORDS", "[root,staff]"),
            ],
        )
        .expect("parses");
        assert_eq!(env.spectator.delay_ticks, 5);
        assert_eq!(env.names.reserved_words, ["root", "staff"]);
    }

    #[test]
    fn shipped_default_toml_matches_builtin_defaults() {
        let shipped = include_str!("../config/default.toml");
        let parsed = Settings::from_sources(shipped, &[]).expect("default.toml parses");
        assert_eq!(parsed, Settings::default());
    }

    #[test]
    fn toml_then_env_layering() {
        let toml = r#"
            [server]
            bind = "127.0.0.1:9000"
            request_timeout = "45s"
            [auth]
            ttl = "1h"
            [agent]
            provider = "openai"
            [agent.models]
            small = "tiny"
        "#;
        let s = Settings::from_sources(
            toml,
            &[
                ("STELLAR_AUTH__TTL", "30m"),
                ("STELLAR_AUTH__DEV_LOGIN", "true"),
                ("STELLAR_AGENT__MODELS__LARGE", "huge"),
                (
                    "STELLAR_SERVER__CORS_ALLOWED_ORIGINS",
                    "[\"http://localhost:4200\"]",
                ),
                ("STELLAR_TICK__NEGOTIATION_ROUNDS", "3"),
                ("STELLAR_DEMO__SEED", "7"),
                ("STELLAR_CONFIG", "/ignored"),
            ],
        )
        .expect("loads");
        assert_eq!(s.server.bind.to_string(), "127.0.0.1:9000");
        assert_eq!(s.server.request_timeout, Duration::from_secs(45));
        assert_eq!(s.auth.ttl, Duration::from_secs(1800), "env overrides file");
        assert!(s.auth.dev_login);
        assert_eq!(s.agent.provider, AgentProvider::Openai);
        assert_eq!(s.agent.models.small, "tiny");
        assert_eq!(s.agent.models.large, "huge");
        assert_eq!(s.agent.models.medium, AgentModels::default().medium);
        assert_eq!(s.server.cors_allowed_origins, ["http://localhost:4200"]);
        assert_eq!(s.tick.negotiation_rounds, 3);
        assert_eq!(s.demo.seed, 7);
    }

    #[test]
    fn unknown_keys_and_bad_values_are_rejected() {
        assert!(Settings::from_sources("[server]\nbogus = 1", &[]).is_err());
        assert!(Settings::from_sources("[tick]\ninterval = \"soon\"", &[]).is_err());
        assert!(Settings::from_sources("[agent]\nprovider = \"skynet\"", &[]).is_err());
        assert!(Settings::from_sources("", &[("STELLAR_LOG__FORMAT", "xml")]).is_err());
    }

    fn with_auth(dev_login: bool, secret: Option<&str>) -> Settings {
        let mut s = Settings::default();
        s.server.bind = SocketAddr::from(([127, 0, 0, 1], 8080));
        s.auth.dev_login = dev_login;
        s.auth.jwt_secret = secret.map(Secret::new);
        s
    }

    #[test]
    fn production_requires_a_strong_non_placeholder_secret() {
        assert!(with_auth(false, None).validate().is_err(), "missing");
        assert!(with_auth(false, Some("")).validate().is_err(), "empty");
        assert!(with_auth(false, Some("short")).validate().is_err(), "short");
        assert!(
            with_auth(false, Some(DEV_JWT_SECRET)).validate().is_err(),
            "placeholder"
        );
        assert!(with_auth(false, Some(STRONG)).validate().is_ok());
    }

    #[test]
    fn dev_login_boots_without_a_secret_using_the_placeholder() {
        let s = with_auth(true, None);
        assert!(s.validate().is_ok());
        assert_eq!(
            s.auth.effective_secret().expect("dev secret").expose(),
            DEV_JWT_SECRET
        );
        assert!(with_auth(false, None).auth.effective_secret().is_none());
        assert_eq!(
            with_auth(true, Some(STRONG))
                .auth
                .effective_secret()
                .expect("configured")
                .expose(),
            STRONG
        );
    }

    #[test]
    fn validation_error_never_echoes_the_secret() {
        let err = with_auth(false, Some("hunter2-too-short"))
            .validate()
            .expect_err("short secret");
        assert!(!err.to_string().contains("hunter2"));
    }

    #[test]
    fn secrets_are_redacted_in_debug() {
        let mut s = with_auth(false, Some(STRONG));
        s.agent.api_key = Some(Secret::new("sk-very-secret"));
        s.database.url = Some(Secret::new("postgres://u:pw-secret@db/x"));
        let debug = format!("{s:?}");
        assert!(!debug.contains(STRONG));
        assert!(!debug.contains("sk-very-secret"));
        assert!(!debug.contains("pw-secret"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[test]
    fn other_invalid_values_are_refused() {
        let mut s = with_auth(true, None);
        s.stomp.max_subscriptions = 0;
        assert!(s.validate().is_err());
        let mut s = with_auth(true, None);
        s.agent.temperature = 9.0;
        assert!(s.validate().is_err());
        let mut s = with_auth(true, None);
        s.server.request_timeout = Duration::ZERO;
        assert!(s.validate().is_err());
    }

    /// Regression (security review, finding 6): dev login lets anyone become any user. It
    /// must never be reachable from another machine by accident.
    #[test]
    fn dev_login_is_refused_on_a_public_bind_unless_explicitly_allowed() {
        for public in ["0.0.0.0:8080", "[::]:8080", "192.0.2.10:8080"] {
            let mut s = with_auth(true, None);
            s.server.bind = public.parse().unwrap();
            let error = s.validate().expect_err(public).to_string();
            assert!(error.contains("dev_login"), "{error}");
            s.auth.dev_login_allow_public = true;
            s.validate().expect("explicitly allowed");
            // Without dev login a public bind is fine.
            let mut s = with_auth(false, Some(STRONG));
            s.server.bind = public.parse().unwrap();
            s.validate().expect("production");
        }
        for loopback in ["127.0.0.1:8080", "[::1]:8080"] {
            let mut s = with_auth(true, None);
            s.server.bind = loopback.parse().unwrap();
            s.validate().expect(loopback);
        }
        assert!(
            Settings::default().server.bind.ip().is_loopback(),
            "the default bind is loopback"
        );
    }

    #[test]
    fn external_tokens_need_exactly_one_key_source_and_no_dev_login() {
        let external = |configure: &dyn Fn(&mut AuthSettings)| {
            let mut s = with_auth(false, None);
            s.auth.algorithm = JwtAlgorithm::Es256;
            configure(&mut s.auth);
            s.validate()
        };
        assert!(external(&|_| {}).is_err(), "no key source");
        external(&|a| a.jwks_url = Some("https://issuer.example/jwks.json".to_owned()))
            .expect("JWKS URL");
        external(&|a| a.public_key_pem = Some("-----BEGIN PUBLIC KEY-----".to_owned()))
            .expect("inline PEM (parsed when the verifier is built)");
        assert!(
            external(&|a| {
                a.jwks_url = Some("https://issuer.example/jwks.json".to_owned());
                a.jwks_file = Some("jwks.json".into());
            })
            .is_err(),
            "two key sources"
        );
        assert!(
            external(&|a| a.jwks_url = Some("ftp://issuer.example/jwks".to_owned())).is_err(),
            "not http(s)"
        );
        assert!(
            external(&|a| {
                a.jwks_url = Some("https://issuer.example/jwks.json".to_owned());
                a.dev_login = true;
            })
            .is_err(),
            "dev login cannot mint with an external issuer's key"
        );
        // HS256 with a public key configured is a misconfiguration, not a silent fallback.
        let mut s = with_auth(false, Some(STRONG));
        s.auth.jwks_url = Some("https://issuer.example/jwks.json".to_owned());
        assert!(s.validate().is_err());
    }

    #[test]
    fn edge_settings_are_validated() {
        let mut s = with_auth(true, None);
        s.server.trusted_proxies = vec!["not-a-cidr".to_owned()];
        assert!(s.validate().is_err());
        let mut s = with_auth(true, None);
        s.server.trusted_proxies = vec!["10.0.0.0/8".to_owned(), "::1".to_owned()];
        s.validate().expect("CIDR ranges and single addresses");
        let mut s = with_auth(true, None);
        s.metrics.token = Some(Secret::new("short"));
        assert!(s.validate().is_err(), "a guessable metrics token");
        let mut s = with_auth(true, None);
        s.auth.admin_principals = vec![" ".to_owned()];
        assert!(s.validate().is_err());
        assert!(
            !with_auth(true, None).auth.is_admin("alice"),
            "no operator by default"
        );
    }
}
