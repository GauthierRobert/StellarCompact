//! Names of the metrics this crate emits through the [`metrics`] facade.
//!
//! The server installs the recorder/exporter; without one these are no-ops.

/// Counter: model calls, labelled `provider`, `tier`, `outcome`
/// (`ok` or a [`ChatError::kind`](crate::chat::ChatError::kind)).
pub const LLM_REQUESTS_TOTAL: &str = "llm_requests_total";
/// Histogram (seconds): wall time of one model call, labelled `provider`, `tier`.
/// Excludes time spent queued behind the concurrency limit.
pub const LLM_REQUEST_DURATION_SECONDS: &str = "llm_request_duration_seconds";
/// Histogram (seconds): time a call waited for a concurrency permit, labelled
/// `provider`, `tier`.
pub const LLM_QUEUE_WAIT_SECONDS: &str = "llm_queue_wait_seconds";
/// Counter: rejected model output, labelled `reason` (a parse rejection code or an
/// engine rejection reason).
pub const AGENT_ACTIONS_REJECTED_TOTAL: &str = "agent_actions_rejected_total";
/// Counter: second model calls issued by the validation loop.
pub const AGENT_REPROMPTS_TOTAL: &str = "agent_reprompts_total";
/// Counter: decisions that ended with no valid action, labelled `cause`.
pub const AGENT_HOLDS_TOTAL: &str = "agent_holds_total";
