//! Ollama's native chat protocol (`POST {base}/api/chat`).

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use super::config::{AgentConfig, AgentConfigError, ApiKey};
use super::http::{CallDefaults, HttpCore, decode_error, endpoint};
use super::{
    ChatError, ChatModel, ChatRequest, ChatResponse, FinishReason, ResponseFormat, TokenUsage,
};

/// A model served by an Ollama instance.
#[derive(Debug, Clone)]
pub struct OllamaChatModel {
    http: HttpCore,
    url: reqwest::Url,
    /// Sent as a bearer token when configured (hosted or proxied Ollama).
    api_key: Option<ApiKey>,
    model: String,
    defaults: CallDefaults,
}

impl OllamaChatModel {
    /// Builds a standalone instance (its own connection pool) for `model`.
    /// Prefer [`ChatModelRegistry::from_config`](super::ChatModelRegistry::from_config),
    /// which shares one pool and one concurrency limit across tiers.
    ///
    /// # Errors
    /// If the base URL is invalid or the HTTP client cannot be built.
    pub fn new(config: &AgentConfig, model: impl Into<String>) -> Result<Self, AgentConfigError> {
        Self::with_core(HttpCore::new(config)?, config, model.into())
    }

    pub(crate) fn with_core(
        http: HttpCore,
        config: &AgentConfig,
        model: String,
    ) -> Result<Self, AgentConfigError> {
        Ok(Self {
            http,
            url: endpoint(&config.base_url, "api/chat")?,
            api_key: config.api_key.clone().filter(|key| !key.is_empty()),
            model,
            defaults: CallDefaults::of(config),
        })
    }

    /// The request body for `request` (exposed to keep the wire contract testable).
    #[must_use]
    pub fn request_body(&self, request: &ChatRequest) -> Value {
        let mut messages = Vec::with_capacity(request.messages.len() + 1);
        if !request.system.is_empty() {
            messages.push(json!({ "role": "system", "content": request.system }));
        }
        for message in &request.messages {
            messages.push(json!({ "role": message.role.as_str(), "content": message.content }));
        }
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "stream": false,
            "options": {
                "temperature": request.temperature.unwrap_or(self.defaults.temperature),
                "num_predict": request
                    .max_output_tokens
                    .unwrap_or(self.defaults.max_output_tokens),
            },
        });
        match &request.response_format {
            ResponseFormat::Text => {}
            ResponseFormat::JsonObject => body["format"] = json!("json"),
            ResponseFormat::JsonSchema(schema) => body["format"] = schema.clone(),
        }
        body
    }
}

#[derive(Deserialize)]
struct Wire {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    message: Option<WireMessage>,
    #[serde(default)]
    done_reason: Option<String>,
    #[serde(default)]
    prompt_eval_count: Option<u64>,
    #[serde(default)]
    eval_count: Option<u64>,
    /// Ollama reports some failures as `200 {"error": "..."}`.
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize)]
struct WireMessage {
    #[serde(default)]
    content: Option<String>,
}

#[async_trait]
impl ChatModel for OllamaChatModel {
    async fn complete(&self, request: ChatRequest) -> Result<ChatResponse, ChatError> {
        let body = self.request_body(&request);
        let raw = self
            .http
            .post_json(&self.url, self.api_key.as_ref(), &body, request.timeout)
            .await?;
        let wire: Wire = serde_json::from_slice(&raw).map_err(|e| decode_error(&e))?;
        if wire.error.is_some() {
            return Err(ChatError::Decode("endpoint reported an error".to_owned()));
        }
        let Some(message) = wire.message else {
            return Err(ChatError::Decode("response has no message".to_owned()));
        };
        let usage = match (wire.prompt_eval_count, wire.eval_count) {
            (None, None) => None,
            (prompt, completion) => Some(TokenUsage {
                prompt_tokens: prompt.unwrap_or(0),
                completion_tokens: completion.unwrap_or(0),
            }),
        };
        Ok(ChatResponse {
            content: message.content.unwrap_or_default(),
            usage,
            model: wire.model.unwrap_or_else(|| self.model.clone()),
            finish_reason: FinishReason::from_wire(wire.done_reason.as_deref()),
        })
    }
}
