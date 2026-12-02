//! Rules of the actions a faction takes on the map: exploring, settling,
//! building, researching, moving fleets and opening routes.

use crate::compat::double_to_string;
use crate::state::{
    ActiveSystem, BuildingStatus, BuildingType, FleetId, GameState, Planet, PlanetId,
    ResourceBundle, SystemId, TechId, TechStatus,
};

use super::tech::{locked_behind, missing_prerequisites, prerequisites_met};
use super::{Ctx, describe, reject};
use crate::validation::{RejectionReason, ValidationResult};

/// The planet `id` and the system that contains it.
fn locate_planet<'a>(
    state: &'a GameState,
    id: &PlanetId,
) -> Option<(&'a ActiveSystem, &'a Planet)> {
    state.systems.values().find_map(|system| {
        system
            .planets
            .iter()
            .find(|planet| planet.id == *id)
            .map(|planet| (system, planet))
    })
}

fn has_active(planet: &Planet, building_type: BuildingType) -> bool {
    planet
        .buildings
        .iter()
        .any(|b| b.building_type == building_type && b.status == BuildingStatus::Active)
}

/// True iff `target` is one lane from a system the actor owns or from the
/// recorded location of one of its fleets.
fn adjacent_to_presence(ctx: &Ctx<'_>, target: &SystemId) -> bool {
    let from_owned =
        ctx.state.systems.values().any(|system| {
            system.is_owned_by(ctx.actor) && ctx.network.adjacent(&system.id, target)
        });
    from_owned
        || ctx.state.fleets.values().any(|fleet| {
            fleet.owner == *ctx.actor
                && fleet
                    .location
                    .as_ref()
                    .is_some_and(|at| ctx.network.adjacent(at, target))
        })
}

pub(super) fn explore(ctx: &Ctx<'_>, target: &SystemId) -> ValidationResult {
    if !ctx.state.systems.contains_key(target) {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Cannot explore unknown system {target}."),
        );
    }
    // Checked before adjacency: a system already on the actor's own map is
    // reported as such even when it is no longer one hop away.
    if ctx.faction.has_explored(target) {
        return reject(
            RejectionReason::AlreadyRevealed,
            format!(
                "System {target} is already on your known map; exploring it again does \
                 nothing. Explore an unrevealed neighbour, colonise, or Hold instead."
            ),
        );
    }
    if !ctx.network.is_empty() && !adjacent_to_presence(ctx, target) {
        return reject(
            RejectionReason::NotAdjacent,
            format!(
                "System {target} is not one lane hop from any system you own or have a \
                 fleet in."
            ),
        );
    }
    ValidationResult::Valid
}

pub(super) fn colonize(ctx: &Ctx<'_>, planet: &PlanetId, via_fleet: &FleetId) -> ValidationResult {
    let Some((host, _)) = locate_planet(ctx.state, planet) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Cannot colonise unknown planet {planet}."),
        );
    };
    let Some(fleet) = ctx.state.fleets.get(via_fleet) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Colony fleet {via_fleet} does not exist."),
        );
    };
    if fleet.owner != *ctx.actor {
        return reject(
            RejectionReason::NotOwned,
            format!("Fleet {via_fleet} is not yours to colonise with."),
        );
    }
    if host.owner.as_ref().is_some_and(|owner| owner != ctx.actor) {
        return reject(
            RejectionReason::NotOwned,
            format!(
                "System {} belongs to another faction; you cannot colonise within it.",
                host.id
            ),
        );
    }
    // The colony ship delivers the colony: the fleet must be parked at the host
    // system. Enforced only when a lane graph is available.
    if !ctx.network.is_empty() && (fleet.en_route() || fleet.location.as_ref() != Some(&host.id)) {
        return reject(
            RejectionReason::NotAdjacent,
            format!(
                "Fleet {via_fleet} must be stationed at {} to colonise planet {planet}.",
                host.id
            ),
        );
    }
    ValidationResult::Valid
}

pub(super) fn build(
    ctx: &Ctx<'_>,
    planet_id: &PlanetId,
    slot: i32,
    building_type: BuildingType,
) -> ValidationResult {
    let Some((host, planet)) = locate_planet(ctx.state, planet_id) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Cannot build on unknown planet {planet_id}."),
        );
    };
    if !host.is_owned_by(ctx.actor) {
        return reject(
            RejectionReason::NotOwned,
            format!("Planet {planet_id} is not owned by you."),
        );
    }
    if slot >= planet.slots_total {
        return reject(
            RejectionReason::NoFreeSlot,
            format!(
                "Slot {slot} is out of range on planet {planet_id} (it has {} slot(s)).",
                planet.slots_total
            ),
        );
    }
    if planet.buildings.iter().any(|b| b.slot_index == slot) {
        return reject(
            RejectionReason::NoFreeSlot,
            format!("Slot {slot} on planet {planet_id} is already occupied."),
        );
    }
    let capability = building_type.config_key();
    if let Some(cost) = ctx.profile.construction.costs.get(capability)
        && !ctx.faction.stockpiles.can_afford(*cost)
    {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "Insufficient resources to build {building_type}; need {}.",
                describe(*cost)
            ),
        );
    }
    if let Some(gate) = locked_behind(ctx.faction, capability, ctx.profile) {
        return reject(
            RejectionReason::TechPrereqMissing,
            format!("Building {building_type} requires unlocking {gate} first."),
        );
    }
    ValidationResult::Valid
}

pub(super) fn research(ctx: &Ctx<'_>, tech_id: &TechId) -> ValidationResult {
    let key = tech_id.as_str();
    let progress = ctx.faction.tech_progress.get(tech_id);
    if progress.is_some_and(|p| p.status == TechStatus::Unlocked) {
        return reject(
            RejectionReason::Malformed,
            format!("Tech {tech_id} is already unlocked."),
        );
    }
    let cost = ctx.profile.tech.costs.get(key).copied();
    if progress.is_none() && cost.is_none() {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Unknown tech {tech_id}."),
        );
    }
    if let Some(tech_cost) = cost
        && !ctx
            .faction
            .stockpiles
            .can_afford(ResourceBundle::new(0.0, 0.0, 0.0, tech_cost, 0.0))
    {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "Insufficient Tech to research {tech_id}; need {} Tech.",
                double_to_string(tech_cost)
            ),
        );
    }
    if !prerequisites_met(ctx.faction, key, ctx.profile) {
        return reject(
            RejectionReason::TechPrereqMissing,
            format!(
                "Cannot research {tech_id} yet; unlock its prerequisites first: {}.",
                missing_prerequisites(ctx.faction, key, ctx.profile)
            ),
        );
    }
    ValidationResult::Valid
}

pub(super) fn terraform(ctx: &Ctx<'_>, planet_id: &PlanetId) -> ValidationResult {
    let Some((host, planet)) = locate_planet(ctx.state, planet_id) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Cannot terraform unknown planet {planet_id}."),
        );
    };
    if !host.is_owned_by(ctx.actor) {
        return reject(
            RejectionReason::NotOwned,
            format!("Planet {planet_id} is not owned by you."),
        );
    }
    if !has_active(planet, BuildingType::Terraformer) {
        return reject(
            RejectionReason::Malformed,
            format!("Planet {planet_id} has no active Terraformer to terraform with."),
        );
    }
    ValidationResult::Valid
}

pub(super) fn build_fleet(ctx: &Ctx<'_>, system: &SystemId, ship_spec: &str) -> ValidationResult {
    let Some(host) = ctx.state.systems.get(system) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Cannot build a fleet at unknown system {system}."),
        );
    };
    if !host.is_owned_by(ctx.actor) {
        return reject(
            RejectionReason::NotOwned,
            format!("System {system} is not owned by you."),
        );
    }
    if !host
        .planets
        .iter()
        .any(|planet| has_active(planet, BuildingType::Shipyard))
    {
        return reject(
            RejectionReason::Malformed,
            format!("System {system} has no active Shipyard to build ships."),
        );
    }
    if let Some(gate) = locked_behind(ctx.faction, ship_spec, ctx.profile) {
        return reject(
            RejectionReason::TechPrereqMissing,
            format!("Ship tier {ship_spec} requires unlocking {gate} first."),
        );
    }
    ValidationResult::Valid
}

pub(super) fn move_fleet(
    ctx: &Ctx<'_>,
    fleet_id: &FleetId,
    path: &[SystemId],
    destination: &SystemId,
) -> ValidationResult {
    let Some(fleet) = ctx.state.fleets.get(fleet_id) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Fleet {fleet_id} does not exist."),
        );
    };
    if fleet.owner != *ctx.actor {
        return reject(
            RejectionReason::NotOwned,
            format!("Fleet {fleet_id} is not under your control."),
        );
    }
    if !ctx.state.systems.contains_key(destination) {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Move destination {destination} is an unknown system."),
        );
    }
    let Some(last) = path.last() else {
        return reject(
            RejectionReason::NoPath,
            format!(
                "MoveFleet path is empty; supply the ordered systems to traverse to \
                 {destination}."
            ),
        );
    };
    if last != destination {
        return reject(
            RejectionReason::NoPath,
            format!("MoveFleet path does not end at the declared destination {destination}."),
        );
    }
    // With a lane graph, the path must start at the fleet's location and every
    // hop must be a lane; a fleet already in transit cannot be redirected.
    if !ctx.network.is_empty() {
        let origin = match &fleet.location {
            Some(origin) if !fleet.en_route() => origin,
            _ => {
                return reject(
                    RejectionReason::NoPath,
                    format!(
                        "Fleet {fleet_id} is already in transit; it cannot be redirected \
                         mid-lane this tick."
                    ),
                );
            }
        };
        if ctx.network.path_ticks(origin, path).is_none() {
            return reject(
                RejectionReason::NoPath,
                format!(
                    "MoveFleet path from {origin} to {destination} is not a connected \
                     sequence of lanes."
                ),
            );
        }
    }
    ValidationResult::Valid
}

pub(super) fn establish_route(ctx: &Ctx<'_>, a: &SystemId, b: &SystemId) -> ValidationResult {
    if a == b {
        return reject(
            RejectionReason::Malformed,
            "Route endpoints must be two distinct systems.".to_owned(),
        );
    }
    let unknown = |id: &SystemId| {
        reject(
            RejectionReason::TargetUnknown,
            format!("Route endpoint {id} is an unknown system."),
        )
    };
    let Some(system_a) = ctx.state.systems.get(a) else {
        return unknown(a);
    };
    let Some(system_b) = ctx.state.systems.get(b) else {
        return unknown(b);
    };
    if !system_a.is_owned_by(ctx.actor) && !system_b.is_owned_by(ctx.actor) {
        return reject(
            RejectionReason::NotOwned,
            format!("You must own at least one endpoint to establish a route between {a} and {b}."),
        );
    }
    ValidationResult::Valid
}
