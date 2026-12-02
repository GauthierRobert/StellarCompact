//! The outcome of one Sovereign turn.

use std::time::Duration;

use stellar_engine::action::{Action, Message};
use stellar_engine::validation::RejectionReason;

use crate::chat::{ChatError, TokenUsage};
use crate::parse::ParseRejectionCode;

/// Why a decision carries no action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoldCause {
    /// The model answered with a valid response that contains no action.
    EmptyResponse,
    /// The final answer could not be parsed at all.
    ParseFailed,
    /// The final answer parsed, but every action in it was rejected.
    AllActionsRejected,
    /// The caller's deadline (or the model's own time budget) ran out.
    Timeout,
    /// The model call failed (transport, HTTP status, undecodable body).
    ModelError,
    /// The model handle was shut down.
    Cancelled,
}

impl HoldCause {
    /// A stable label for metrics and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EmptyResponse => "empty_response",
            Self::ParseFailed => "parse_failed",
            Self::AllActionsRejected => "all_rejected",
            Self::Timeout => "timeout",
            Self::ModelError => "model_error",
            Self::Cancelled => "cancelled",
        }
    }

    pub(crate) const fn of_error(error: &ChatError) -> Self {
        match error {
            ChatError::Timeout => Self::Timeout,
            ChatError::Cancelled => Self::Cancelled,
            ChatError::Transport { .. }
            | ChatError::Status { .. }
            | ChatError::Decode(_)
            | ChatError::TooLarge { .. } => Self::ModelError,
        }
    }
}

/// How a decision was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecisionOutcome {
    /// The first answer was fully valid.
    Accepted,
    /// The second answer was fully valid.
    AcceptedAfterRetry,
    /// The second answer still had rejections; its valid actions were kept.
    PartiallyAccepted,
    /// No valid action: the faction idles this phase.
    Hold(HoldCause),
}

impl DecisionOutcome {
    /// A stable label for metrics and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::AcceptedAfterRetry => "accepted_after_retry",
            Self::PartiallyAccepted => "partially_accepted",
            Self::Hold(_) => "hold",
        }
    }
}

/// What was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RejectionKind {
    /// The whole answer was unusable.
    Parse(ParseRejectionCode),
    /// One action was refused.
    Action(RejectionReason),
}

impl RejectionKind {
    /// The stable code name (`NO_JSON`, `NOT_OWNED`, …), also the `reason` label
    /// of `agent_actions_rejected_total`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parse(code) => code.as_str(),
            Self::Action(reason) => reason.name(),
        }
    }
}

/// One rejection observed during a decision. Safe to log and persist: `message`
/// is a fixed sentence (parse) or the sanitised engine message (action), never
/// raw model text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectionRecord {
    /// Which model answer it came from (1 or 2).
    pub attempt: u8,
    /// The reason code.
    pub kind: RejectionKind,
    /// The rejected action's type (`None` for a parse rejection). An unknown
    /// type's label is reduced to a short alphanumeric form.
    pub action_type: Option<String>,
    /// The explanation that was (or would have been) fed back.
    pub message: String,
}

/// What a decision cost and how it went.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecisionTelemetry {
    /// Model calls started (0–2).
    pub attempts: u8,
    /// Every rejection across both answers.
    pub rejections: Vec<RejectionRecord>,
    /// Wall time from the start of `decide` to its return.
    pub latency: Duration,
    /// Token usage summed over the answers that reported it.
    pub usage: TokenUsage,
    /// The model that produced the last answer, as the provider reported it.
    pub model: Option<String>,
    /// Failed model calls, in order.
    pub model_errors: Vec<ChatError>,
}

impl DecisionTelemetry {
    /// Number of rejections across both answers.
    #[must_use]
    pub fn rejected_count(&self) -> usize {
        self.rejections.len()
    }
}

/// The clean, engine-validated outcome of one Sovereign turn: only actions that
/// passed the [`ActionCheck`](super::ActionCheck), in submission order.
///
/// An empty `valid_actions` **is** a Hold; no `Hold` action is materialised. (A
/// model that explicitly answers with a `Hold` action gets that action back —
/// it is a valid action, not an empty batch.)
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedDecision {
    /// The actions that passed validation; empty on a Hold.
    pub valid_actions: Vec<Action>,
    /// The negotiation messages of the answer the actions came from. They are not
    /// engine-validated here; their text is length-capped by the parser.
    pub messages: Vec<Message>,
    /// How the decision was reached.
    pub outcome: DecisionOutcome,
    /// Attempts, rejections, latency and token usage.
    pub telemetry: DecisionTelemetry,
}

impl ValidatedDecision {
    /// True iff no valid action survived (the faction idles this phase).
    #[must_use]
    pub fn holds(&self) -> bool {
        self.valid_actions.is_empty()
    }

    /// True iff a second model call was made. At most one ever is.
    #[must_use]
    pub const fn re_prompted(&self) -> bool {
        self.telemetry.attempts > 1
    }

    /// Why the faction holds, if it does.
    #[must_use]
    pub const fn hold_cause(&self) -> Option<HoldCause> {
        match self.outcome {
            DecisionOutcome::Hold(cause) => Some(cause),
            _ => None,
        }
    }
}
