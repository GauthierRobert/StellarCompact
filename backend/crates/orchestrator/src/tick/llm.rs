//! The seat played by a language model.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Semaphore;

use stellar_agent::chat::{ChatModelRegistry, ModelTier};
use stellar_agent::prompt::{AssembledPrompt, PromptAssembler, PromptError, SovereignConfig};
use stellar_agent::validate::{
    ActionValidationLoop, DecisionOutcome, HoldCause, ValidatedDecision, ValidationContext,
};
use stellar_engine::state::FactionId;
use stellar_engine::validation::validator::validate;

use crate::telemetry;
use crate::view::WorldViewBuilder;

use super::{PhaseCall, Seat, SeatDecision, SeatError, TickContext, TickPhase};

/// A seat played by a model: build the fog view, assemble the prompt, run the
/// validate → one re-prompt → Hold loop under the phase deadline.
///
/// The model is asked the same question in every phase (the response carries
/// both messages and actions). A negotiation round returns only the messages;
/// the action phase returns only the validated actions.
///
/// # One call instead of two
///
/// If the action-phase prompt is identical to the prompt of this seat's last
/// negotiation call in the same tick — same state, and nobody has messaged this
/// seat since — the actions that call already produced and validated are used
/// and the model is not called again. A negotiation call that failed for a
/// reason unrelated to the model's answer (timeout, transport, cancellation) is
/// never reused. Disable with [`with_call_reuse(false)`](Self::with_call_reuse).
///
/// The model, its provider and its endpoint are chosen by the registry's
/// configuration; this type only names a [`ModelTier`].
pub struct LlmSeat {
    faction_id: FactionId,
    config: SovereignConfig,
    tier: Option<ModelTier>,
    models: Arc<ChatModelRegistry>,
    prompt_assembler: Arc<PromptAssembler>,
    validation_loop: Arc<ActionValidationLoop>,
    reuse_calls: bool,
    /// Bounds the model calls of one match (shared by its model seats), so a match with
    /// many of them queues behind itself instead of taking the whole provider budget.
    match_gate: Option<Arc<Semaphore>>,
    last_negotiation: Option<(AssembledPrompt, ValidatedDecision)>,
    last_decision: Option<ValidatedDecision>,
}

impl LlmSeat {
    /// A model seat. `tier: None` uses the config's tier
    /// ([`SovereignConfig::model_tier`]).
    #[must_use]
    pub fn new(
        faction_id: FactionId,
        config: SovereignConfig,
        tier: Option<ModelTier>,
        models: Arc<ChatModelRegistry>,
        prompt_assembler: Arc<PromptAssembler>,
        validation_loop: Arc<ActionValidationLoop>,
    ) -> Self {
        Self {
            faction_id,
            config,
            tier,
            models,
            prompt_assembler,
            validation_loop,
            reuse_calls: true,
            match_gate: None,
            last_negotiation: None,
            last_decision: None,
        }
    }

    /// Whether the action phase may reuse an identical negotiation call
    /// (default `true`).
    #[must_use]
    pub const fn with_call_reuse(mut self, reuse: bool) -> Self {
        self.reuse_calls = reuse;
        self
    }

    /// Shares `gate` with the other model seats of the same match: a model call waits for
    /// one of its permits (up to the phase deadline — then the seat Holds for the phase).
    #[must_use]
    pub fn with_match_gate(mut self, gate: Arc<Semaphore>) -> Self {
        self.match_gate = Some(gate);
        self
    }

    /// The persona, goals and constraints this seat plays.
    #[must_use]
    pub const fn config(&self) -> &SovereignConfig {
        &self.config
    }

    /// The tier this seat routes to.
    #[must_use]
    pub fn tier(&self) -> ModelTier {
        self.tier.unwrap_or_else(|| self.config.model_tier())
    }

    /// The loop's verdict on this seat's most recent model answer (attempts,
    /// rejections, hold cause, token usage) — for logs and persistence.
    #[must_use]
    pub const fn last_decision(&self) -> Option<&ValidatedDecision> {
        self.last_decision.as_ref()
    }
}

impl fmt::Debug for LlmSeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmSeat")
            .field("faction_id", &self.faction_id)
            .field("tier", &self.tier())
            .field("reuse_calls", &self.reuse_calls)
            .finish_non_exhaustive()
    }
}

/// True iff the decision reflects the model's answer rather than a failure to
/// obtain one.
const fn reflects_an_answer(decision: &ValidatedDecision) -> bool {
    !matches!(
        decision.outcome,
        DecisionOutcome::Hold(HoldCause::Timeout | HoldCause::ModelError | HoldCause::Cancelled)
    )
}

#[async_trait]
impl Seat for LlmSeat {
    fn faction_id(&self) -> &FactionId {
        &self.faction_id
    }

    async fn decide(
        &mut self,
        ctx: &TickContext,
        call: PhaseCall,
    ) -> Result<SeatDecision, SeatError> {
        let view = WorldViewBuilder::build_with_profile(
            &ctx.state,
            &ctx.adjacency,
            &self.faction_id,
            ctx.inbox.for_recipient(&self.faction_id),
            &ctx.profile,
        )?;
        let prompt = match self.prompt_assembler.assemble(&self.config, &view) {
            Ok(prompt) => prompt,
            // What other seats wrote must never cost this seat its turn: over budget, the
            // prompt is assembled again without the inbox. (The inbox is bounded and trimmed
            // fairly upstream; this is the backstop for a small model budget.)
            Err(PromptError::BudgetExceeded { .. }) if !view.inbox.is_empty() => {
                metrics::counter!(telemetry::LLM_INBOX_DROPPED_TOTAL).increment(1);
                tracing::warn!(faction = %self.faction_id, messages = view.inbox.len(), "the prompt is over budget; assembling it without the inbox");
                let bare = WorldViewBuilder::build_with_profile(
                    &ctx.state,
                    &ctx.adjacency,
                    &self.faction_id,
                    &[],
                    &ctx.profile,
                )?;
                self.prompt_assembler
                    .assemble(&self.config, &bare)
                    .map_err(|e| SeatError::Prompt(e.to_string()))?
            }
            Err(error) => return Err(SeatError::Prompt(error.to_string())),
        };

        // Taking the cache first means a cancelled call leaves none behind.
        let cached = self.last_negotiation.take();
        if call.phase == TickPhase::Action
            && self.reuse_calls
            && let Some((asked, decision)) = cached
            && asked == prompt
        {
            metrics::counter!(telemetry::LLM_CALLS_REUSED_TOTAL).increment(1);
            tracing::debug!(faction = %self.faction_id, "action phase reuses the negotiation call");
            return Ok(SeatDecision::new(decision.valid_actions, Vec::new()));
        }

        // Per-match fairness: wait for one of this match's model slots, never past the
        // phase deadline. Without a slot the seat Holds for this phase.
        let _slot = match &self.match_gate {
            Some(gate) => {
                match tokio::time::timeout_at(call.deadline, Arc::clone(gate).acquire_owned()).await
                {
                    Ok(Ok(permit)) => Some(permit),
                    Ok(Err(_)) | Err(_) => {
                        metrics::counter!(telemetry::LLM_GATE_TIMEOUTS_TOTAL).increment(1);
                        return Ok(SeatDecision::default());
                    }
                }
            }
            None => None,
        };
        let model = self.models.model(self.tier());
        let check = ValidationContext::new(
            &ctx.state,
            &self.faction_id,
            &ctx.profile,
            &ctx.network,
            validate,
        );
        let decision = self
            .validation_loop
            .decide(&*model, &prompt, &check, call.deadline)
            .await;

        let seat_decision = match call.phase {
            TickPhase::Negotiation { .. } => {
                SeatDecision::new(Vec::new(), decision.messages.clone())
            }
            TickPhase::Action => SeatDecision::new(decision.valid_actions.clone(), Vec::new()),
        };
        if matches!(call.phase, TickPhase::Negotiation { .. }) && reflects_an_answer(&decision) {
            self.last_negotiation = Some((prompt, decision.clone()));
        }
        self.last_decision = Some(decision);
        Ok(seat_decision)
    }
}
