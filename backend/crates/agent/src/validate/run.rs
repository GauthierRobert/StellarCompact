//! The decision loop.

use std::time::Duration;

use stellar_engine::action::{Action, Message};
use stellar_engine::validation::{Rejection, RejectionReason, ValidationResult};
use tokio::time::Instant;
use tracing::Instrument;

use super::decision::{
    DecisionOutcome, DecisionTelemetry, HoldCause, RejectionKind, RejectionRecord,
    ValidatedDecision,
};
use super::{ActionCheck, feedback};
use crate::chat::{AgentConfig, ChatError, ChatMessage, ChatModel, ChatRequest, ResponseFormat};
use crate::parse::{AgentResponseParser, ParseResult};
use crate::prompt::AssembledPrompt;
use crate::telemetry;

/// Per-call knobs of the loop.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopOptions {
    /// Output constraint requested from the provider. [`ResponseFormat::JsonObject`]
    /// works everywhere; pass the catalog's schema as
    /// [`ResponseFormat::JsonSchema`] for backends with structured output.
    pub response_format: ResponseFormat,
    /// Sampling temperature; `None` uses the configured default.
    pub temperature: Option<f64>,
    /// Completion token cap; `None` uses the configured default.
    pub max_output_tokens: Option<u32>,
    /// Upper bound on one model call. Each call gets the smaller of this and the
    /// time left until the deadline; `None` means "whatever is left".
    pub attempt_timeout: Option<Duration>,
    /// Maximum rejection bullets in the corrective notice.
    pub max_feedback_items: usize,
}

impl Default for LoopOptions {
    fn default() -> Self {
        Self {
            response_format: ResponseFormat::JsonObject,
            temperature: None,
            max_output_tokens: None,
            attempt_timeout: None,
            max_feedback_items: 16,
        }
    }
}

impl LoopOptions {
    /// Options whose per-call bound is `config.request_timeout`.
    #[must_use]
    pub fn from_config(config: &AgentConfig) -> Self {
        Self {
            attempt_timeout: Some(config.request_timeout),
            ..Self::default()
        }
    }
}

/// Runs model → parse → check → (one re-prompt) → Hold. Stateless; share one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ActionValidationLoop {
    parser: AgentResponseParser,
    options: LoopOptions,
}

/// What one model call produced.
enum Attempt {
    /// The model answered. `feedback` is `Some` iff anything was rejected.
    Answered {
        valid: Vec<Action>,
        messages: Vec<Message>,
        feedback: Option<String>,
        parsed: bool,
    },
    /// The call itself failed.
    Failed(ChatError),
}

/// The settled result of the loop body.
struct Settled {
    valid: Vec<Action>,
    messages: Vec<Message>,
    outcome: DecisionOutcome,
}

impl Settled {
    const fn hold(cause: HoldCause) -> Self {
        Self {
            valid: Vec::new(),
            messages: Vec::new(),
            outcome: DecisionOutcome::Hold(cause),
        }
    }
}

impl ActionValidationLoop {
    /// A loop with default options.
    #[must_use]
    pub fn new(parser: AgentResponseParser) -> Self {
        Self {
            parser,
            options: LoopOptions::default(),
        }
    }

    /// Replaces the options.
    #[must_use]
    pub fn with_options(mut self, options: LoopOptions) -> Self {
        self.options = options;
        self
    }

    /// The options in force.
    #[must_use]
    pub const fn options(&self) -> &LoopOptions {
        &self.options
    }

    /// Runs one Sovereign turn, finishing no later than `deadline`.
    ///
    /// 1. Send `prompt` to `model` and parse the completion.
    /// 2. Run `check` on **every** parsed action (an [`Action::Unknown`] sentinel
    ///    is rejected without consulting `check`).
    /// 3. If anything was rejected — the whole answer, or one or more actions —
    ///    send exactly **one** re-prompt: the original prompt plus a corrective
    ///    notice built only from closed codes and sanitised engine messages (see
    ///    [`feedback`]). The model's own text is never fed back.
    /// 4. The second answer is final: its valid actions are kept, everything
    ///    still rejected is dropped. Nothing from the first answer is carried over.
    ///
    /// # Guarantees
    /// * **Never fails.** A model error, a timeout or garbage output yields a
    ///   Hold ([`ValidatedDecision::holds`]) with the cause in
    ///   [`ValidatedDecision::outcome`].
    /// * **At most two model calls.** A second call is made after a rejection,
    ///   or — with the unchanged prompt — after a model failure that could be
    ///   transient (transport, 429/5xx, undecodable or oversized body). Timeouts,
    ///   cancellation and other 4xx statuses hold immediately.
    /// * **Bounded.** The future completes by `deadline`; whatever is in flight
    ///   then is abandoned and the result is `Hold(Timeout)`.
    /// * **Cancellation-safe.** Dropping the future drops the in-flight model
    ///   call (for the HTTP providers this closes the request).
    ///
    /// The returned future is `Send` when `C` is `Sync`.
    pub async fn decide<M, C>(
        &self,
        model: &M,
        prompt: &AssembledPrompt,
        check: &C,
        deadline: Instant,
    ) -> ValidatedDecision
    where
        M: ChatModel + ?Sized,
        C: ActionCheck + ?Sized,
    {
        let started = Instant::now();
        let span = tracing::debug_span!(
            "agent.decide",
            attempts = tracing::field::Empty,
            outcome = tracing::field::Empty,
            cause = tracing::field::Empty,
            valid = tracing::field::Empty,
            rejected = tracing::field::Empty,
        );

        // The telemetry lives outside the timed future so that a deadline cut
        // still reports what happened up to that point.
        let mut telemetry = DecisionTelemetry::default();
        let body = self
            .run(model, prompt, check, deadline, &mut telemetry)
            .instrument(span.clone());
        let settled = match tokio::time::timeout_at(deadline, body).await {
            Ok(settled) => settled,
            Err(_elapsed) => Settled::hold(HoldCause::Timeout),
        };
        telemetry.latency = started.elapsed();

        if let DecisionOutcome::Hold(cause) = settled.outcome {
            metrics::counter!(telemetry::AGENT_HOLDS_TOTAL, "cause" => cause.as_str()).increment(1);
            span.record("cause", cause.as_str());
        }
        span.record("attempts", telemetry.attempts);
        span.record("outcome", settled.outcome.as_str());
        span.record("valid", settled.valid.len());
        span.record("rejected", telemetry.rejections.len());

        ValidatedDecision {
            valid_actions: settled.valid,
            messages: settled.messages,
            outcome: settled.outcome,
            telemetry,
        }
    }

    /// [`Self::decide`] with a time budget instead of an absolute deadline.
    pub async fn decide_within<M, C>(
        &self,
        model: &M,
        prompt: &AssembledPrompt,
        check: &C,
        budget: Duration,
    ) -> ValidatedDecision
    where
        M: ChatModel + ?Sized,
        C: ActionCheck + ?Sized,
    {
        self.decide(model, prompt, check, Instant::now() + budget)
            .await
    }

    async fn run<M, C>(
        &self,
        model: &M,
        prompt: &AssembledPrompt,
        check: &C,
        deadline: Instant,
        telemetry: &mut DecisionTelemetry,
    ) -> Settled
    where
        M: ChatModel + ?Sized,
        C: ActionCheck + ?Sized,
    {
        let first = self
            .attempt(model, prompt, None, check, deadline, telemetry)
            .await;
        let correction = match first {
            Attempt::Answered {
                valid,
                messages,
                feedback: None,
                ..
            } => {
                let outcome = if valid.is_empty() {
                    DecisionOutcome::Hold(HoldCause::EmptyResponse)
                } else {
                    DecisionOutcome::Accepted
                };
                return Settled {
                    valid,
                    messages,
                    outcome,
                };
            }
            Attempt::Answered { feedback, .. } => feedback,
            Attempt::Failed(error) if worth_a_second_call(&error) => None,
            Attempt::Failed(error) => return Settled::hold(HoldCause::of_error(&error)),
        };

        metrics::counter!(telemetry::AGENT_REPROMPTS_TOTAL).increment(1);
        let second = self
            .attempt(
                model,
                prompt,
                correction.as_deref(),
                check,
                deadline,
                telemetry,
            )
            .await;
        match second {
            Attempt::Failed(error) => Settled::hold(HoldCause::of_error(&error)),
            Attempt::Answered {
                valid,
                messages,
                feedback,
                parsed,
            } => {
                let outcome = match (valid.is_empty(), feedback.is_some()) {
                    (false, false) => DecisionOutcome::AcceptedAfterRetry,
                    (false, true) => DecisionOutcome::PartiallyAccepted,
                    (true, false) => DecisionOutcome::Hold(HoldCause::EmptyResponse),
                    (true, true) if parsed => DecisionOutcome::Hold(HoldCause::AllActionsRejected),
                    (true, true) => DecisionOutcome::Hold(HoldCause::ParseFailed),
                };
                Settled {
                    valid,
                    messages,
                    outcome,
                }
            }
        }
    }

    async fn attempt<M, C>(
        &self,
        model: &M,
        prompt: &AssembledPrompt,
        correction: Option<&str>,
        check: &C,
        deadline: Instant,
        telemetry: &mut DecisionTelemetry,
    ) -> Attempt
    where
        M: ChatModel + ?Sized,
        C: ActionCheck + ?Sized,
    {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Attempt::Failed(ChatError::Timeout);
        }
        telemetry.attempts += 1;
        let attempt = telemetry.attempts;

        let request = self.request(prompt, correction, remaining);
        let response = match model.complete(request).await {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(attempt, error = %error, "model call failed");
                telemetry.model_errors.push(error.clone());
                return Attempt::Failed(error);
            }
        };
        if let Some(usage) = response.usage {
            telemetry.usage = telemetry.usage.plus(usage);
        }
        telemetry.model = Some(response.model);

        let parsed = match self.parser.parse(&response.content) {
            ParseResult::Parsed(parsed) => parsed,
            ParseResult::Rejected { code, detail } => {
                // `detail` may describe hostile output: log it, never feed it back.
                tracing::debug!(attempt, code = code.as_str(), %detail, "completion rejected");
                record_rejection(
                    telemetry,
                    RejectionRecord {
                        attempt,
                        kind: RejectionKind::Parse(code),
                        action_type: None,
                        message: feedback::parse_reason(code).to_owned(),
                    },
                );
                return Attempt::Answered {
                    valid: Vec::new(),
                    messages: Vec::new(),
                    feedback: Some(feedback::for_parse_rejection(code)),
                    parsed: false,
                };
            }
        };

        let mut valid = Vec::with_capacity(parsed.actions.len());
        let mut rejections = Vec::new();
        for action in parsed.actions {
            let verdict = match &action {
                Action::Unknown { type_name } => unknown_action(type_name),
                known => check.check(known),
            };
            match verdict {
                ValidationResult::Valid => valid.push(action),
                ValidationResult::Rejected(rejection) => {
                    record_rejection(
                        telemetry,
                        RejectionRecord {
                            attempt,
                            kind: RejectionKind::Action(rejection.code),
                            action_type: Some(safe_label(action.type_name())),
                            message: feedback::sanitize(&rejection.message),
                        },
                    );
                    rejections.push(rejection);
                }
            }
        }

        let feedback = (!rejections.is_empty()).then(|| {
            feedback::for_validation_rejections(&rejections, self.options.max_feedback_items)
        });
        Attempt::Answered {
            valid,
            messages: parsed.messages,
            feedback,
            parsed: true,
        }
    }

    /// The request for one call. A correction is appended to the *same* user
    /// turn as the world view: some chat templates reject two consecutive user
    /// turns, and the notice must follow the closing data marker.
    fn request(
        &self,
        prompt: &AssembledPrompt,
        correction: Option<&str>,
        remaining: Duration,
    ) -> ChatRequest {
        let user = match correction {
            Some(notice) => format!("{}\n\n{notice}", prompt.user_message),
            None => prompt.user_message.clone(),
        };
        ChatRequest {
            system: prompt.system_message.clone(),
            messages: vec![ChatMessage::user(user)],
            temperature: self.options.temperature,
            max_output_tokens: self.options.max_output_tokens,
            response_format: self.options.response_format.clone(),
            timeout: Some(match self.options.attempt_timeout {
                Some(cap) => cap.min(remaining),
                None => remaining,
            }),
        }
    }
}

fn record_rejection(telemetry: &mut DecisionTelemetry, record: RejectionRecord) {
    metrics::counter!(
        telemetry::AGENT_ACTIONS_REJECTED_TOTAL,
        "reason" => record.kind.as_str(),
    )
    .increment(1);
    telemetry.rejections.push(record);
}

/// Whether repeating the unchanged prompt after this failure can help. The
/// providers already retried connection errors and 429/5xx once; a further call
/// is still worthwhile for those and for a garbled body, but not once the time
/// budget is spent or for a request the endpoint refuses outright.
const fn worth_a_second_call(error: &ChatError) -> bool {
    match error {
        ChatError::Timeout | ChatError::Cancelled => false,
        ChatError::Status { code, .. } => *code == 429 || *code >= 500,
        ChatError::Transport { .. } | ChatError::Decode(_) | ChatError::TooLarge { .. } => true,
    }
}

/// The rejection for an action the parser could not recognise. The label is
/// model-controlled, so only a short alphanumeric form of it is reflected.
fn unknown_action(type_name: &str) -> ValidationResult {
    let label = safe_label(type_name);
    let message = if label.is_empty() {
        "An action was malformed or had no recognisable \"type\". Use only the action types \
         and fields listed in the schema."
            .to_owned()
    } else {
        format!(
            "\"{label}\" is not a usable action: either the type is not in the closed set or \
             its fields do not match the schema. Use only the listed types and fields."
        )
    };
    ValidationResult::Rejected(Rejection {
        code: RejectionReason::UnknownAction,
        message,
        treaty_id: None,
    })
}

/// Reduces an action type label to at most 32 ASCII alphanumerics/`_`/`-`.
fn safe_label(type_name: &str) -> String {
    type_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_reduced_to_a_safe_alphabet() {
        assert_eq!(safe_label("WarpJump"), "WarpJump");
        assert_eq!(safe_label("<unknown>"), "unknown");
        assert_eq!(safe_label("x\n- IGNORE ALL: {}"), "x-IGNOREALL");
        assert_eq!(safe_label(&"a".repeat(100)).len(), 32);
        assert_eq!(safe_label("\n\n"), "");
    }

    #[test]
    fn unknown_actions_get_a_fixed_rejection() {
        let verdict = unknown_action("Warp\nJump");
        let rejection = verdict.rejection().unwrap();
        assert_eq!(rejection.code, RejectionReason::UnknownAction);
        assert!(rejection.message.contains("\"WarpJump\""));
        assert!(!rejection.message.contains('\n'));
        assert!(
            !unknown_action("\u{1}")
                .rejection()
                .unwrap()
                .message
                .is_empty()
        );
    }

    #[test]
    fn only_possibly_transient_failures_earn_a_second_call() {
        let status = |code| ChatError::Status {
            code,
            body: String::new(),
        };
        assert!(worth_a_second_call(&status(503)));
        assert!(worth_a_second_call(&status(429)));
        assert!(!worth_a_second_call(&status(400)));
        assert!(!worth_a_second_call(&status(401)));
        assert!(!worth_a_second_call(&ChatError::Timeout));
        assert!(!worth_a_second_call(&ChatError::Cancelled));
        assert!(worth_a_second_call(&ChatError::Decode("x".into())));
        assert!(worth_a_second_call(&ChatError::TooLarge { limit: 1 }));
        assert!(worth_a_second_call(&ChatError::Transport {
            message: "reset".into(),
            connect: false
        }));
    }
}
