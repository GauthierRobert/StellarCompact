//! Test doubles for this crate's tests and for downstream crates (feature
//! `testkit`). Nothing here talks to a network.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use stellar_engine::action::Action;
use stellar_engine::validation::{RejectionReason, ValidationResult};

use crate::chat::{ChatError, ChatModel, ChatRequest, ChatResponse, FinishReason, TokenUsage};

/// The `model` every scripted completion reports.
pub const SCRIPTED_MODEL_NAME: &str = "scripted";

/// One canned turn of a [`ScriptedChatModel`].
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptedTurn {
    /// Answer with this completion text.
    Reply(String),
    /// Fail with this error.
    Fail(ChatError),
    /// Wait (tokio time — works under `start_paused`), then answer.
    DelayedReply(Duration, String),
    /// Never answer: the call only ends when its future is dropped.
    Hang,
}

/// A deterministic [`ChatModel`]: returns queued turns in order and records
/// every request. Once the queue is empty it answers with empty text.
#[derive(Debug, Default)]
pub struct ScriptedChatModel {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    turns: VecDeque<ScriptedTurn>,
    requests: Vec<ChatRequest>,
}

impl ScriptedChatModel {
    /// A model that will answer with `replies`, in order.
    #[must_use]
    pub fn new<I, S>(replies: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let model = Self::default();
        for reply in replies {
            model.push(ScriptedTurn::Reply(reply.into()));
        }
        model
    }

    /// A model that plays `turns`, in order.
    #[must_use]
    pub fn with_turns(turns: impl IntoIterator<Item = ScriptedTurn>) -> Self {
        let model = Self::default();
        for turn in turns {
            model.push(turn);
        }
        model
    }

    /// Appends a turn to the script.
    pub fn push(&self, turn: ScriptedTurn) {
        self.lock().turns.push_back(turn);
    }

    /// Appends a completion to the script.
    pub fn push_reply(&self, reply: impl Into<String>) {
        self.push(ScriptedTurn::Reply(reply.into()));
    }

    /// Appends a failure to the script.
    pub fn push_error(&self, error: ChatError) {
        self.push(ScriptedTurn::Fail(error));
    }

    /// How many times the model was called.
    #[must_use]
    pub fn call_count(&self) -> usize {
        self.lock().requests.len()
    }

    /// Every request received so far, oldest first.
    #[must_use]
    pub fn requests(&self) -> Vec<ChatRequest> {
        self.lock().requests.clone()
    }

    /// The full text of request `index`: the system prompt and every message,
    /// newline-separated.
    ///
    /// # Panics
    /// If fewer than `index + 1` calls were made.
    #[must_use]
    pub fn prompt_text(&self, index: usize) -> String {
        let state = self.lock();
        let request = &state.requests[index];
        let mut text = request.system.clone();
        for message in &request.messages {
            text.push('\n');
            text.push_str(&message.content);
        }
        text
    }

    /// Turns not yet consumed.
    #[must_use]
    pub fn remaining_turns(&self) -> usize {
        self.lock().turns.len()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl ChatModel for ScriptedChatModel {
    async fn complete(&self, request: ChatRequest) -> Result<ChatResponse, ChatError> {
        let turn = {
            let mut state = self.lock();
            state.requests.push(request);
            state.turns.pop_front()
        };
        let content = match turn {
            None => String::new(),
            Some(ScriptedTurn::Reply(text)) => text,
            Some(ScriptedTurn::Fail(error)) => return Err(error),
            Some(ScriptedTurn::DelayedReply(delay, text)) => {
                tokio::time::sleep(delay).await;
                text
            }
            Some(ScriptedTurn::Hang) => std::future::pending().await,
        };
        Ok(ChatResponse {
            usage: Some(TokenUsage {
                prompt_tokens: 10,
                completion_tokens: 5,
            }),
            content,
            model: SCRIPTED_MODEL_NAME.to_owned(),
            finish_reason: FinishReason::Stop,
        })
    }
}

/// An [`ActionCheck`](crate::validate::ActionCheck) that accepts everything.
#[must_use]
pub fn accept_all() -> impl Fn(&Action) -> ValidationResult + Send + Sync + Copy {
    |_action| ValidationResult::Valid
}

/// An [`ActionCheck`](crate::validate::ActionCheck) that rejects every action
/// whose wire type is `action_type` with `reason`/`message`, and accepts the rest.
pub fn reject_type(
    action_type: &'static str,
    reason: RejectionReason,
    message: &'static str,
) -> impl Fn(&Action) -> ValidationResult + Send + Sync + Copy {
    move |action| {
        if action.type_name() == action_type {
            ValidationResult::reject(reason, message)
        } else {
            ValidationResult::Valid
        }
    }
}
