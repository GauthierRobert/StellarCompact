//! The provider-neutral chat seam.
//!
//! Everything above this module talks to a [`ChatModel`]; only the two provider
//! modules know a wire protocol. Which provider, endpoint and model answer a seat
//! is configuration ([`AgentConfig`]) resolved once by [`ChatModelRegistry`].

mod config;
mod http;
mod ollama;
mod openai;
mod registry;

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;

pub use config::{AgentConfig, AgentConfigError, ApiKey, ModelTier, ProviderKind, TierModels};
pub use ollama::OllamaChatModel;
pub use openai::OpenAiCompatChatModel;
pub use registry::ChatModelRegistry;

/// Who authored a chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The caller (the prompt).
    User,
    /// The model (a previous completion).
    Assistant,
}

impl Role {
    /// The wire name both supported protocols use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// One turn of the conversation after the system prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    /// Author.
    pub role: Role,
    /// Text.
    pub content: String,
}

impl ChatMessage {
    /// A user turn.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
        }
    }

    /// An assistant turn.
    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
        }
    }
}

/// How the provider should constrain the completion.
///
/// This is a *hint that reduces garbage*, never a trust boundary: whatever comes
/// back still goes through [`AgentResponseParser`](crate::parse::AgentResponseParser).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum ResponseFormat {
    /// Unconstrained text.
    Text,
    /// Any syntactically valid JSON object (supported by every backend).
    #[default]
    JsonObject,
    /// JSON constrained by this JSON Schema (structured-output mode). Not every
    /// OpenAI-compatible backend implements it.
    JsonSchema(serde_json::Value),
}

/// One completion request. The model name is not part of the request: it is bound
/// to the [`ChatModel`] instance the registry hands out for a tier.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChatRequest {
    /// System prompt (omitted on the wire when empty).
    pub system: String,
    /// Conversation turns, oldest first.
    pub messages: Vec<ChatMessage>,
    /// Sampling temperature; `None` uses the configured default.
    pub temperature: Option<f64>,
    /// Completion token cap; `None` uses the configured default.
    pub max_output_tokens: Option<u32>,
    /// Output constraint.
    pub response_format: ResponseFormat,
    /// Total time this call may take, including queueing behind the concurrency
    /// limit and any retry. `None` uses the configured request timeout.
    pub timeout: Option<Duration>,
}

impl ChatRequest {
    /// A request with a system prompt and one user turn, everything else default.
    #[must_use]
    pub fn new(system: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            system: system.into(),
            messages: vec![ChatMessage::user(user)],
            ..Self::default()
        }
    }

    /// Sets the output constraint.
    #[must_use]
    pub fn with_response_format(mut self, format: ResponseFormat) -> Self {
        self.response_format = format;
        self
    }

    /// Sets the total time budget.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

/// Token accounting reported by the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenUsage {
    /// Tokens in the prompt.
    pub prompt_tokens: u64,
    /// Tokens in the completion.
    pub completion_tokens: u64,
}

impl TokenUsage {
    /// Component-wise saturating sum.
    #[must_use]
    pub const fn plus(self, other: Self) -> Self {
        Self {
            prompt_tokens: self.prompt_tokens.saturating_add(other.prompt_tokens),
            completion_tokens: self
                .completion_tokens
                .saturating_add(other.completion_tokens),
        }
    }
}

/// Why the model stopped generating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishReason {
    /// A natural stop.
    Stop,
    /// The output token cap was hit — the completion is probably truncated.
    Length,
    /// The provider withheld the output.
    ContentFilter,
    /// Anything else, or not reported.
    Other,
}

impl FinishReason {
    pub(crate) fn from_wire(reason: Option<&str>) -> Self {
        match reason {
            Some("stop") => Self::Stop,
            Some("length") => Self::Length,
            Some("content_filter") => Self::ContentFilter,
            _ => Self::Other,
        }
    }
}

/// One completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatResponse {
    /// The completion text — untrusted.
    pub content: String,
    /// Token accounting, when the provider reports it.
    pub usage: Option<TokenUsage>,
    /// The model the provider says answered.
    pub model: String,
    /// Why generation stopped.
    pub finish_reason: FinishReason,
}

/// A failed model call. Messages never contain the prompt or credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChatError {
    /// The time budget ran out (queueing, connecting, or waiting for the body).
    #[error("model call timed out")]
    Timeout,
    /// The request never produced an HTTP response.
    #[error("model transport error: {message}")]
    Transport {
        /// What failed (no URL query, no headers).
        message: String,
        /// True when the connection itself could not be established, so the
        /// request certainly was not processed.
        connect: bool,
    },
    /// The provider answered with a non-success status.
    #[error("model endpoint returned HTTP {code}: {body}")]
    Status {
        /// HTTP status code.
        code: u16,
        /// A short, sanitised prefix of the response body.
        body: String,
    },
    /// The response body was not the expected shape.
    #[error("could not decode model response: {0}")]
    Decode(String),
    /// The response body exceeded the configured size bound.
    #[error("model response exceeded {limit} bytes")]
    TooLarge {
        /// The bound that was exceeded.
        limit: usize,
    },
    /// The model handle was shut down before the call could run.
    #[error("model call cancelled")]
    Cancelled,
}

impl ChatError {
    /// Whether repeating the identical request may succeed: a connection that
    /// was never established, HTTP 429, or a 5xx. Everything else (including a
    /// timeout, which has already spent the budget) is final.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Transport { connect, .. } => *connect,
            Self::Status { code, .. } => *code == 429 || (*code >= 500 && *code <= 599),
            Self::Timeout | Self::Decode(_) | Self::TooLarge { .. } | Self::Cancelled => false,
        }
    }

    /// A stable, low-cardinality label for metrics and logs.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Transport { .. } => "transport",
            Self::Status { .. } => "status",
            Self::Decode(_) => "decode",
            Self::TooLarge { .. } => "too_large",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A chat-completion endpoint with a model already bound to it.
///
/// Implementations must be cancellation-safe: dropping the returned future
/// abandons the call (and, for the HTTP providers, closes the request).
#[async_trait]
pub trait ChatModel: Send + Sync + fmt::Debug {
    /// Runs one completion.
    ///
    /// # Errors
    /// A [`ChatError`] when no usable completion was obtained within the budget.
    async fn complete(&self, request: ChatRequest) -> Result<ChatResponse, ChatError>;
}

#[async_trait]
impl<T: ChatModel + ?Sized> ChatModel for std::sync::Arc<T> {
    async fn complete(&self, request: ChatRequest) -> Result<ChatResponse, ChatError> {
        (**self).complete(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryability_is_limited_to_connect_429_and_5xx() {
        let status = |code| ChatError::Status {
            code,
            body: String::new(),
        };
        assert!(status(429).is_retryable());
        assert!(status(500).is_retryable());
        assert!(status(503).is_retryable());
        assert!(!status(400).is_retryable());
        assert!(!status(401).is_retryable());
        assert!(!status(404).is_retryable());
        assert!(
            ChatError::Transport {
                message: "refused".into(),
                connect: true
            }
            .is_retryable()
        );
        assert!(
            !ChatError::Transport {
                message: "reset mid-body".into(),
                connect: false
            }
            .is_retryable()
        );
        assert!(!ChatError::Timeout.is_retryable());
        assert!(!ChatError::Decode("x".into()).is_retryable());
        assert!(!ChatError::TooLarge { limit: 1 }.is_retryable());
        assert!(!ChatError::Cancelled.is_retryable());
    }

    #[test]
    fn finish_reason_maps_the_common_wire_values() {
        assert_eq!(FinishReason::from_wire(Some("stop")), FinishReason::Stop);
        assert_eq!(
            FinishReason::from_wire(Some("length")),
            FinishReason::Length
        );
        assert_eq!(
            FinishReason::from_wire(Some("content_filter")),
            FinishReason::ContentFilter
        );
        assert_eq!(FinishReason::from_wire(Some("load")), FinishReason::Other);
        assert_eq!(FinishReason::from_wire(None), FinishReason::Other);
    }
}
