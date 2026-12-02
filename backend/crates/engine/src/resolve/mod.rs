//! Tick resolution: applying validated actions to the state in the fixed phase order.
//!
//! [`Resolver::resolve_result`] is the deterministic referee: it folds one tick
//! of already-validated actions into the next [`GameState`] and returns the
//! tick's [`PublicEvent`]s. The same seed, state and action batch always produce
//! the same state and the same events, bit for bit.
//!
//! # How a tick resolves
//!
//! 1. Actions that drive no step (`Hold`, unknown actions, messages, tribute
//!    demands) are dropped. The rest are ordered by
//!    `(step, actor id, submission order)` — see [`resolution_order`] — so the
//!    order the batch arrived in never matters.
//! 2. The eleven [`ResolutionStep`]s run in declaration order, each over its
//!    slice of the ordered actions; the passive steps (production, influence,
//!    events) run in their slots without any action.
//! 3. Every resource spend and gain recorded in the tick-wide [`SpendLedger`]
//!    is settled once, per faction, floored at zero.
//!
//! The resolver does not advance `GameState::tick`; the caller does, after
//! committing the result.
//!
//! # Randomness
//!
//! Combat, raids and espionage draw from generators keyed by
//! `(gameSeed, tick, domain, key)` (see [`crate::rng`]); the key is derived
//! from the participants, so two rolls in one tick never share a stream.
//!
//! # Sub-steps
//!
//! Each step's rules live in their own module ([`diplomacy`], [`espionage`],
//! [`movement`], [`combat`], [`interdiction`], [`development`], [`market`],
//! [`economy`], [`influence`], [`victory`]) and can be driven directly, with a
//! caller-owned ledger and event list, for focused tests and tools.

pub mod combat;
pub mod development;
pub mod diplomacy;
pub mod economy;
pub mod espionage;
mod event;
pub mod influence;
pub mod interdiction;
pub(crate) mod jmath;
mod ledger;
pub mod market;
pub mod movement;
pub mod scoring;
pub mod victory;

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::action::{Action, ActionCategory};
use crate::canonical_record;
use crate::config::BalanceProfile;
use crate::map::LaneNetwork;
use crate::state::{FactionId, GameState, PlanetId, SystemId};

pub use event::PublicEvent;
pub use ledger::SpendLedger;
pub use movement::PendingBattle;
pub use scoring::{FactionScore, Scoring};
pub use victory::VictoryEvaluation;

/// The fixed resolution schedule of a tick, in order. The order is part of the
/// replay contract: never reorder these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResolutionStep {
    /// 1. Treaty proposals/accepts/breaks, war declarations, tribute.
    DiplomaticState,
    /// 2. Espionage operations.
    Espionage,
    /// 3. Fleet launches, travel and interception.
    Movement,
    /// 4. Interception battles, then attacks and assaults.
    Combat,
    /// 5. Blockades and raids on routes.
    Interdiction,
    /// 6. Exploration, construction, research and terraforming.
    Development,
    /// 7. Colonisation.
    Colonisation,
    /// 8. Trade actions, then order-book matching.
    Market,
    /// 9. Production, upkeep, attrition and population (no triggering action).
    Production,
    /// 10. Influence accrual and decay (no triggering action).
    Influence,
    /// 11. Elimination and victory evaluation (no triggering action).
    Events,
}

impl ResolutionStep {
    /// Every step, in resolution order.
    pub const ALL: [Self; 11] = [
        Self::DiplomaticState,
        Self::Espionage,
        Self::Movement,
        Self::Combat,
        Self::Interdiction,
        Self::Development,
        Self::Colonisation,
        Self::Market,
        Self::Production,
        Self::Influence,
        Self::Events,
    ];

    /// The step's stable name (`DIPLOMATIC_STATE`, ...).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::DiplomaticState => "DIPLOMATIC_STATE",
            Self::Espionage => "ESPIONAGE",
            Self::Movement => "MOVEMENT",
            Self::Combat => "COMBAT",
            Self::Interdiction => "INTERDICTION",
            Self::Development => "DEVELOPMENT",
            Self::Colonisation => "COLONISATION",
            Self::Market => "MARKET",
            Self::Production => "PRODUCTION",
            Self::Influence => "INFLUENCE",
            Self::Events => "EVENTS",
        }
    }

    /// The step an action's effects resolve in, or `None` for actions that
    /// drive no step (messages, tribute demands, `Hold`, unknown actions).
    #[must_use]
    pub const fn of(action: &Action) -> Option<Self> {
        match ActionCategory::of(action) {
            ActionCategory::DiplomaticState => Some(Self::DiplomaticState),
            ActionCategory::Espionage => Some(Self::Espionage),
            ActionCategory::Movement => Some(Self::Movement),
            ActionCategory::Combat => Some(Self::Combat),
            ActionCategory::Interdiction => Some(Self::Interdiction),
            // Colonisation is its own step, right after the rest of development.
            ActionCategory::Development => {
                if matches!(action, Action::Colonize { .. }) {
                    Some(Self::Colonisation)
                } else {
                    Some(Self::Development)
                }
            }
            ActionCategory::Trade => Some(Self::Market),
            ActionCategory::DiplomaticSoft | ActionCategory::None => None,
        }
    }
}

impl std::fmt::Display for ResolutionStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// One validated action queued for resolution: who issued it and at which
/// position of that faction's batch this tick.
///
/// Only actions the validator accepted may be submitted; the resolver trusts
/// its input and treats anything it cannot apply as a no-op.
///
/// On the wire (the persisted action log) this is
/// `{ "actor", "action", "submissionOrder" }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmittedAction {
    /// The faction that issued the action.
    pub actor: FactionId,
    /// The validated action.
    pub action: Action,
    /// Index of the action within the actor's batch this tick.
    #[serde(default)]
    pub submission_order: u32,
}

canonical_record!(SubmittedAction as "SubmittedAction" {
    actor => "actor",
    action => "action",
    submission_order => "submissionOrder",
});

impl crate::hash::Canonical for u32 {
    fn write_canonical(&self, out: &mut String) {
        // Rendered as the 32-bit integer scalar it is in the action log.
        out.push_str("Integer(");
        out.push_str(&self.to_string());
        out.push(')');
    }
}

impl SubmittedAction {
    /// Queues `action` for `actor` at position `submission_order` of its batch.
    #[must_use]
    pub const fn new(actor: FactionId, action: Action, submission_order: u32) -> Self {
        Self {
            actor,
            action,
            submission_order,
        }
    }

    /// The step this action resolves in (see [`ResolutionStep::of`]).
    #[must_use]
    pub const fn step(&self) -> Option<ResolutionStep> {
        ResolutionStep::of(&self.action)
    }
}

/// The canonical resolution order: step, then actor id, then submission order.
/// Total over any batch, so the input order of a batch never matters.
#[must_use]
pub fn resolution_order(a: &SubmittedAction, b: &SubmittedAction) -> Ordering {
    a.step()
        .cmp(&b.step())
        .then_with(|| a.actor.cmp(&b.actor))
        .then_with(|| a.submission_order.cmp(&b.submission_order))
}

/// The output of resolving one tick.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolveResult {
    /// The next snapshot (same tick number as the input; the caller advances it).
    pub state: GameState,
    /// The tick's public events, in emission order.
    pub events: Vec<PublicEvent>,
}

/// What every step shares during one tick.
struct StepContext<'a> {
    profile: &'a BalanceProfile,
    seed: i64,
    tick: i64,
    network: &'a LaneNetwork,
    ledger: SpendLedger,
    pending_battles: Vec<PendingBattle>,
    events: Vec<PublicEvent>,
}

/// The deterministic, pure tick resolver. See the [module docs](self).
#[derive(Debug, Clone, Copy)]
pub struct Resolver;

impl Resolver {
    /// Resolves one tick and returns the next snapshot together with the
    /// tick's public events.
    ///
    /// * `state` — the snapshot to advance; it is consumed and mutated in place.
    /// * `validated_actions` — the tick's accepted actions, in any order.
    /// * `profile` — the active balance profile, source of every gameplay number.
    /// * `seed` — the match seed, root of all seeded randomness.
    /// * `network` — the lane graph; with [`LaneNetwork::empty`] no fleet moves.
    #[must_use]
    pub fn resolve_result(
        mut state: GameState,
        validated_actions: &[SubmittedAction],
        profile: &BalanceProfile,
        seed: i64,
        network: &LaneNetwork,
    ) -> ResolveResult {
        let mut ordered: Vec<&SubmittedAction> = validated_actions
            .iter()
            .filter(|sa| sa.step().is_some())
            .collect();
        ordered.sort_by(|a, b| resolution_order(a, b));

        let mut ctx = StepContext {
            profile,
            seed,
            tick: state.tick,
            network,
            ledger: SpendLedger::new(),
            pending_battles: Vec::new(),
            events: Vec::new(),
        };

        // The slices are contiguous: `ordered` is sorted by step first.
        let mut rest: &[&SubmittedAction] = &ordered;
        for step in ResolutionStep::ALL {
            let len = rest.iter().take_while(|sa| sa.step() == Some(step)).count();
            let (slice, tail) = rest.split_at(len);
            rest = tail;
            apply_step(step, &mut state, slice, &mut ctx);
        }

        settle_spends(&mut state, &ctx.ledger);
        ResolveResult {
            state,
            events: ctx.events,
        }
    }

    /// [`resolve_result`](Self::resolve_result) without the events.
    #[must_use]
    pub fn resolve(
        state: GameState,
        validated_actions: &[SubmittedAction],
        profile: &BalanceProfile,
        seed: i64,
        network: &LaneNetwork,
    ) -> GameState {
        Self::resolve_result(state, validated_actions, profile, seed, network).state
    }
}

/// Runs one step over its ordered slice. Exhaustive on purpose: no wildcard arm.
fn apply_step(
    step: ResolutionStep,
    state: &mut GameState,
    slice: &[&SubmittedAction],
    ctx: &mut StepContext<'_>,
) {
    match step {
        ResolutionStep::DiplomaticState => diplomacy::resolve(
            state,
            slice,
            ctx.tick,
            ctx.profile,
            &mut ctx.ledger,
            &mut ctx.events,
        ),
        ResolutionStep::Espionage => espionage::resolve(
            state,
            slice,
            ctx.seed,
            ctx.tick,
            ctx.profile,
            &mut ctx.ledger,
        ),
        ResolutionStep::Movement => {
            // Launches first, so a fleet launched this tick also travels this tick.
            for sa in slice {
                if let Action::MoveFleet {
                    fleet,
                    path,
                    destination: _,
                } = &sa.action
                {
                    movement::launch(
                        state,
                        &sa.actor,
                        fleet,
                        path,
                        ctx.network,
                        ctx.profile,
                        &mut ctx.ledger,
                    );
                }
            }
            let battles = movement::advance(state, ctx.network, ctx.profile);
            ctx.pending_battles.extend(battles);
        }
        ResolutionStep::Combat => {
            // Interceptions triggered by this tick's movement come first.
            for battle in &ctx.pending_battles {
                combat::resolve_interception(
                    state,
                    battle,
                    ctx.seed,
                    ctx.tick,
                    ctx.profile,
                    &mut ctx.events,
                );
            }
            combat::resolve(
                state,
                slice,
                ctx.seed,
                ctx.tick,
                ctx.profile,
                &mut ctx.events,
            );
        }
        ResolutionStep::Interdiction => interdiction::resolve(
            state,
            slice,
            ctx.seed,
            ctx.tick,
            ctx.profile,
            &mut ctx.ledger,
            &mut ctx.events,
        ),
        ResolutionStep::Development => {
            // Begins precede the sweep: an item queued this tick also receives
            // this tick's progress.
            apply_actions(state, slice, ctx);
            development::advance(state, ctx.profile, ctx.tick, &mut ctx.events);
        }
        ResolutionStep::Colonisation => apply_actions(state, slice, ctx),
        ResolutionStep::Market => {
            apply_actions(state, slice, ctx);
            market::resolve(state, ctx.profile, &mut ctx.ledger);
        }
        ResolutionStep::Production => economy::resolve(state, ctx.profile, &mut ctx.ledger),
        ResolutionStep::Influence => influence::resolve(state, ctx.profile),
        ResolutionStep::Events => victory::evaluate(state, ctx.profile, &mut ctx.events),
    }
}

fn apply_actions(state: &mut GameState, slice: &[&SubmittedAction], ctx: &mut StepContext<'_>) {
    for sa in slice {
        apply_action(state, sa, ctx);
    }
}

/// The per-action dispatch of the steps that fold their slice one action at a
/// time. Exhaustive on purpose: a new [`Action`] variant does not compile until
/// it is routed here.
fn apply_action(state: &mut GameState, sa: &SubmittedAction, ctx: &mut StepContext<'_>) {
    let actor = &sa.actor;
    match &sa.action {
        // Resolved by their own step modules, never through this dispatch.
        Action::BreakTreaty { .. }
        | Action::AcceptTreaty { .. }
        | Action::DeclineTreaty { .. }
        | Action::ProposeTreaty { .. }
        | Action::DeclareWar { .. }
        | Action::Tribute { .. }
        | Action::Espionage { .. }
        | Action::MoveFleet { .. }
        | Action::Attack { .. }
        | Action::Blockade { .. }
        | Action::Raid { .. } => {}

        Action::Build {
            planet,
            slot,
            building_type,
        } => development::begin_build(
            state,
            actor,
            planet,
            *slot,
            *building_type,
            ctx.profile,
            &mut ctx.ledger,
        ),
        Action::Research { tech_id } => {
            development::begin_research(state, actor, tech_id, ctx.profile, &mut ctx.ledger);
        }
        Action::Terraform { planet } => {
            development::begin_terraform(state, actor, planet, ctx.profile);
        }
        Action::Explore { target_system } => explore(state, actor, target_system, ctx),
        Action::EstablishRoute {
            system_a,
            system_b: _,
            kind: _,
            resources: _,
            volume: _,
        } => {
            // The route itself is not materialised; its announcement is public.
            ctx.events.push(PublicEvent::RouteEstablished {
                owner: actor.clone(),
                endpoint: system_a.clone(),
                tick: ctx.tick,
            });
        }
        Action::Colonize {
            planet,
            via_fleet: _,
        } => {
            // Ownership does not transfer; founding the colony is announced.
            if let Some(host) = host_system_of(state, planet) {
                ctx.events.push(PublicEvent::ColonyFounded {
                    coloniser: actor.clone(),
                    system: host,
                    tick: ctx.tick,
                });
            }
        }

        // Accepted by the validator but without a resolution effect.
        Action::BuildFleet { .. }
        | Action::ProposeTrade { .. }
        | Action::AcceptTrade { .. }
        | Action::DeclineTrade { .. }
        | Action::WithdrawTrade { .. } => {}

        // Dropped before dispatch (they drive no step).
        Action::SendMessage { .. }
        | Action::DemandTribute { .. }
        | Action::Hold {}
        | Action::Unknown { .. } => {}
    }
}

/// Records `target` on the actor's known map. The first reveal of a system
/// owned by another faction is a first contact.
fn explore(state: &mut GameState, actor: &FactionId, target: &SystemId, ctx: &mut StepContext<'_>) {
    let Some(faction) = state.factions.get(actor) else {
        return;
    };
    if !faction.has_explored(target)
        && let Some(owner) = state.systems.get(target).and_then(|s| s.owner.as_ref())
        && owner != actor
    {
        ctx.events.push(PublicEvent::FirstContact {
            discoverer: actor.clone(),
            contacted: owner.clone(),
            system: target.clone(),
            tick: ctx.tick,
        });
    }
    if let Some(faction) = state.factions.get_mut(actor) {
        faction.explored_systems.insert(target.clone());
    }
}

/// The id of the system (first in id order) hosting `planet`.
fn host_system_of(state: &GameState, planet: &PlanetId) -> Option<SystemId> {
    state
        .systems
        .values()
        .find(|system| system.planets.iter().any(|p| p.id == *planet))
        .map(|system| system.id.clone())
}

/// The single settlement pass: every faction the ledger touched gets
/// `stockpile + credited - escrowed`, floored at zero per component.
fn settle_spends(state: &mut GameState, ledger: &SpendLedger) {
    if ledger.is_empty() {
        return;
    }
    for id in ledger.touched() {
        if let Some(faction) = state.factions.get_mut(&id) {
            let settled = ledger.settle(&id, faction.stockpiles);
            if !jmath::bundle_eq(settled, faction.stockpiles) {
                faction.stockpiles = settled;
            }
        }
    }
}
