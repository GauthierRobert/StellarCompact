//! Stellar Compact agent runtime — turns a fog-filtered world view into a clean,
//! engine-validated batch of [`Action`](stellar_engine::action::Action)s by asking
//! a language model.
//!
//! | module | contents |
//! |---|---|
//! | [`chat`] | the provider-neutral [`chat::ChatModel`] seam, the Ollama and OpenAI-compatible HTTP providers, tier routing ([`chat::ChatModelRegistry`]) and [`chat::AgentConfig`] |
//! | [`prompt`] | [`prompt::SovereignConfig`], [`prompt::PromptAssembler`], the closed-set [`prompt::ActionSchemaCatalog`] and the `AgentResponse` JSON Schema |
//! | [`parse`] | [`parse::AgentResponseParser`] — the untrusted-text boundary |
//! | [`validate`] | [`validate::ActionValidationLoop`] — parse → check → exactly one re-prompt → Hold |
//! | [`telemetry`] | metric names emitted by this crate |
//!
//! # Invariants
//!
//! * **Provider neutrality.** Which protocol, endpoint and model answer a seat is
//!   decided only by [`chat::AgentConfig`]. Nothing outside `chat::ollama` /
//!   `chat::openai` knows a wire format, and no model name appears in code paths.
//! * **Closed agent I/O.** Model text only ever becomes an `Action` through
//!   [`parse::AgentResponseParser`]; unknown or malformed actions are never
//!   guessed, they are rejected.
//! * **The galaxy never waits on one brain.** [`validate::ActionValidationLoop::decide`]
//!   never returns an error and never outlives its deadline: every failure mode
//!   degrades to a Hold (an empty action list) with the cause recorded.
//! * **Nothing here is deterministic game logic.** Model output is not
//!   reproducible; the *recorded* validated actions are what replays use.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod chat;
pub mod parse;
pub mod prompt;
pub mod telemetry;
pub mod validate;

#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
