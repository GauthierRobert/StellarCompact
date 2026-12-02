//! The OpenAI chat-completions protocol (`POST {base}/chat/completions`), as
//! spoken by OpenAI, vLLM, LM Studio, llama.cpp, Ollama's `/v1` and others.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use super::config::{AgentConfig, AgentConfigError, ApiKey};
use super::http::{CallDefaults, HttpCore, decode_error, endpoint};
use super::{
    ChatError, ChatModel, ChatRequest, ChatResponse, FinishReason, ResponseFormat, TokenUsage,
};

/// Name given to the schema in `response_format.json_schema`.
const SCHEMA_NAME: &str = "agent_response";

/// A model behind an OpenAI-compatible endpoint.
#[derive(Debug, Clone)]
pub struct OpenAiCompatChatModel {
    http: HttpCore,
    url: reqwest::Url,
    api_key: Option<ApiKey>,
    model: String,
    defaults: CallDefaults,
}

impl OpenAiCompatChatModel {
    /// Builds a standalone instance (its own connection pool) for `model`.
    /// Prefer [`ChatModelRegistry::from_config`](super::ChatModelRegistry::from_config).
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
            url: endpoint(&config.base_url, "chat/completions")?,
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
            "temperature": request.temperature.unwrap_or(self.defaults.temperature),
            "max_tokens": request
                .max_output_tokens
                .unwrap_or(self.defaults.max_output_tokens),
        });
        match &request.response_format {
            ResponseFormat::Text => {}
            ResponseFormat::JsonObject => {
                body["response_format"] = json!({ "type": "json_object" });
            }
            ResponseFormat::JsonSchema(schema) => {
                body["response_format"] = json!({
                    "type": "json_schema",
                    "json_schema": { "name": SCHEMA_NAME, "schema": schema },
                });
            }
        }
        body
    }
}

#[derive(Deserialize)]
struct Wire {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    choices: Vec<WireChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Deserialize)]
struct WireChoice {
    #[serde(default)]
    message: Option<WireMessage>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct WireMessage {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
}

#[async_trait]
impl ChatModel for OpenAiCompatChatModel {
    async fn complete(&self, request: ChatRequest) -> Result<ChatResponse, ChatError> {
        let body = self.request_body(&request);
        let raw = self
            .http
            .post_json(&self.url, self.api_key.as_ref(), &body, request.timeout)
            .await?;
        let wire: Wire = serde_json::from_slice(&raw).map_err(|e| decode_error(&e))?;
        let Some(choice) = wire.choices.into_iter().next() else {
            return Err(ChatError::Decode("response has no choices".to_owned()));
        };
        Ok(ChatResponse {
            content: choice
                .message
                .and_then(|message| message.content)
                .unwrap_or_default(),
            usage: wire.usage.map(|usage| TokenUsage {
                prompt_tokens: usage.prompt_tokens.unwrap_or(0),
                completion_tokens: usage.completion_tokens.unwrap_or(0),
            }),
            model: wire.model.unwrap_or_else(|| self.model.clone()),
            finish_reason: FinishReason::from_wire(choice.finish_reason.as_deref()),
        })
    }
}
