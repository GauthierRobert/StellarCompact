//! Validate-after-parse with exactly one re-prompt, then Hold.
//!
//! [`ActionValidationLoop::decide`] turns one assembled prompt into a clean batch
//! of engine-accepted actions. See its documentation for the exact contract.

mod decision;
pub mod feedback;
mod run;

use stellar_engine::action::Action;
use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::state::{FactionId, GameState};
use stellar_engine::validation::ValidationResult;

pub use decision::{
    DecisionOutcome, DecisionTelemetry, HoldCause, RejectionKind, RejectionRecord,
    ValidatedDecision,
};
pub use run::{ActionValidationLoop, LoopOptions};

/// Decides whether one proposed action is legal for the acting faction right now.
///
/// This is the seam between the loop and the engine validator: the loop never
/// sees game state. Implemented by [`ValidationContext`] (the engine validator
/// bound to a state snapshot) and by any `Fn(&Action) -> ValidationResult`.
///
/// The check is called synchronously between model calls, so it must be quick
/// and must not block. For the future returned by `decide` to be `Send`, the
/// implementation must be `Sync`.
pub trait ActionCheck {
    /// The verdict on `action`. Rejection messages are fed back to the model, so
    /// they must reference only facts the acting faction may know.
    fn check(&self, action: &Action) -> ValidationResult;
}

impl<F> ActionCheck for F
where
    F: Fn(&Action) -> ValidationResult + ?Sized,
{
    fn check(&self, action: &Action) -> ValidationResult {
        self(action)
    }
}

/// The signature of the engine's action validator
/// (`stellar_engine::validation::validator::validate`).
pub type EngineValidateFn =
    fn(&GameState, &FactionId, &Action, &BalanceProfile, &LaneNetwork) -> ValidationResult;

/// The authoritative inputs for validating one Sovereign's turn, bound to the
/// engine validator: an [`ActionCheck`] over a state snapshot.
///
/// Everything here is an engine value; nothing is agent-supplied. Pass
/// `&LaneNetwork::empty()` when no lane graph is available (adjacency checks then
/// degrade to shape-only, as in the engine).
#[derive(Debug, Clone, Copy)]
pub struct ValidationContext<'a> {
    /// Authoritative state this turn (never mutated by validation).
    pub state: &'a GameState,
    /// The faction whose actions are being validated.
    pub actor: &'a FactionId,
    /// The active balance profile.
    pub profile: &'a BalanceProfile,
    /// The active-region lane graph.
    pub network: &'a LaneNetwork,
    validate: EngineValidateFn,
}

impl<'a> ValidationContext<'a> {
    /// Binds `validate` (normally the engine's validator function) to a snapshot.
    #[must_use]
    pub const fn new(
        state: &'a GameState,
        actor: &'a FactionId,
        profile: &'a BalanceProfile,
        network: &'a LaneNetwork,
        validate: EngineValidateFn,
    ) -> Self {
        Self {
            state,
            actor,
            profile,
            network,
            validate,
        }
    }
}

impl ActionCheck for ValidationContext<'_> {
    fn check(&self, action: &Action) -> ValidationResult {
        (self.validate)(self.state, self.actor, action, self.profile, self.network)
    }
}
