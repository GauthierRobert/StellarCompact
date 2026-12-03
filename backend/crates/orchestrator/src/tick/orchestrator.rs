//! The four-phase tick driver.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::Instrument;

use stellar_engine::action::{Action, Message};
use stellar_engine::resolve::{Resolver, SubmittedAction};
use stellar_engine::state::{FactionId, GameState};

use crate::telemetry;
use crate::view::Inbox;

use super::{
    HoldCause, PhaseCall, SeatDecision, SeatHandle, SeatHold, TickContext, TickPhase,
    TickProperties, TickResult,
};

/// A tick could not be run. Seat failures are never errors — they are Holds.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TickError {
    /// No seats were supplied.
    #[error("run_tick needs at least one seat")]
    NoSeats,
    /// Two seats play the same faction.
    #[error("two seats play faction '{0}'")]
    DuplicateSeat(FactionId),
    /// The resolver task panicked or was cancelled (runtime shutdown). No state
    /// was produced; the tick can be retried from the same context.
    #[error("resolution did not complete: {0}")]
    ResolutionFailed(String),
}

/// Drives single ticks. Stateless apart from its timings; share one per match
/// (or per server).
#[derive(Debug, Clone, Default)]
pub struct TickOrchestrator {
    properties: TickProperties,
}

/// What one fan-out gathered: a decision per seat that answered in time.
struct Gathered {
    decisions: BTreeMap<FactionId, SeatDecision>,
    holds: Vec<SeatHold>,
}

impl TickOrchestrator {
    /// An orchestrator pacing to `properties`.
    #[must_use]
    pub const fn new(properties: TickProperties) -> Self {
        Self { properties }
    }

    /// The timings in force.
    #[must_use]
    pub const fn properties(&self) -> &TickProperties {
        &self.properties
    }

    /// Runs one full tick for `seats` against `ctx` and returns the resolved
    /// state, the validated batch (the replay log entry), the events and the
    /// messages. Does not advance the tick number.
    ///
    /// Dropping the returned future aborts all seat tasks; the context is
    /// untouched, so the tick can simply be run again.
    ///
    /// # Errors
    /// [`TickError`] if `seats` is empty or has duplicates, or if the resolver
    /// task did not complete.
    pub async fn run_tick(
        &self,
        seats: &[SeatHandle],
        ctx: TickContext,
    ) -> Result<TickResult, TickError> {
        // Ascending faction id: the batch order never depends on the caller's
        // list order or on which task finished first.
        let mut ordered: Vec<SeatHandle> = seats.to_vec();
        ordered.sort_by(|a, b| a.faction_id().cmp(b.faction_id()));
        if ordered.is_empty() {
            return Err(TickError::NoSeats);
        }
        if let Some(pair) = ordered
            .windows(2)
            .find(|pair| pair[0].faction_id() == pair[1].faction_id())
        {
            return Err(TickError::DuplicateSeat(pair[0].faction_id().clone()));
        }

        let tick = ctx.state.tick;
        let span = tracing::info_span!("tick", tick, seats = ordered.len());
        let started = Instant::now();
        let result = self.run(&ordered, ctx, tick).instrument(span).await;
        metrics::histogram!(telemetry::TICK_DURATION_SECONDS)
            .record(started.elapsed().as_secs_f64());
        result
    }

    async fn run(
        &self,
        ordered: &[SeatHandle],
        ctx: TickContext,
        tick: i64,
    ) -> Result<TickResult, TickError> {
        let mut holds = Vec::new();
        // Mail is delivered to seated factions only.
        let seated: BTreeSet<FactionId> = ordered
            .iter()
            .map(|seat| seat.faction_id().clone())
            .collect();

        // --- Negotiation: each round perceives the inbox accumulated so far.
        let mut delivered: Inbox = (*ctx.inbox).clone();
        let mut outbox = Inbox::empty();
        let mut messages: Vec<Message> = Vec::new();
        for round in 0..self.properties.negotiation_rounds {
            let round_ctx = ctx.clone().with_inbox(delivered.clone());
            let gathered = self
                .fan_out(
                    ordered,
                    &round_ctx,
                    self.properties.negotiation_timeout,
                    TickPhase::Negotiation { round },
                )
                .await;
            holds.extend(gathered.holds);
            for (sender, decision) in &gathered.decisions {
                if decision.messages.is_empty() {
                    continue;
                }
                let limits = self.properties.inbox_limits;
                delivered =
                    delivered.route_seated(sender, &decision.messages, tick, limits, &seated);
                outbox = outbox.route_seated(sender, &decision.messages, tick, limits, &seated);
                messages.extend(decision.messages.iter().cloned());
            }
        }

        // --- Action: sees the inbox the negotiation rounds produced.
        let action_ctx = ctx.clone().with_inbox(delivered);
        let mut gathered = self
            .fan_out(
                ordered,
                &action_ctx,
                self.properties.action_timeout,
                TickPhase::Action,
            )
            .await;
        holds.extend(gathered.holds);
        drop(action_ctx);

        // --- The deterministic batch: seat order, then submission order.
        // What a seat says in the action phase — free-text messages and validated
        // `SendMessage` actions — is mail too: no round of this tick is left to
        // read it, so it goes into the outbox for the next tick.
        let limits = self.properties.inbox_limits;
        let mut batch = Vec::new();
        for seat in ordered {
            let decision = gathered
                .decisions
                .remove(seat.faction_id())
                .unwrap_or_default();
            let spoken: Vec<Message> = decision
                .messages
                .iter()
                .cloned()
                .chain(decision.valid_actions.iter().filter_map(|action| {
                    if let Action::SendMessage { to, text } = action {
                        Some(Message {
                            to: to.clone(),
                            text: text.clone(),
                        })
                    } else {
                        None
                    }
                }))
                .collect();
            if !spoken.is_empty() {
                outbox = outbox.route_seated(seat.faction_id(), &spoken, tick, limits, &seated);
                messages.extend(spoken);
            }
            for (order, action) in (0u32..).zip(decision.valid_actions) {
                batch.push(SubmittedAction::new(
                    seat.faction_id().clone(),
                    action,
                    order,
                ));
            }
        }
        metrics::counter!(telemetry::ACTIONS_SUBMITTED_TOTAL).increment(batch.len() as u64);

        // --- Resolution: one pure call, off the async workers.
        let TickContext {
            state,
            profile,
            network,
            ..
        } = ctx;
        // An aborted seat task may still hold the snapshot for a moment; then
        // the resolver works on a copy.
        let state: GameState = Arc::try_unwrap(state).unwrap_or_else(|shared| (*shared).clone());
        let seed = state.game_seed;
        let resolution_started = Instant::now();
        let (resolved, batch) = tokio::task::spawn_blocking(move || {
            let resolved = Resolver::resolve_result(state, &batch, &profile, seed, &network);
            (resolved, batch)
        })
        .instrument(tracing::debug_span!("phase", phase = "resolution"))
        .await
        .map_err(|e| TickError::ResolutionFailed(e.to_string()))?;
        metrics::histogram!(telemetry::PHASE_DURATION_SECONDS, "phase" => "resolution")
            .record(resolution_started.elapsed().as_secs_f64());

        tracing::debug!(
            submitted = batch.len(),
            events = resolved.events.len(),
            holds = holds.len(),
            "tick resolved"
        );
        Ok(TickResult {
            tick,
            resolved_state: resolved.state,
            submitted: batch,
            events: resolved.events,
            messages,
            outbox,
            holds,
        })
    }

    /// Asks every seat for one phase, one task per seat, under one deadline.
    /// A seat missing from the result timed out, errored or panicked.
    async fn fan_out(
        &self,
        ordered: &[SeatHandle],
        ctx: &TickContext,
        timeout: Duration,
        phase: TickPhase,
    ) -> Gathered {
        let started = Instant::now();
        let call = PhaseCall {
            phase,
            deadline: started + timeout,
        };
        let span = match phase {
            TickPhase::Negotiation { round } => {
                tracing::debug_span!("phase", phase = phase.name(), round)
            }
            TickPhase::Action => tracing::debug_span!("phase", phase = phase.name()),
        };

        let gathered = async {
            // Dropping the set (deadline, or this future being dropped) aborts
            // every task still running.
            let mut tasks = JoinSet::new();
            let mut pending: HashMap<tokio::task::Id, FactionId> = HashMap::new();
            for seat in ordered {
                let seat_span = tracing::debug_span!("seat", faction = %seat.faction_id());
                let (handle, task_ctx) = (seat.clone(), ctx.clone());
                let abort = tasks.spawn(
                    async move { handle.decide(&task_ctx, call).await }.instrument(seat_span),
                );
                pending.insert(abort.id(), seat.faction_id().clone());
            }

            let mut decisions = BTreeMap::new();
            let mut failed: BTreeMap<FactionId, HoldCause> = BTreeMap::new();
            loop {
                match tokio::time::timeout_at(call.deadline, tasks.join_next_with_id()).await {
                    Ok(None) => break,
                    Ok(Some(Ok((id, Ok(decision))))) => {
                        if let Some(faction) = pending.remove(&id) {
                            decisions.insert(faction, decision);
                        }
                    }
                    Ok(Some(Ok((id, Err(error))))) => {
                        if let Some(faction) = pending.remove(&id) {
                            tracing::warn!(%faction, %error, "seat failed; it holds");
                            failed.insert(faction, HoldCause::Error);
                        }
                    }
                    Ok(Some(Err(join_error))) => {
                        if let Some(faction) = pending.remove(&join_error.id()) {
                            tracing::error!(%faction, "seat panicked; it holds");
                            failed.insert(faction, HoldCause::Panic);
                        }
                    }
                    Err(_deadline) => {
                        tasks.abort_all();
                        break;
                    }
                }
            }
            for faction in pending.into_values() {
                tracing::debug!(%faction, "seat missed the deadline; it holds");
                failed.insert(faction, HoldCause::Timeout);
            }
            let holds = failed
                .into_iter()
                .map(|(faction, cause)| SeatHold {
                    faction,
                    phase,
                    cause,
                })
                .collect::<Vec<_>>();
            Gathered { decisions, holds }
        }
        .instrument(span)
        .await;

        for hold in &gathered.holds {
            metrics::counter!(
                telemetry::SEAT_HOLDS_TOTAL,
                "phase" => phase.name(),
                "cause" => hold.cause.as_str(),
            )
            .increment(1);
        }
        metrics::histogram!(telemetry::PHASE_DURATION_SECONDS, "phase" => phase.name())
            .record(started.elapsed().as_secs_f64());
        gathered
    }
}
