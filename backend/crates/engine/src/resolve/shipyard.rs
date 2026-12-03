//! Shipyards: queuing hulls (`BuildFleet`) and launching the finished ones.
//!
//! A `BuildFleet` order is paid in full when it is queued
//! (`shipyard.costs`), then takes `shipyard.buildTimes` ticks at the system's
//! active shipyard. The finished hull joins the owner's lowest-id fleet parked
//! at the system, or founds a new fleet there.

use crate::config::BalanceProfile;
use crate::state::{
    ActiveSystem, BuildingStatus, BuildingType, FactionId, Fleet, FleetId, FleetStance, GameState,
    Ship, ShipBuild, ShipBuildId, SystemId,
};

use super::development::capability_unlocked;
use super::jmath;
use super::ledger::SpendLedger;

/// True iff a planet of `system` has an active (not sabotaged, not under
/// construction) shipyard.
#[must_use]
pub fn has_active_shipyard(system: &ActiveSystem) -> bool {
    system.planets.iter().any(|planet| {
        planet.buildings.iter().any(|b| {
            b.building_type == BuildingType::Shipyard && b.status == BuildingStatus::Active
        })
    })
}

/// Hulls `owner` has under construction at `system`.
#[must_use]
pub fn queued_at(state: &GameState, owner: &FactionId, system: &SystemId) -> usize {
    state
        .ship_builds
        .values()
        .filter(|b| b.owner == *owner && b.system == *system)
        .count()
}

/// Queues one hull of `spec` at `system` for `actor`, paying its cost.
///
/// A no-op unless the actor owns the system, the system has an active
/// shipyard with a free berth (`shipyard.maxQueuePerSystem`), the spec is one
/// the profile rates and the actor has unlocked, and the cost is covered by
/// what the actor still has this tick. The build id is
/// `ship:{actor}:{tick}:{submission order}`.
#[allow(
    clippy::too_many_arguments,
    reason = "one order plus the shared step context"
)]
pub fn begin(
    state: &mut GameState,
    actor: &FactionId,
    system: &SystemId,
    spec: &str,
    submission_order: u32,
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
) {
    let Some(faction) = state.factions.get(actor) else {
        return;
    };
    let Some(host) = state.systems.get(system) else {
        return;
    };
    if !host.is_owned_by(actor) || !has_active_shipyard(host) {
        return;
    }
    let known = &profile.combat.tier_multipliers;
    if (!known.is_empty() && !known.contains_key(spec))
        || !capability_unlocked(faction, spec, profile)
    {
        return;
    }
    let berths = usize::try_from(profile.shipyard.max_queue_per_system).unwrap_or(0);
    if queued_at(state, actor, system) >= berths {
        return;
    }
    let Ok(id) = ShipBuildId::try_new(format!("ship:{actor}:{tick}:{submission_order}")) else {
        return;
    };
    if state.ship_builds.contains_key(&id) {
        return;
    }
    let cost = profile.shipyard.cost_of(spec);
    if !jmath::is_zero_bundle(cost) && !ledger.try_escrow(actor, faction.stockpiles, cost) {
        return;
    }
    state.ship_builds.insert(
        id.clone(),
        ShipBuild {
            id,
            owner: actor.clone(),
            system: system.clone(),
            spec: spec.to_owned(),
            remaining_ticks: profile.shipyard.build_ticks_of(spec).max(1),
            queued_tick: tick,
        },
    );
}

/// Fleets `owner` fields.
#[must_use]
pub fn fleets_of(state: &GameState, owner: &FactionId) -> usize {
    state.fleets.values().filter(|f| f.owner == *owner).count()
}

/// True iff `owner` has a fleet parked (not under way) at `system`.
#[must_use]
pub fn has_parked_fleet(state: &GameState, owner: &FactionId, system: &SystemId) -> bool {
    state
        .fleets
        .values()
        .any(|f| f.owner == *owner && !f.en_route() && f.location.as_ref() == Some(system))
}

/// Advances every hull under construction by one tick, in build-id order.
///
/// * A hull whose system is no longer its owner's (captured, or the owner is
///   gone) is scrapped without refund.
/// * A hull whose shipyard is not active (sabotaged) waits.
/// * A hull whose last tick this is launches: it joins the owner's lowest-id
///   fleet parked at the system, or founds a new fleet there. A finished hull
///   that would found a fleet beyond `shipyard.maxFleetsPerFaction` waits in
///   dock (keeping its berth) until a fleet parks at the yard or the owner
///   fields fewer fleets.
pub fn advance(state: &mut GameState, profile: &BalanceProfile) {
    let max_fleets = usize::try_from(profile.shipyard.max_fleets_per_faction).unwrap_or(0);
    let ids: Vec<ShipBuildId> = state.ship_builds.keys().cloned().collect();
    for id in ids {
        let Some(build) = state.ship_builds.get(&id).cloned() else {
            continue;
        };
        let host = state.systems.get(&build.system);
        let owned = host.is_some_and(|s| s.is_owned_by(&build.owner))
            && state.factions.contains_key(&build.owner);
        if !owned {
            state.ship_builds.remove(&id);
            continue;
        }
        if !host.is_some_and(has_active_shipyard) {
            continue;
        }
        let remaining = build.remaining_ticks.saturating_sub(1).max(0);
        let docked = remaining == 0
            && !has_parked_fleet(state, &build.owner, &build.system)
            && fleets_of(state, &build.owner) >= max_fleets;
        if remaining > 0 || docked {
            if let Some(b) = state.ship_builds.get_mut(&id) {
                b.remaining_ticks = remaining;
            }
            continue;
        }
        state.ship_builds.remove(&id);
        launch(state, &build);
    }
}

/// Adds the finished hull to the owner's lowest-id fleet parked at the
/// shipyard's system, or founds `fleet:{owner}:{queued tick}:{order}` there.
fn launch(state: &mut GameState, build: &ShipBuild) {
    let parked = state.fleets.values_mut().find(|f| {
        f.owner == build.owner && !f.en_route() && f.location.as_ref() == Some(&build.system)
    });
    if let Some(fleet) = parked {
        if let Some(stack) = fleet.ships.iter_mut().find(|s| s.spec == build.spec) {
            stack.count = stack.count.saturating_add(1);
        } else {
            fleet.ships.push(Ship::new(build.spec.clone(), 1));
        }
        return;
    }
    let suffix = build
        .id
        .as_str()
        .strip_prefix("ship:")
        .unwrap_or_else(|| build.id.as_str());
    let mut name = format!("fleet:{suffix}");
    while FleetId::try_new(name.as_str()).is_ok_and(|id| state.fleets.contains_key(&id)) {
        name.push('+');
    }
    let Ok(id) = FleetId::try_new(name) else {
        return;
    };
    state.fleets.insert(
        id.clone(),
        Fleet::stationed(
            id,
            build.owner.clone(),
            build.system.clone(),
            FleetStance::Balanced,
            vec![Ship::new(build.spec.clone(), 1)],
        ),
    );
}
