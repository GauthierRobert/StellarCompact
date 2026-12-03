//! Metric names emitted by this crate (recorded through the `metrics` facade).

/// Histogram: wall time of one whole tick (all phases + resolution), seconds.
pub const TICK_DURATION_SECONDS: &str = "orchestrator_tick_duration_seconds";

/// Histogram: wall time of one phase, seconds. Label `phase`:
/// `negotiation` | `action` | `resolution`.
pub const PHASE_DURATION_SECONDS: &str = "orchestrator_phase_duration_seconds";

/// Counter: seats that contributed nothing to a phase because they failed.
/// Labels `phase` (`negotiation` | `action`) and `cause`
/// (`timeout` | `error` | `panic`).
pub const SEAT_HOLDS_TOTAL: &str = "orchestrator_seat_holds_total";

/// Counter: validated actions handed to the resolver.
pub const ACTIONS_SUBMITTED_TOTAL: &str = "orchestrator_actions_submitted_total";

/// Counter: LLM seats that answered the action phase from their negotiation
/// call of the same tick instead of calling the model again.
pub const LLM_CALLS_REUSED_TOTAL: &str = "orchestrator_llm_calls_reused_total";
/// Counter: prompts that were over budget with their inbox and were assembled
/// again without it (the seat still played).
pub const LLM_INBOX_DROPPED_TOTAL: &str = "orchestrator_llm_inbox_dropped_total";
/// Counter: model seats that did not get one of their match's model slots
/// before the phase deadline (they Held for that phase).
pub const LLM_GATE_TIMEOUTS_TOTAL: &str = "orchestrator_llm_gate_timeouts_total";
