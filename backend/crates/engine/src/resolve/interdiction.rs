//! The interdiction step: blockades and raids on trade routes.

use std::borrow::Borrow;

use crate::action::{Action, BlockadeTarget};
use crate::config::BalanceProfile;
use crate::rng::{SaltDomain, rng};
use crate::state::{
    FactionId, GameState, PhysicalResource, ResourceBundle, RouteId, RouteStatus, marks,
};

use super::SubmittedAction;
use super::event::PublicEvent;
use super::jmath;
use super::ledger::SpendLedger;
use super::routes;

/// Resolves the ordered `Blockade` / `Raid` slice; any other action in the
/// slice is skipped.
///
/// * A blockade flips the targeted route — or every route touching the
///   targeted system — to `BLOCKADED` (the actor's own and suspended routes
///   excepted) and emits [`PublicEvent::RouteBlockaded`] for each route that
///   was running freely. The blockade then lasts while a fleet at war with
///   the route's owner stays in range (see [`routes::refresh`]).
/// * A raid on another faction's route steals
///   `volume * market.raidStealFraction * roll`, split evenly over the route's
///   cargo list; the roll is one draw seeded by `(gameSeed, tick, routeId)`.
///   The haul moves from the route's owner to the raider through the ledger,
///   capped at what the owner still has uncommitted this tick, and a
///   [`PublicEvent::RouteRaided`] is emitted. A route raided less than
///   `routes.raidCooldownTicks` ago is escorted: the raid does nothing.
pub fn resolve(
    state: &mut GameState,
    slice: &[impl Borrow<SubmittedAction>],
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
    events: &mut Vec<PublicEvent>,
) {
    for sa in slice {
        let sa = sa.borrow();
        // Exhaustive on purpose: no wildcard arm.
        match &sa.action {
            Action::Blockade { fleet: _, target } => {
                resolve_blockade(state, &sa.actor, target, tick, events);
            }
            Action::Raid { fleet: _, route_id } => {
                resolve_raid(
                    state, &sa.actor, route_id, game_seed, tick, profile, ledger, events,
                );
            }
            Action::Explore { .. }
            | Action::Colonize { .. }
            | Action::Build { .. }
            | Action::Research { .. }
            | Action::Terraform { .. }
            | Action::BuildFleet { .. }
            | Action::MoveFleet { .. }
            | Action::EstablishRoute { .. }
            | Action::SendMessage { .. }
            | Action::ProposeTrade { .. }
            | Action::AcceptTrade { .. }
            | Action::DeclineTrade { .. }
            | Action::WithdrawTrade { .. }
            | Action::ProposeTreaty { .. }
            | Action::AcceptTreaty { .. }
            | Action::DeclineTreaty { .. }
            | Action::BreakTreaty { .. }
            | Action::Tribute { .. }
            | Action::DemandTribute { .. }
            | Action::DeclareWar { .. }
            | Action::Attack { .. }
            | Action::Espionage { .. }
            | Action::PlaceOrder { .. }
            | Action::Hold {}
            | Action::Unknown { .. } => {}
        }
    }
}

fn resolve_blockade(
    state: &mut GameState,
    actor: &FactionId,
    target: &BlockadeTarget,
    tick: i64,
    events: &mut Vec<PublicEvent>,
) {
    match target {
        BlockadeTarget::Route { route } => routes::blockade(state, actor, route, tick, events),
        BlockadeTarget::System { system } => {
            let touching: Vec<RouteId> = state
                .routes
                .values()
                .filter(|route| route.touches(system))
                .map(|route| route.id.clone())
                .collect();
            for route in touching {
                routes::blockade(state, actor, &route, tick, events);
            }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one raid plus the shared step context"
)]
fn resolve_raid(
    state: &mut GameState,
    actor: &FactionId,
    route_id: &RouteId,
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
    events: &mut Vec<PublicEvent>,
) {
    let Some(route) = state.routes.get(route_id) else {
        return;
    };
    if route.owner == *actor
        || !state.factions.contains_key(actor)
        || route.status == RouteStatus::Suspended
    {
        return;
    }
    let max_fraction = profile.market.raid_steal_fraction;
    let cargo = &route.resources;
    if max_fraction <= 0.0 || route.volume <= 0.0 || cargo.is_empty() {
        return;
    }
    // A route that was just raided is escorted: no further raid lands on it
    // for `routes.raidCooldownTicks`.
    let cooldown = i64::from(profile.routes.raid_cooldown_ticks);
    let mark = marks::raid(route_id);
    if cooldown > 0
        && state
            .marks
            .get(&mark)
            .is_some_and(|last| tick.saturating_sub(*last) < cooldown)
    {
        return;
    }
    let mut roll = rng(
        game_seed,
        tick,
        SaltDomain::Raid,
        SaltDomain::hash_string(route_id.as_str()),
    );
    let total_stolen = route.volume * max_fraction * roll.next_double();
    if !total_stolen.is_finite() || total_stolen <= 0.0 {
        return;
    }
    let per_resource = total_stolen / jmath::len_to_f64(cargo.len());
    let mut haul = ResourceBundle::ZERO;
    for resource in cargo {
        haul = haul.plus(bundle_of(*resource, per_resource));
    }
    let victim_stock = state
        .factions
        .get(&route.owner)
        .map_or(ResourceBundle::ZERO, |f| f.stockpiles);
    let victim = route.owner.clone();
    ledger.transfer(&victim, victim_stock, actor, haul);
    if cooldown > 0 {
        state.marks.insert(mark, tick);
    }
    events.push(PublicEvent::RouteRaided {
        raider: actor.clone(),
        victim,
        tick,
    });
}

const fn bundle_of(resource: PhysicalResource, amount: f64) -> ResourceBundle {
    match resource {
        PhysicalResource::Energy => ResourceBundle::new(amount, 0.0, 0.0, 0.0, 0.0),
        PhysicalResource::Minerals => ResourceBundle::new(0.0, amount, 0.0, 0.0, 0.0),
        PhysicalResource::Food => ResourceBundle::new(0.0, 0.0, amount, 0.0, 0.0),
        PhysicalResource::Tech => ResourceBundle::new(0.0, 0.0, 0.0, amount, 0.0),
    }
}
