//! The complete, code-free configuration surface for model selection.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::prompt::PromptBudget;

/// An *orchestration* abstraction over model capability/cost — never a vendor or
/// a concrete model name. Which model a tier resolves to is configuration
/// ([`AgentConfig::models`]).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "UPPERCASE")]
pub enum ModelTier {
    /// Cheapest/fastest — the default for free play.
    #[default]
    Small,
    /// Mid capability.
    Medium,
    /// Highest capability — premium/tournament play.
    Large,
}

impl ModelTier {
    /// Every tier, cheapest first.
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];

    /// The wire name (`SMALL`, `MEDIUM`, `LARGE`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Small => "SMALL",
            Self::Medium => "MEDIUM",
            Self::Large => "LARGE",
        }
    }

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Small => 0,
            Self::Medium => 1,
            Self::Large => 2,
        }
    }
}

impl fmt::Display for ModelTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The text is not a [`ModelTier`] name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown model tier (expected SMALL, MEDIUM or LARGE)")]
pub struct UnknownModelTier;

impl FromStr for ModelTier {
    type Err = UnknownModelTier;

    /// Case-insensitive, surrounding whitespace ignored.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        Self::ALL
            .into_iter()
            .find(|tier| tier.as_str().eq_ignore_ascii_case(s))
            .ok_or(UnknownModelTier)
    }
}

/// Which chat-completion wire protocol to speak. Pure configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProviderKind {
    /// Ollama's native `/api/chat` (the default: a local model).
    #[default]
    Ollama,
    /// Any endpoint implementing OpenAI's `/chat/completions`.
    OpenAiCompat,
}

impl ProviderKind {
    /// The configuration spelling (`ollama`, `openai`), also used as the
    /// `provider` metric label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::OpenAiCompat => "openai",
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The text is not a [`ProviderKind`] name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown provider (expected \"ollama\" or \"openai\")")]
pub struct UnknownProvider;

impl FromStr for ProviderKind {
    type Err = UnknownProvider;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ollama" => Ok(Self::Ollama),
            "openai" | "openai-compat" | "openai_compat" => Ok(Self::OpenAiCompat),
            _ => Err(UnknownProvider),
        }
    }
}

/// A provider credential. Its `Debug` output is redacted and it has no `Display`,
/// so it cannot reach a log line or an error message by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Wraps a key. Surrounding whitespace is dropped.
    #[must_use]
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into().trim().to_owned())
    }

    /// The raw key, for building the `Authorization` header only.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// True when the key is empty (treated as "no key").
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

/// Tier → concrete model name. The names are opaque, provider-specific
/// identifiers this crate never interprets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierModels {
    /// Model for [`ModelTier::Small`].
    pub small: String,
    /// Model for [`ModelTier::Medium`].
    pub medium: String,
    /// Model for [`ModelTier::Large`].
    pub large: String,
}

impl TierModels {
    /// The same model for every tier.
    #[must_use]
    pub fn uniform(model: impl Into<String>) -> Self {
        let model = model.into();
        Self {
            small: model.clone(),
            medium: model.clone(),
            large: model,
        }
    }

    /// The configured name for `tier` (may be blank).
    #[must_use]
    pub fn get(&self, tier: ModelTier) -> &str {
        match tier {
            ModelTier::Small => &self.small,
            ModelTier::Medium => &self.medium,
            ModelTier::Large => &self.large,
        }
    }
}

impl Default for TierModels {
    fn default() -> Self {
        Self {
            small: "llama3.2:1b".to_owned(),
            medium: "llama3.1:8b".to_owned(),
            large: "llama3.1:70b".to_owned(),
        }
    }
}

/// Everything that decides which model answers a Sovereign and how it is called.
///
/// A plain value: the server builds it from its own settings section. Defaults
/// target a local Ollama.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentConfig {
    /// Wire protocol.
    pub provider: ProviderKind,
    /// Endpoint base URL. Ollama: the server root (`http://localhost:11434`).
    /// OpenAI-compatible: the API root *including* any version prefix
    /// (`https://api.openai.com/v1`); `/chat/completions` is appended.
    pub base_url: String,
    /// Bearer credential, sent as `Authorization: Bearer …` when set. Optional
    /// for both protocols (a local Ollama needs none).
    pub api_key: Option<ApiKey>,
    /// Tier → model name. A blank entry falls back to the default tier's model.
    pub models: TierModels,
    /// Tier used by seats that do not name one.
    pub default_tier: ModelTier,
    /// Time budget of one model call when the caller sets none (covers queueing,
    /// the HTTP exchange and the retry).
    pub request_timeout: Duration,
    /// TCP/TLS connect timeout.
    pub connect_timeout: Duration,
    /// Default sampling temperature (`0.0..=2.0`).
    pub temperature: f64,
    /// Default completion token cap.
    pub max_output_tokens: u32,
    /// Maximum model calls in flight across all tiers (a local Ollama serialises
    /// requests; queueing here keeps each call's own timeout honest). `>= 1`.
    pub max_concurrency: usize,
    /// Upper bound on a provider response body, in bytes.
    pub max_response_bytes: usize,
    /// Base delay before the single retry (jittered to 50–150 %).
    pub retry_backoff: Duration,
    /// Prompt-size budget used by [`PromptAssembler`](crate::prompt::PromptAssembler).
    pub prompt: PromptBudget,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            provider: ProviderKind::Ollama,
            base_url: "http://localhost:11434".to_owned(),
            api_key: None,
            models: TierModels::default(),
            default_tier: ModelTier::Small,
            request_timeout: Duration::from_secs(20),
            connect_timeout: Duration::from_secs(5),
            temperature: 0.7,
            max_output_tokens: 1024,
            max_concurrency: 4,
            max_response_bytes: 1024 * 1024,
            retry_backoff: Duration::from_millis(250),
            prompt: PromptBudget::default(),
        }
    }
}

/// An [`AgentConfig`] that cannot be turned into a registry.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentConfigError {
    /// `base_url` is not an absolute `http`/`https` URL.
    #[error("agent base_url must be an absolute http(s) URL")]
    InvalidBaseUrl,
    /// No model name is configured for the default tier.
    #[error("no model configured for the default tier {0}")]
    MissingDefaultModel(ModelTier),
    /// `temperature` is outside `0.0..=2.0` or not finite.
    #[error("agent temperature must be within 0.0..=2.0")]
    InvalidTemperature,
    /// A numeric limit is zero.
    #[error("agent {0} must be greater than zero")]
    ZeroLimit(&'static str),
    /// The HTTP client could not be constructed.
    #[error("could not build the HTTP client: {0}")]
    HttpClient(String),
}

impl AgentConfig {
    /// Checks the invariants [`ChatModelRegistry::from_config`](super::ChatModelRegistry::from_config)
    /// relies on.
    ///
    /// # Errors
    /// The first violated invariant.
    pub fn validate(&self) -> Result<(), AgentConfigError> {
        if !self.temperature.is_finite() || !(0.0..=2.0).contains(&self.temperature) {
            return Err(AgentConfigError::InvalidTemperature);
        }
        if self.max_concurrency == 0 {
            return Err(AgentConfigError::ZeroLimit("max_concurrency"));
        }
        if self.max_output_tokens == 0 {
            return Err(AgentConfigError::ZeroLimit("max_output_tokens"));
        }
        if self.max_response_bytes == 0 {
            return Err(AgentConfigError::ZeroLimit("max_response_bytes"));
        }
        if self.request_timeout.is_zero() {
            return Err(AgentConfigError::ZeroLimit("request_timeout"));
        }
        if self.connect_timeout.is_zero() {
            return Err(AgentConfigError::ZeroLimit("connect_timeout"));
        }
        if self.models.get(self.default_tier).trim().is_empty() {
            return Err(AgentConfigError::MissingDefaultModel(self.default_tier));
        }
        Ok(())
    }

    /// The model name `tier` resolves to: its own entry, or the default tier's
    /// when that entry is blank.
    #[must_use]
    pub fn model_for(&self, tier: ModelTier) -> &str {
        let own = self.models.get(tier).trim();
        if own.is_empty() {
            self.models.get(self.default_tier).trim()
        } else {
            own
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_wire_names_are_upper_case() {
        assert_eq!(
            serde_json::to_string(&ModelTier::ALL).unwrap(),
            r#"["SMALL","MEDIUM","LARGE"]"#
        );
        assert_eq!(
            serde_json::from_str::<ModelTier>(r#""LARGE""#).unwrap(),
            ModelTier::Large
        );
        assert!(serde_json::from_str::<ModelTier>(r#""large""#).is_err());
        assert_eq!(" medium ".parse::<ModelTier>(), Ok(ModelTier::Medium));
        assert_eq!("huge".parse::<ModelTier>(), Err(UnknownModelTier));
        assert_eq!(ModelTier::default(), ModelTier::Small);
        assert_eq!(ModelTier::Large.to_string(), "LARGE");
    }

    #[test]
    fn provider_names_parse() {
        assert_eq!("ollama".parse(), Ok(ProviderKind::Ollama));
        assert_eq!("OpenAI".parse(), Ok(ProviderKind::OpenAiCompat));
        assert_eq!("skynet".parse::<ProviderKind>(), Err(UnknownProvider));
    }

    /// DefaultProviderIsOllamaTest: with no configuration the provider is a local
    /// Ollama and the default tier is SMALL.
    #[test]
    fn defaults_target_a_local_ollama() {
        let config = AgentConfig::default();
        assert_eq!(config.provider, ProviderKind::Ollama);
        assert_eq!(config.base_url, "http://localhost:11434");
        assert_eq!(config.api_key, None);
        assert_eq!(config.default_tier, ModelTier::Small);
        assert_eq!(config.model_for(ModelTier::Small), "llama3.2:1b");
        assert_eq!(config.model_for(ModelTier::Medium), "llama3.1:8b");
        assert_eq!(config.model_for(ModelTier::Large), "llama3.1:70b");
        assert_eq!(config.prompt, PromptBudget::default());
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn blank_tier_falls_back_to_the_default_tier_model() {
        let mut config = AgentConfig::default();
        config.models.large = "  ".into();
        assert_eq!(config.model_for(ModelTier::Large), "llama3.2:1b");
        assert_eq!(config.validate(), Ok(()));

        config.models.small = String::new();
        assert_eq!(
            config.validate(),
            Err(AgentConfigError::MissingDefaultModel(ModelTier::Small))
        );
    }

    #[test]
    fn invalid_numbers_are_refused() {
        let base = AgentConfig::default;
        let bad = AgentConfig {
            temperature: 9.0,
            ..base()
        };
        assert_eq!(bad.validate(), Err(AgentConfigError::InvalidTemperature));
        let bad = AgentConfig {
            temperature: f64::NAN,
            ..base()
        };
        assert_eq!(bad.validate(), Err(AgentConfigError::InvalidTemperature));
        let bad = AgentConfig {
            max_concurrency: 0,
            ..base()
        };
        assert_eq!(
            bad.validate(),
            Err(AgentConfigError::ZeroLimit("max_concurrency"))
        );
        let bad = AgentConfig {
            request_timeout: Duration::ZERO,
            ..base()
        };
        assert_eq!(
            bad.validate(),
            Err(AgentConfigError::ZeroLimit("request_timeout"))
        );
    }

    #[test]
    fn api_key_never_prints() {
        let key = ApiKey::new("  sk-very-secret ");
        assert_eq!(key.expose(), "sk-very-secret");
        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        let config = AgentConfig {
            api_key: Some(key),
            ..AgentConfig::default()
        };
        assert!(!format!("{config:?}").contains("sk-very-secret"));
    }
}
