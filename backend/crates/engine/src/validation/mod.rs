//! Action validation: the verdict vocabulary shared by the engine and its callers.
//!
//! Agents are untrusted. Every proposed action is checked against the current
//! state before resolution; an action that fails is rejected with a
//! machine-readable [`RejectionReason`] and a human-readable message, which the
//! orchestrator feeds back to the agent for its single retry.

/// The action validator (rule checks against the current state).
pub mod validator;

use serde::Serialize;
use serde::ser::SerializeStruct;

use crate::compat::is_blank;
use crate::hash::{Canonical, RecordWriter};
use crate::macros::java_enum;
use crate::state::TreatyId;

java_enum! {
    /// Why an action was rejected. The set is closed and its names are part of
    /// the agent-facing contract.
    pub enum RejectionReason as "RejectionReason" {
        /// The faction cannot pay the action's cost.
        InsufficientResources => "INSUFFICIENT_RESOURCES",
        /// The faction does not own the system, planet, fleet, route or order.
        NotOwned => "NOT_OWNED",
        /// The target is not adjacent to (or not reachable from) the origin.
        NotAdjacent => "NOT_ADJACENT",
        /// The espionage target's intel is already revealed to the faction.
        AlreadyRevealed => "ALREADY_REVEALED",
        /// The requested path does not exist on the lane network.
        NoPath => "NO_PATH",
        /// An active treaty forbids the action.
        TreatyForbids => "TREATY_FORBIDS",
        /// A required technology is not unlocked.
        TechPrereqMissing => "TECH_PREREQ_MISSING",
        /// The planet has no free building slot (or the slot is taken).
        NoFreeSlot => "NO_FREE_SLOT",
        /// The action requires a state of war that does not exist.
        NotAtWar => "NOT_AT_WAR",
        /// The action references something that does not exist.
        TargetUnknown => "TARGET_UNKNOWN",
        /// The trade offer has expired or is no longer open.
        OfferExpired => "OFFER_EXPIRED",
        /// The faction targeted itself.
        SelfTarget => "SELF_TARGET",
        /// The action requires peace but the factions are at war.
        NotAtPeace => "NOT_AT_PEACE",
        /// The action is structurally invalid.
        Malformed => "MALFORMED",
        /// The action's type is not one this engine knows.
        UnknownAction => "UNKNOWN_ACTION",
    }
}

/// A [`Rejection`] was built with a blank message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("rejection message must be non-blank")]
pub struct BlankRejectionMessage;

/// The reason an action was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    /// Machine-readable reason.
    pub code: RejectionReason,
    /// Human-readable explanation, fed back to the agent. Never blank.
    pub message: String,
    /// The treaty that forbids the action, when [`RejectionReason::TreatyForbids`].
    pub treaty_id: Option<TreatyId>,
}

impl Rejection {
    /// Builds a rejection.
    ///
    /// # Errors
    /// [`BlankRejectionMessage`] if `message` is blank.
    pub fn new(
        code: RejectionReason,
        message: impl Into<String>,
        treaty_id: Option<TreatyId>,
    ) -> Result<Self, BlankRejectionMessage> {
        let message = message.into();
        if is_blank(&message) {
            return Err(BlankRejectionMessage);
        }
        Ok(Self {
            code,
            message,
            treaty_id,
        })
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl Canonical for Rejection {
    fn write_canonical(&self, out: &mut String) {
        RecordWriter::new(out, "Rejected")
            .field("code", &self.code)
            .field("message", &self.message)
            .field("treatyId", &self.treaty_id)
            .finish();
    }
}

/// The verdict on one proposed action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum ValidationResult {
    /// The action may be resolved.
    Valid,
    /// The action is refused.
    Rejected(Rejection),
}

impl ValidationResult {
    /// The accepting verdict.
    pub const fn valid() -> Self {
        Self::Valid
    }

    /// A refusal with no treaty attached.
    ///
    /// # Panics
    /// If `message` is blank — rejection messages are engine-authored literals,
    /// so a blank one is a programming error. Use [`Rejection::new`] for
    /// messages built from data.
    pub fn reject(code: RejectionReason, message: impl Into<String>) -> Self {
        Self::build(code, message.into(), None)
    }

    /// A refusal naming the treaty that forbids the action.
    ///
    /// # Panics
    /// If `message` is blank (see [`Self::reject`]).
    pub fn reject_treaty(
        code: RejectionReason,
        treaty_id: TreatyId,
        message: impl Into<String>,
    ) -> Self {
        Self::build(code, message.into(), Some(treaty_id))
    }

    fn build(code: RejectionReason, message: String, treaty_id: Option<TreatyId>) -> Self {
        match Rejection::new(code, message, treaty_id) {
            Ok(rejection) => Self::Rejected(rejection),
            Err(e) => panic!("{e}"),
        }
    }

    /// True iff the action was accepted.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        matches!(self, Self::Valid)
    }

    /// The refusal, if the action was rejected.
    #[must_use]
    pub const fn rejection(&self) -> Option<&Rejection> {
        match self {
            Self::Valid => None,
            Self::Rejected(rejection) => Some(rejection),
        }
    }

    /// The rejection code, if the action was rejected.
    #[must_use]
    pub const fn code(&self) -> Option<RejectionReason> {
        match self {
            Self::Valid => None,
            Self::Rejected(rejection) => Some(rejection.code),
        }
    }

    /// Converts the verdict into a `Result` for `?`-style flows.
    ///
    /// # Errors
    /// The [`Rejection`] if the action was refused.
    pub fn into_result(self) -> Result<(), Rejection> {
        match self {
            Self::Valid => Ok(()),
            Self::Rejected(rejection) => Err(rejection),
        }
    }
}

impl From<Rejection> for ValidationResult {
    fn from(rejection: Rejection) -> Self {
        Self::Rejected(rejection)
    }
}

impl Canonical for ValidationResult {
    fn write_canonical(&self, out: &mut String) {
        match self {
            Self::Valid => RecordWriter::new(out, "Valid").finish(),
            Self::Rejected(rejection) => rejection.write_canonical(out),
        }
    }
}

/// Wire shape (output only): `{"valid":true}` or
/// `{"code":..,"message":..,"treatyId":..|null,"valid":false}`.
impl Serialize for ValidationResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Valid => {
                let mut s = serializer.serialize_struct("Valid", 1)?;
                s.serialize_field("valid", &true)?;
                s.end()
            }
            Self::Rejected(rejection) => {
                let mut s = serializer.serialize_struct("Rejected", 4)?;
                s.serialize_field("code", &rejection.code)?;
                s.serialize_field("message", &rejection.message)?;
                s.serialize_field("treatyId", &rejection.treaty_id)?;
                s.serialize_field("valid", &false)?;
                s.end()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::canonical;

    #[test]
    fn reasons_keep_their_order_and_names() {
        let names: Vec<_> = RejectionReason::ALL.iter().map(|r| r.name()).collect();
        assert_eq!(
            names,
            [
                "INSUFFICIENT_RESOURCES",
                "NOT_OWNED",
                "NOT_ADJACENT",
                "ALREADY_REVEALED",
                "NO_PATH",
                "TREATY_FORBIDS",
                "TECH_PREREQ_MISSING",
                "NO_FREE_SLOT",
                "NOT_AT_WAR",
                "TARGET_UNKNOWN",
                "OFFER_EXPIRED",
                "SELF_TARGET",
                "NOT_AT_PEACE",
                "MALFORMED",
                "UNKNOWN_ACTION",
            ]
        );
    }

    #[test]
    fn verdict_accessors() {
        assert!(ValidationResult::valid().is_valid());
        assert_eq!(ValidationResult::valid().code(), None);
        assert_eq!(ValidationResult::valid().into_result(), Ok(()));

        let rejected = ValidationResult::reject(RejectionReason::NotOwned, "not yours");
        assert!(!rejected.is_valid());
        assert_eq!(rejected.code(), Some(RejectionReason::NotOwned));
        let rejection = rejected.rejection().cloned().unwrap();
        assert_eq!(rejection.message, "not yours");
        assert_eq!(rejection.treaty_id, None);
        assert_eq!(rejection.to_string(), "NOT_OWNED: not yours");
        assert_eq!(rejected.into_result(), Err(rejection));
    }

    #[test]
    fn blank_messages_are_refused() {
        let err = Rejection::new(RejectionReason::Malformed, "  ", None).unwrap_err();
        assert_eq!(err, BlankRejectionMessage);
    }

    /// Shapes recorded from the original JVM implementation.
    #[test]
    fn wire_and_canonical_shapes_match_the_reference() {
        let rejected = ValidationResult::reject_treaty(
            RejectionReason::TreatyForbids,
            TreatyId::new("t1"),
            "msg",
        );
        assert_eq!(
            canonical(&rejected),
            "Rejected{code=RejectionReason.TREATY_FORBIDS,message=String(msg),\
             treatyId=TreatyId{value=String(t1)}}"
        );
        assert_eq!(
            serde_json::to_string(&rejected).unwrap(),
            r#"{"code":"TREATY_FORBIDS","message":"msg","treatyId":"t1","valid":false}"#
        );
        assert_eq!(
            serde_json::to_string(&ValidationResult::valid()).unwrap(),
            r#"{"valid":true}"#
        );
        assert_eq!(canonical(&ValidationResult::valid()), "Valid{}");

        let plain = ValidationResult::reject(RejectionReason::NoPath, "nope");
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"code":"NO_PATH","message":"nope","treatyId":null,"valid":false}"#
        );
    }
}
