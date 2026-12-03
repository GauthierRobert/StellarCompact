//! The agent's reply for one tick.

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::macros::null_as_default;
use crate::state::FactionId;

use super::Action;

/// A negotiation-phase message to another faction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Recipient.
    pub to: FactionId,
    /// Message text (length caps are enforced by the validator/agent runtime).
    pub text: String,
}

canonical_record!(Message as "Message" { to => "to", text => "text" });

impl Message {
    /// Builds a message.
    #[must_use]
    pub fn new(to: FactionId, text: impl Into<String>) -> Self {
        Self {
            to,
            text: text.into(),
        }
    }
}

/// What a Sovereign returns for one tick: negotiation messages plus an ordered
/// list of actions.
///
/// Lenient by design at the top level (the schema is versioned and additive):
/// unknown top-level keys are ignored, absent/null lists are empty, and a newer
/// `schemaVersion` is preserved rather than rejected. A negative version is
/// malformed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase")]
pub struct AgentResponse {
    /// Messages for the negotiation phase.
    #[serde(default, deserialize_with = "null_as_default")]
    pub messages: Vec<Message>,
    /// Actions for the action phase, in submission order.
    #[serde(default, deserialize_with = "null_as_default")]
    pub actions: Vec<Action>,
    /// Schema version the agent wrote against (`>= 0`).
    #[serde(default)]
    pub schema_version: i32,
}

canonical_record!(AgentResponse as "AgentResponse" {
    messages => "messages",
    actions => "actions",
    schema_version => "schemaVersion",
});

impl AgentResponse {
    /// The schema version this engine speaks.
    pub const CURRENT_SCHEMA_VERSION: i32 = 1;

    /// A response at the current schema version.
    #[must_use]
    pub fn now(messages: Vec<Message>, actions: Vec<Action>) -> Self {
        Self {
            messages,
            actions,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
        }
    }

    /// The idle response: a single explicit `Hold`, no messages.
    #[must_use]
    pub fn hold() -> Self {
        Self::now(Vec::new(), vec![Action::hold()])
    }
}

impl Serialize for AgentResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for AgentResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let response = Self::deserialize(deserializer)?;
        if response.schema_version < 0 {
            return Err(serde::de::Error::custom(
                "AgentResponse.schemaVersion must be >= 0",
            ));
        }
        Ok(response)
    }
}
