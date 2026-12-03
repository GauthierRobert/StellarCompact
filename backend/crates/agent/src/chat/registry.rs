//! Tier → model routing, built once from configuration.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Semaphore;
use tokio::time::Instant;
use tracing::Instrument;

use super::config::{AgentConfig, AgentConfigError, ModelTier, ProviderKind};
use super::http::HttpCore;
use super::ollama::OllamaChatModel;
use super::openai::OpenAiCompatChatModel;
use super::{ChatError, ChatModel, ChatRequest, ChatResponse};
use crate::telemetry;

/// The single source of [`ChatModel`] handles for Sovereign seats.
///
/// Every handle it returns shares one HTTP connection pool and one concurrency
/// limit, and records the `llm_*` metrics. Handles are cheap `Arc` clones and
/// safe to use from any number of tasks.
#[derive(Debug, Clone)]
pub struct ChatModelRegistry {
    provider: &'static str,
    default_tier: ModelTier,
    tiers: [TierSlot; 3],
    limiter: Arc<Semaphore>,
}

#[derive(Debug, Clone)]
struct TierSlot {
    model_name: String,
    handle: Arc<dyn ChatModel>,
}

impl ChatModelRegistry {
    /// Builds the registry for the configured provider. No network I/O happens
    /// here; a wrong endpoint or model only shows up on the first call.
    ///
    /// # Errors
    /// [`AgentConfigError`] if the configuration is invalid.
    pub fn from_config(config: &AgentConfig) -> Result<Self, AgentConfigError> {
        config.validate()?;
        let http = HttpCore::new(config)?;
        let provider = config.provider.as_str();
        let limiter = Arc::new(Semaphore::new(config.max_concurrency));

        let build = |tier: ModelTier| -> Result<TierSlot, AgentConfigError> {
            let model_name = config.model_for(tier).to_owned();
            let inner: Arc<dyn ChatModel> = match config.provider {
                ProviderKind::Ollama => Arc::new(OllamaChatModel::with_core(
                    http.clone(),
                    config,
                    model_name.clone(),
                )?),
                ProviderKind::OpenAiCompat => Arc::new(OpenAiCompatChatModel::with_core(
                    http.clone(),
                    config,
                    model_name.clone(),
                )?),
            };
            Ok(TierSlot {
                handle: guard(inner, &limiter, provider, tier, &model_name),
                model_name,
            })
        };
        let tiers = [
            build(ModelTier::Small)?,
            build(ModelTier::Medium)?,
            build(ModelTier::Large)?,
        ];

        if config.api_key.as_ref().is_some_and(|key| !key.is_empty())
            && config.base_url.trim().starts_with("http://")
        {
            tracing::warn!(
                "agent api_key is configured for a plain-http endpoint; \
                 it will be sent unencrypted"
            );
        }

        Ok(Self {
            provider,
            default_tier: config.default_tier,
            tiers,
            limiter,
        })
    }

    /// A registry that answers every tier with `model` — for tests, demos and
    /// custom [`ChatModel`] implementations. `provider` is only a metric/log label.
    #[must_use]
    pub fn uniform(
        provider: &'static str,
        model: Arc<dyn ChatModel>,
        max_concurrency: usize,
    ) -> Self {
        let limiter = Arc::new(Semaphore::new(max_concurrency.max(1)));
        let tiers = ModelTier::ALL.map(|tier| TierSlot {
            handle: guard(Arc::clone(&model), &limiter, provider, tier, provider),
            model_name: provider.to_owned(),
        });
        Self {
            provider,
            default_tier: ModelTier::default(),
            tiers,
            limiter,
        }
    }

    /// Replaces the model behind one tier.
    #[must_use]
    pub fn with_tier(
        mut self,
        tier: ModelTier,
        model_name: impl Into<String>,
        model: Arc<dyn ChatModel>,
    ) -> Self {
        let model_name = model_name.into();
        self.tiers[tier.index()] = TierSlot {
            handle: guard(model, &self.limiter, self.provider, tier, &model_name),
            model_name,
        };
        self
    }

    /// Sets the tier used by seats that do not name one.
    #[must_use]
    pub const fn with_default_tier(mut self, tier: ModelTier) -> Self {
        self.default_tier = tier;
        self
    }

    /// The handle for `tier`.
    #[must_use]
    pub fn model(&self, tier: ModelTier) -> Arc<dyn ChatModel> {
        Arc::clone(&self.tiers[tier.index()].handle)
    }

    /// The handle for the configured default tier.
    #[must_use]
    pub fn default_model(&self) -> Arc<dyn ChatModel> {
        self.model(self.default_tier)
    }

    /// The tier used by seats that do not name one.
    #[must_use]
    pub const fn default_tier(&self) -> ModelTier {
        self.default_tier
    }

    /// The concrete model name `tier` resolves to (diagnostics only).
    #[must_use]
    pub fn model_name(&self, tier: ModelTier) -> &str {
        &self.tiers[tier.index()].model_name
    }

    /// The provider label (`ollama`, `openai`, or whatever [`Self::uniform`] was given).
    #[must_use]
    pub const fn provider(&self) -> &'static str {
        self.provider
    }

    /// Model calls that could start right now without queueing.
    #[must_use]
    pub fn available_permits(&self) -> usize {
        self.limiter.available_permits()
    }

    /// Refuses all future and queued calls with [`ChatError::Cancelled`]. Calls
    /// already in flight finish (or are aborted by dropping their futures).
    pub fn shutdown(&self) {
        self.limiter.close();
    }
}

fn guard(
    inner: Arc<dyn ChatModel>,
    limiter: &Arc<Semaphore>,
    provider: &'static str,
    tier: ModelTier,
    model_name: &str,
) -> Arc<dyn ChatModel> {
    Arc::new(GuardedModel {
        inner,
        limiter: Arc::clone(limiter),
        provider,
        tier,
        model_name: model_name.to_owned(),
    })
}

/// Applies the shared concurrency limit and records metrics around a model.
#[derive(Debug)]
struct GuardedModel {
    inner: Arc<dyn ChatModel>,
    limiter: Arc<Semaphore>,
    provider: &'static str,
    tier: ModelTier,
    model_name: String,
}

#[async_trait]
impl ChatModel for GuardedModel {
    async fn complete(&self, mut request: ChatRequest) -> Result<ChatResponse, ChatError> {
        let mut call = CallRecord::start(self.provider, self.tier);

        // Queueing counts against the caller's budget: a call that waited too
        // long behind slower ones times out instead of starting late.
        let acquire = self.limiter.acquire();
        let acquired = match request.timeout {
            Some(budget) => match tokio::time::timeout(budget, acquire).await {
                Ok(acquired) => acquired,
                Err(_elapsed) => return call.finish(Err(ChatError::Timeout)),
            },
            None => acquire.await,
        };
        let Ok(_permit) = acquired else {
            return call.finish(Err(ChatError::Cancelled));
        };
        let waited = call.mark_running();
        if let Some(budget) = request.timeout.as_mut() {
            *budget = budget.saturating_sub(waited);
            if budget.is_zero() {
                return call.finish(Err(ChatError::Timeout));
            }
        }

        let span = tracing::debug_span!(
            "llm.complete",
            provider = self.provider,
            tier = self.tier.as_str(),
            model = %self.model_name,
        );
        let result = self.inner.complete(request).instrument(span).await;
        call.finish(result)
    }
}

/// Records exactly one `llm_requests_total` sample per call — including calls
/// whose future is dropped mid-flight (outcome `cancelled`).
struct CallRecord {
    provider: &'static str,
    tier: ModelTier,
    queued_at: Instant,
    running_since: Option<Instant>,
    recorded: bool,
}

impl CallRecord {
    fn start(provider: &'static str, tier: ModelTier) -> Self {
        Self {
            provider,
            tier,
            queued_at: Instant::now(),
            running_since: None,
            recorded: false,
        }
    }

    fn mark_running(&mut self) -> Duration {
        let now = Instant::now();
        let waited = now.saturating_duration_since(self.queued_at);
        self.running_since = Some(now);
        metrics::histogram!(
            telemetry::LLM_QUEUE_WAIT_SECONDS,
            "provider" => self.provider,
            "tier" => self.tier.as_str(),
        )
        .record(waited.as_secs_f64());
        waited
    }

    fn finish(
        &mut self,
        result: Result<ChatResponse, ChatError>,
    ) -> Result<ChatResponse, ChatError> {
        let outcome = match &result {
            Ok(_) => "ok",
            Err(error) => error.kind(),
        };
        self.record(outcome);
        if let Err(error) = &result {
            tracing::debug!(
                provider = self.provider,
                tier = self.tier.as_str(),
                %error,
                "model call failed"
            );
        }
        result
    }

    fn record(&mut self, outcome: &'static str) {
        if self.recorded {
            return;
        }
        self.recorded = true;
        metrics::counter!(
            telemetry::LLM_REQUESTS_TOTAL,
            "provider" => self.provider,
            "tier" => self.tier.as_str(),
            "outcome" => outcome,
        )
        .increment(1);
        if let Some(since) = self.running_since {
            metrics::histogram!(
                telemetry::LLM_REQUEST_DURATION_SECONDS,
                "provider" => self.provider,
                "tier" => self.tier.as_str(),
            )
            .record(since.elapsed().as_secs_f64());
        }
    }
}

impl Drop for CallRecord {
    fn drop(&mut self) {
        self.record("cancelled");
    }
}
