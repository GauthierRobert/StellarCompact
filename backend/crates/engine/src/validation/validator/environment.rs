//! Rules of the actions a faction takes on the map: exploring, settling,
//! building, researching, moving fleets and opening routes.

use crate::compat::double_to_string;
use crate::state::{
    ActiveSystem, BuildingStatus, BuildingType, FleetId, GameState, PhysicalResource, Planet,
    PlanetId, ResourceBundle, SystemId, TechId, TechStatus,
};

use super::tech::{locked_behind, missing_prerequisites, prerequisites_met};
use super::{Ctx, describe, reject};
use crate::resolve::development::terraform_ready;
use crate::resolve::routes::{capacity, endpoints_serviceable, owned_count, route_id, setup_cost};
use crate::resolve::shipyard::{fleets_of, has_parked_fleet, queued_at};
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

/// True iff `target` is one lane from a system the actor owns or from a system
/// one of its fleets is *stationed* in.
///
/// A fleet under way does not count: its `location` is only the origin of the
/// lane it is on, a system it has already left. Counting it would let a
/// faction keep exploring around a system it merely departed from.
fn adjacent_to_presence(ctx: &Ctx<'_>, target: &SystemId) -> bool {
    let from_owned =
        ctx.state.systems.values().any(|system| {
            system.is_owned_by(ctx.actor) && ctx.network.adjacent(&system.id, target)
        });
    from_owned
        || ctx.state.fleets.values().any(|fleet| {
            fleet.owner == *ctx.actor
                && !fleet.en_route()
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
    // Ownership is per system: once the host is the actor's, every planet in it
    // already is. Colonising again would found the same colony twice.
    if host.is_owned_by(ctx.actor) {
        return reject(
            RejectionReason::Malformed,
            format!(
                "Planet {planet} is already yours: system {} is already colonised by you. \
                 Build on it, or colonise a planet in an unowned system.",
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
    let cost = crate::resolve::colony_cost(ctx.state, ctx.actor, ctx.profile);
    if !ctx.faction.stockpiles.can_afford(cost) {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "Insufficient resources to found a colony; need {}.",
                describe(cost)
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
    if slot < 0 {
        return reject(
            RejectionReason::Malformed,
            format!("Slot {slot} is not a slot index; slots are numbered from 0."),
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
    if progress.is_some_and(|p| p.status == TechStatus::Researching) {
        return reject(
            RejectionReason::Malformed,
            format!("Tech {tech_id} is already being researched."),
        );
    }
    // A tech the profile does not price is not part of this match's tree, even
    // if a (stale or injected) progress entry mentions it: researching it would
    // be free.
    let Some(tech_cost) = ctx.profile.tech.costs.get(key).copied() else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Unknown tech {tech_id}."),
        );
    };
    if !ctx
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
    if !ctx
        .profile
        .construction
        .terraform_chain
        .contains_key(planet.biome.config_key())
    {
        return reject(
            RejectionReason::Malformed,
            format!(
                "Planet {planet_id} ({}) is at the top of the terraform chain; it cannot be \
                 improved further.",
                planet.biome
            ),
        );
    }
    if !terraform_ready(planet, ctx.profile) {
        return reject(
            RejectionReason::Malformed,
            format!(
                "Planet {planet_id} is already mid-way through a terraform step; wait for it \
                 to finish."
            ),
        );
    }
    let cost = ctx.profile.construction.terraform_step_cost;
    if !ctx.faction.stockpiles.can_afford(cost) {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "Insufficient resources for a terraform step; need {}.",
                describe(cost)
            ),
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
    // The ship specs of a match are the tiers its combat profile rates. A
    // profile that rates none (a bare test profile) accepts any spec.
    let known_specs = &ctx.profile.combat.tier_multipliers;
    if !known_specs.is_empty() && !known_specs.contains_key(ship_spec) {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Unknown ship spec {ship_spec}."),
        );
    }
    if let Some(gate) = locked_behind(ctx.faction, ship_spec, ctx.profile) {
        return reject(
            RejectionReason::TechPrereqMissing,
            format!("Ship tier {ship_spec} requires unlocking {gate} first."),
        );
    }
    let berths = usize::try_from(ctx.profile.shipyard.max_queue_per_system).unwrap_or(0);
    if queued_at(ctx.state, ctx.actor, system) >= berths {
        return reject(
            RejectionReason::NoFreeSlot,
            format!(
                "The shipyard at {system} is already building {berths} hull(s); wait for one \
                 to launch."
            ),
        );
    }
    let max_fleets = usize::try_from(ctx.profile.shipyard.max_fleets_per_faction).unwrap_or(0);
    if fleets_of(ctx.state, ctx.actor) >= max_fleets
        && !has_parked_fleet(ctx.state, ctx.actor, system)
    {
        return reject(
            RejectionReason::NoFreeSlot,
            format!(
                "You already field {max_fleets} fleets, the most allowed; park a fleet at \
                 {system} for the new hull to join."
            ),
        );
    }
    let cost = ctx.profile.shipyard.cost_of(ship_spec);
    if !ctx.faction.stockpiles.can_afford(cost) {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "Insufficient resources to build a {ship_spec}; need {}.",
                describe(cost)
            ),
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
    // A sensible path visits each system at most a handful of times; one longer
    // than twice the active map is a loop that only burns resolver time.
    let longest = ctx.state.systems.len().saturating_mul(2);
    if path.len() > longest {
        return reject(
            RejectionReason::NoPath,
            format!(
                "MoveFleet path has {} hops; at most {longest} are allowed on this map.",
                path.len()
            ),
        );
    }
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
        let Some(total_ticks) = ctx.network.path_ticks(origin, path) else {
            return reject(
                RejectionReason::NoPath,
                format!(
                    "MoveFleet path from {origin} to {destination} is not a connected \
                     sequence of lanes."
                ),
            );
        };
        // The whole journey's Energy is paid at launch.
        let cost_per_tick = ctx.profile.movement.energy_cost_per_lane_tick;
        if cost_per_tick > 0.0 {
            let energy = crate::resolve::jmath::long_to_f64(total_ticks) * cost_per_tick;
            if !ctx
                .faction
                .stockpiles
                .can_afford(ResourceBundle::new(energy, 0.0, 0.0, 0.0, 0.0))
            {
                return reject(
                    RejectionReason::InsufficientResources,
                    format!(
                        "Insufficient Energy to move fleet {fleet_id}; the journey needs {} \
                         Energy.",
                        double_to_string(energy)
                    ),
                );
            }
        }
    }
    ValidationResult::Valid
}

pub(super) fn establish_route(
    ctx: &Ctx<'_>,
    a: &SystemId,
    b: &SystemId,
    resources: &[PhysicalResource],
    volume: f64,
) -> ValidationResult {
    if !volume.is_finite() || volume < 0.0 {
        return reject(
            RejectionReason::Malformed,
            "A route's volume must be a finite, non-negative number.".to_owned(),
        );
    }
    let max_volume = ctx.profile.routes.max_volume;
    if volume <= 0.0 || volume > max_volume {
        return reject(
            RejectionReason::Malformed,
            format!(
                "A route's volume must be above 0 and at most {}.",
                double_to_string(max_volume)
            ),
        );
    }
    if resources.is_empty() {
        return reject(
            RejectionReason::Malformed,
            "A route must carry at least one resource.".to_owned(),
        );
    }
    if resources
        .iter()
        .enumerate()
        .any(|(i, r)| resources[..i].contains(r))
    {
        return reject(
            RejectionReason::Malformed,
            "A route lists each resource it carries at most once.".to_owned(),
        );
    }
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
    if !endpoints_serviceable(ctx.state, ctx.actor, a, b) {
        return reject(
            RejectionReason::NotOwned,
            format!(
                "The far end of a route must be your own system or belong to a faction you \
                 have an active trade pact or alliance with; that is not the case between {a} \
                 and {b}."
            ),
        );
    }
    if !ctx.network.is_empty() && !ctx.network.adjacent(a, b) {
        return reject(
            RejectionReason::NoPath,
            format!("Systems {a} and {b} are not joined by a lane; a route runs along one lane."),
        );
    }
    if route_id(ctx.actor, a, b).is_some_and(|id| ctx.state.routes.contains_key(&id)) {
        return reject(
            RejectionReason::Malformed,
            format!("You already run a route between {a} and {b}."),
        );
    }
    let slots = capacity(ctx.state, ctx.actor, ctx.profile);
    if owned_count(ctx.state, ctx.actor) >= slots {
        return reject(
            RejectionReason::NoFreeSlot,
            format!(
                "You already run {slots} route(s), all you can; an active Market Hub adds \
                 route slots."
            ),
        );
    }
    let cost = setup_cost(volume, ctx.profile);
    if !ctx.faction.stockpiles.can_afford(cost) {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "Insufficient resources to open this route; need {}.",
                describe(cost)
            ),
        );
    }
    ValidationResult::Valid
}
