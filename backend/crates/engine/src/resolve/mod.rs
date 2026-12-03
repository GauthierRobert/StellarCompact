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
//! Around the steps, the state is kept bounded: market orders that were
//! already closed or expired when the tick began are dropped before step 1
//! (treaties are swept the same way by the diplomatic step), and fleets left
//! with no ships are removed after the last step.
//!
//! # Trust
//!
//! The batch is expected to be validated, but nothing here relies on it for
//! safety: every step re-checks what it needs (ownership, affordability
//! against the ledger, real amounts) and treats anything it cannot apply as a
//! no-op. The resolver never panics, never produces a negative or non-finite
//! stockpile from finite input, and never moves a resource except through the
//! ledger.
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
pub mod routes;
pub mod scoring;
pub mod shipyard;
pub mod trade;
pub mod victory;

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::action::{Action, ActionCategory};
use crate::canonical_record;
use crate::config::BalanceProfile;
use crate::map::LaneNetwork;
use crate::state::{FactionId, GameState, PlanetId, SystemId};

pub use event::PublicEvent;
pub use ledger::{LedgerFlows, SpendLedger};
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

/// [`ResolveResult`] together with the tick's settled ledger, for audits and
/// conservation checks (see [`Resolver::resolve_audited`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolveAudit {
    /// What [`Resolver::resolve_result`] returns for the same input.
    pub result: ResolveResult,
    /// Every escrow, credit and transfer of the tick, as settled into
    /// `result.state`.
    pub ledger: SpendLedger,
}

/// What every step shares during one tick.
struct StepContext<'a> {
    /// The factions already eliminated when the tick began (they are not
    /// announced again).
    eliminated_before: std::collections::BTreeSet<FactionId>,
    /// The factions that owned at least one system when the tick began.
    landed_before: std::collections::BTreeSet<FactionId>,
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
        state: GameState,
        validated_actions: &[SubmittedAction],
        profile: &BalanceProfile,
        seed: i64,
        network: &LaneNetwork,
    ) -> ResolveResult {
        Self::resolve_audited(state, validated_actions, profile, seed, network).result
    }

    /// [`resolve_result`](Self::resolve_result), also returning the tick's
    /// ledger: per faction,
    /// `after = max(0, before + credited - escrowed)`, and over all factions
    /// `sum(after) = sum(before) + minted - burned + sum(shortfall)` (see
    /// [`SpendLedger::flows`] and [`SpendLedger::shortfall`]). Influence is the
    /// one stockpile component that also changes outside the ledger (accrual
    /// and decay in the influence step).
    #[must_use]
    pub fn resolve_audited(
        mut state: GameState,
        validated_actions: &[SubmittedAction],
        profile: &BalanceProfile,
        seed: i64,
        network: &LaneNetwork,
    ) -> ResolveAudit {
        let eliminated_before = victory::eliminated(&state, profile);
        let landed_before = victory::landed(&state);
        prune_closed_orders(&mut state);
        trade::prune_expired(&mut state);

        let mut ordered: Vec<&SubmittedAction> = validated_actions
            .iter()
            .filter(|sa| sa.step().is_some())
            .collect();
        ordered.sort_by(|a, b| resolution_order(a, b));

        let mut ctx = StepContext {
            eliminated_before,
            landed_before,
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

        prune_dead_fleets(&mut state);

        // The single settlement pass: stockpile + credited - escrowed, floored at 0.
        ctx.ledger.settle_into(&mut state);
        ResolveAudit {
            result: ResolveResult {
                state,
                events: ctx.events,
            },
            ledger: ctx.ledger,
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
            let first_event = ctx.events.len();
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
            // One at a time: a fleet in range when the step begins may be
            // destroyed by an earlier assault of the same step.
            for sa in slice {
                if combat::kinetic_action_in_range(state, ctx.network, &sa.action) {
                    combat::resolve(
                        state,
                        std::slice::from_ref(sa),
                        ctx.seed,
                        ctx.tick,
                        ctx.profile,
                        &mut ctx.events,
                    );
                }
            }
            note_hostilities(state, &ctx.events[first_event..], ctx.tick, ctx.profile);
        }
        ResolutionStep::Interdiction => {
            let first_event = ctx.events.len();
            // Statuses first: a blockade nobody sustains is lifted before
            // this tick's blockades and raids land.
            routes::refresh(state, ctx.network);
            let cooldown = i64::from(ctx.profile.routes.raid_cooldown_ticks);
            let tick = ctx.tick;
            state.marks.retain(|key, last| {
                !key.starts_with("raid:") || tick.saturating_sub(*last) < cooldown
            });
            for sa in slice {
                if combat::kinetic_action_in_range(state, ctx.network, &sa.action) {
                    interdiction::resolve(
                        state,
                        std::slice::from_ref(sa),
                        ctx.seed,
                        ctx.tick,
                        ctx.profile,
                        &mut ctx.ledger,
                        &mut ctx.events,
                    );
                }
            }
            note_hostilities(state, &ctx.events[first_event..], ctx.tick, ctx.profile);
        }
        ResolutionStep::Development => {
            // Begins precede the sweep: an item queued this tick also receives
            // this tick's progress.
            apply_actions(state, slice, ctx);
            development::advance(state, ctx.profile, ctx.tick, &mut ctx.events);
            shipyard::advance(state, ctx.profile);
        }
        ResolutionStep::Colonisation => apply_actions(state, slice, ctx),
        ResolutionStep::Market => {
            apply_actions(state, slice, ctx);
            market::resolve(state, ctx.profile, &mut ctx.ledger);
        }
        ResolutionStep::Production => {
            // Route income first, so it counts toward this tick's upkeep.
            routes::pay(state, ctx.profile, &mut ctx.ledger);
            economy::resolve_seeded(state, ctx.profile, &mut ctx.ledger, ctx.seed, ctx.tick);
        }
        ResolutionStep::Influence => influence::resolve(state, ctx.profile),
        ResolutionStep::Events => {
            victory::evaluate_tick(
                state,
                ctx.profile,
                &mut ctx.events,
                &ctx.eliminated_before,
                &ctx.landed_before,
            );
        }
    }
}

/// Restarts the white-peace clock of every war a battle or a raid among
/// `events` was fought in (see [`diplomacy::note_hostility`]).
fn note_hostilities(
    state: &mut GameState,
    events: &[PublicEvent],
    tick: i64,
    profile: &BalanceProfile,
) {
    for event in events {
        match event {
            PublicEvent::BattleResolved {
                attacker, defender, ..
            } => diplomacy::note_hostility(state, attacker, defender, tick, profile),
            PublicEvent::RouteRaided { raider, victim, .. } => {
                diplomacy::note_hostility(state, raider, victim, tick, profile);
            }
            _ => {}
        }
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
            development::start_terraform(state, actor, planet, ctx.profile, &mut ctx.ledger);
        }
        Action::Explore { target_system } => explore(state, actor, target_system, ctx),
        Action::EstablishRoute {
            system_a,
            system_b,
            kind,
            resources,
            volume,
        } => routes::establish(
            state,
            actor,
            system_a,
            system_b,
            *kind,
            resources,
            *volume,
            ctx.tick,
            ctx.network,
            ctx.profile,
            &mut ctx.ledger,
            &mut ctx.events,
        ),
        Action::Colonize { planet, via_fleet } => colonise(state, actor, planet, via_fleet, ctx),

        Action::BuildFleet { system, ship_spec } => shipyard::begin(
            state,
            actor,
            system,
            ship_spec,
            sa.submission_order,
            ctx.tick,
            ctx.profile,
            &mut ctx.ledger,
        ),
        Action::ProposeTrade {
            to,
            give,
            receive,
            expires_in,
        } => trade::propose(
            state,
            actor,
            to,
            *give,
            *receive,
            *expires_in,
            sa.submission_order,
            ctx.tick,
            ctx.profile,
        ),
        Action::AcceptTrade { offer_id } => trade::accept(
            state,
            actor,
            offer_id,
            ctx.tick,
            ctx.profile,
            &mut ctx.ledger,
            &mut ctx.events,
        ),
        Action::DeclineTrade { offer_id } => trade::decline(state, actor, offer_id),
        Action::WithdrawTrade { offer_id } => trade::withdraw(state, actor, offer_id),
        Action::PlaceOrder {
            hub,
            side,
            resource,
            quantity,
            price,
            expires_in,
        } => trade::place_order(
            state,
            actor,
            hub,
            *side,
            *resource,
            *quantity,
            *price,
            *expires_in,
            sa.submission_order,
            ctx.tick,
            ctx.profile,
        ),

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

/// Systems `faction` owns right now.
#[must_use]
pub fn systems_owned_by(state: &GameState, faction: &FactionId) -> usize {
    state
        .systems
        .values()
        .filter(|s| s.is_owned_by(faction))
        .count()
}

/// What founding its next colony costs `faction`
/// ([`Colonisation::cost_for`](crate::config::Colonisation::cost_for) its
/// current number of systems).
#[must_use]
pub fn colony_cost(
    state: &GameState,
    faction: &FactionId,
    profile: &BalanceProfile,
) -> crate::state::ResourceBundle {
    profile
        .colonisation
        .cost_for(systems_owned_by(state, faction))
}

/// Founds a colony: the actor pays the colony cost ([`colony_cost`]), the unowned system
/// hosting `planet` becomes the actor's (and is on its map), the planet
/// receives `colonisation.starterPopulation` settlers, and
/// [`PublicEvent::ColonyFounded`] is emitted — once, because a system that
/// already has an owner cannot be colonised.
///
/// A no-op when the planet is unknown, its system is owned (by anyone,
/// including an earlier coloniser of the same tick: lowest faction id wins the
/// race), the fleet is missing or not the actor's, — with a lane graph —
/// the fleet is not stationed at the system, or the cost is not covered by
/// what the actor still has this tick.
fn colonise(
    state: &mut GameState,
    actor: &FactionId,
    planet: &PlanetId,
    via_fleet: &crate::state::FleetId,
    ctx: &mut StepContext<'_>,
) {
    let Some(host) = host_system_of(state, planet) else {
        return;
    };
    let Some(fleet) = state.fleets.get(via_fleet) else {
        return;
    };
    if fleet.owner != *actor || !state.factions.contains_key(actor) {
        return;
    }
    if !ctx.network.is_empty() && (fleet.en_route() || fleet.location.as_ref() != Some(&host)) {
        return;
    }
    let owned = systems_owned_by(state, actor);
    let Some(system) = state.systems.get_mut(&host) else {
        return;
    };
    if system.owner.is_some() {
        return;
    }
    let cfg = &ctx.profile.colonisation;
    let stockpiles = state
        .factions
        .get(actor)
        .map_or(crate::state::ResourceBundle::ZERO, |f| f.stockpiles);
    let cost = cfg.cost_for(owned);
    if !jmath::is_zero_bundle(cost) && !ctx.ledger.try_escrow(actor, stockpiles, cost) {
        return;
    }
    system.owner = Some(actor.clone());
    if cfg.starter_population > 0 {
        for p in &mut system.planets {
            if p.id == *planet {
                p.population = p.population.max(cfg.starter_population);
            }
        }
        system.population = system
            .planets
            .iter()
            .fold(0_i64, |sum, p| sum.saturating_add(p.population));
    }
    if let Some(faction) = state.factions.get_mut(actor) {
        faction.explored_systems.insert(host.clone());
    }
    ctx.events.push(PublicEvent::ColonyFounded {
        coloniser: actor.clone(),
        system: host,
        tick: ctx.tick,
    });
}

/// Drops every market order that was already closed (`FILLED`, `CANCELLED`) or
/// past its expiry when the tick began. Such an order can never trade or be
/// answered again; keeping it would let the book grow without bound. An order
/// that closes *during* a tick stays visible in that tick's result.
fn prune_closed_orders(state: &mut GameState) {
    let tick = state.tick;
    state
        .market_orders
        .retain(|_, order| order.is_live() && !order.is_expired(tick));
}

/// Removes every fleet with no ships left (destroyed in battle or worn away by
/// attrition). A fleet that never had a ship stack is removed too.
fn prune_dead_fleets(state: &mut GameState) {
    state
        .fleets
        .retain(|_, fleet| fleet.ships.iter().any(|ship| ship.count > 0));
}

/// The id of the system (first in id order) hosting `planet`.
fn host_system_of(state: &GameState, planet: &PlanetId) -> Option<SystemId> {
    state
        .systems
        .values()
        .find(|system| system.planets.iter().any(|p| p.id == *planet))
        .map(|system| system.id.clone())
}
