//! The development step: queuing construction and research, and advancing
//! everything in flight (construction, terraforming, research) by one tick.

use crate::config::BalanceProfile;
use crate::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Faction, FactionId, GameState,
    Planet, PlanetId, ResourceBundle, SystemId, TechId, TechProgress, TechStatus,
};

use super::event::PublicEvent;
use super::jmath;
use super::ledger::SpendLedger;

/// Queues a building: places it `UNDER_CONSTRUCTION` in the named free slot of a
/// planet the actor owns and escrows its configured cost. A planet the actor
/// does not own, an out-of-range slot, an occupied slot, or a cost the actor
/// can no longer cover this tick (it passed validation alone, but an earlier
/// spend of the same tick used the resources) is a no-op.
pub fn begin_build(
    state: &mut GameState,
    actor: &FactionId,
    planet: &PlanetId,
    slot: i32,
    building_type: BuildingType,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
) {
    let Some((system_id, planet_index)) = locate(state, planet) else {
        return;
    };
    let stockpiles = state
        .factions
        .get(actor)
        .map_or(ResourceBundle::ZERO, |f| f.stockpiles);
    let Some(system) = state.systems.get_mut(&system_id) else {
        return;
    };
    if !system.is_owned_by(actor) {
        return;
    }
    let Some(target) = system.planets.get_mut(planet_index) else {
        return;
    };
    if slot < 0
        || slot >= target.slots_total
        || target.buildings.iter().any(|b| b.slot_index == slot)
    {
        return;
    }
    let cost = profile
        .construction
        .costs
        .get(building_type.config_key())
        .copied()
        .unwrap_or(ResourceBundle::ZERO);
    if !jmath::is_zero_bundle(cost) && !ledger.try_escrow(actor, stockpiles, cost) {
        return;
    }
    let queued = Building::new(slot, building_type, BuildingStatus::UnderConstruction, 0);
    // Every planet of the system carrying this id is replaced by the updated one.
    let mut updated = target.clone();
    updated.buildings.push(queued);
    for p in &mut system.planets {
        if p.id == updated.id {
            *p = updated.clone();
        }
    }
}

/// Starts a research project: marks a locked (or never-seen) tech
/// `RESEARCHING` and escrows its Tech cost. Unknown nodes, nodes already in
/// progress or unlocked, nodes whose prerequisites are not all unlocked, and a
/// cost the actor can no longer cover this tick are no-ops.
pub fn begin_research(
    state: &mut GameState,
    actor: &FactionId,
    tech_id: &TechId,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
) {
    let Some(faction) = state.factions.get_mut(actor) else {
        return;
    };
    if faction
        .tech_progress
        .get(tech_id)
        .is_some_and(|existing| existing.status != TechStatus::Locked)
    {
        return;
    }
    let Some(&tech_cost) = profile.tech.costs.get(tech_id.as_str()) else {
        return;
    };
    if !prerequisites_met(faction, tech_id, profile) {
        return;
    }
    if !tech_cost.is_finite() || tech_cost < 0.0 {
        return;
    }
    if tech_cost > 0.0
        && !ledger.try_escrow(
            actor,
            faction.stockpiles,
            ResourceBundle::new(0.0, 0.0, 0.0, tech_cost, 0.0),
        )
    {
        return;
    }
    faction.tech_progress.insert(
        tech_id.clone(),
        TechProgress::new(tech_id.clone(), TechStatus::Researching, 0),
    );
}

/// Starting a terraform is implicit: an active Terraformer on a planet whose
/// biome has a next rung advances by itself in [`advance`]. The action changes
/// nothing.
pub fn begin_terraform(
    _state: &mut GameState,
    _actor: &FactionId,
    _planet: &PlanetId,
    _profile: &BalanceProfile,
) {
}

/// Advances everything in flight by one tick: construction and terraforming in
/// system-id order, then research in faction-id order. A completed research
/// project emits [`PublicEvent::TechUnlocked`].
pub fn advance(
    state: &mut GameState,
    profile: &BalanceProfile,
    tick: i64,
    events: &mut Vec<PublicEvent>,
) {
    for system in state.systems.values_mut() {
        advance_system(system, profile);
    }
    advance_research(state, profile, tick, events);
}

fn advance_system(system: &mut ActiveSystem, profile: &BalanceProfile) {
    for planet in &mut system.planets {
        advance_planet(planet, profile);
    }
}

/// Ticks a planet's buildings in slot order. When anything progressed, the
/// planet's building list is left in slot order.
fn advance_planet(planet: &mut Planet, profile: &BalanceProfile) {
    let build_times = &profile.construction.build_times;
    let mut sorted = planet.buildings.clone();
    sorted.sort_by_key(|b| b.slot_index);

    let mut result = Vec::with_capacity(sorted.len());
    let mut biome = planet.biome;
    let mut changed = false;
    for b in sorted {
        if b.status == BuildingStatus::UnderConstruction {
            let time = build_times
                .get(b.building_type.config_key())
                .copied()
                .unwrap_or(0);
            let progress = b.progress.wrapping_add(1);
            if progress >= time {
                result.push(Building::new(
                    b.slot_index,
                    b.building_type,
                    BuildingStatus::Active,
                    0,
                ));
            } else {
                result.push(Building::new(
                    b.slot_index,
                    b.building_type,
                    BuildingStatus::UnderConstruction,
                    progress,
                ));
            }
            changed = true;
        } else if b.building_type == BuildingType::Terraformer
            && b.status == BuildingStatus::Active
            && let Some(next) = next_biome(biome, profile)
        {
            let step_time = build_times.get("terraformerStep").copied().unwrap_or(0);
            let progress = b.progress.wrapping_add(1);
            if progress >= step_time {
                biome = next;
                result.push(Building::new(
                    b.slot_index,
                    b.building_type,
                    BuildingStatus::Active,
                    0,
                ));
            } else {
                result.push(Building::new(
                    b.slot_index,
                    b.building_type,
                    BuildingStatus::Active,
                    progress,
                ));
            }
            changed = true;
        } else {
            result.push(b);
        }
    }
    if changed {
        planet.biome = biome;
        planet.buildings = result;
    }
}

fn advance_research(
    state: &mut GameState,
    profile: &BalanceProfile,
    tick: i64,
    events: &mut Vec<PublicEvent>,
) {
    let times = &profile.tech.times;
    for (fid, faction) in &mut state.factions {
        for (tech_id, tp) in &mut faction.tech_progress {
            if tp.status != TechStatus::Researching {
                continue;
            }
            let time = times.get(tech_id.as_str()).copied().unwrap_or(0);
            let progress = tp.progress.wrapping_add(1);
            if progress >= time {
                *tp = TechProgress::new(tech_id.clone(), TechStatus::Unlocked, 0);
                events.push(PublicEvent::TechUnlocked {
                    faction: fid.clone(),
                    tech_id: tech_id.as_str().to_owned(),
                    tick,
                });
            } else {
                *tp = TechProgress::new(tech_id.clone(), TechStatus::Researching, progress);
            }
        }
    }
}

/// True iff every prerequisite of `tech_id` in the profile's tech graph is
/// unlocked by `faction` (vacuously true for a node without prerequisites).
#[must_use]
pub fn prerequisites_met(faction: &Faction, tech_id: &TechId, profile: &BalanceProfile) -> bool {
    let Some(prereqs) = profile.tech.prereqs.get(tech_id.as_str()) else {
        return true;
    };
    prereqs.iter().all(|required| {
        TechId::try_new(required.as_str())
            .ok()
            .is_some_and(|id| faction.has_unlocked(&id))
    })
}

/// The tech whose unlock list contains `capability`, if any (the first in tech
/// key order when several list it).
#[must_use]
pub fn gating_tech(capability: &str, profile: &BalanceProfile) -> Option<TechId> {
    profile
        .tech
        .unlocks
        .iter()
        .find(|(_, unlocked)| unlocked.iter().any(|c| c == capability))
        .and_then(|(tech, _)| TechId::try_new(tech.as_str()).ok())
}

/// True iff `capability` is ungated, or its gating tech is unlocked by `faction`.
#[must_use]
pub fn capability_unlocked(faction: &Faction, capability: &str, profile: &BalanceProfile) -> bool {
    gating_tech(capability, profile).is_none_or(|gate| faction.has_unlocked(&gate))
}

/// The next rung of the terraform chain above `biome`, if the profile has one.
fn next_biome(biome: Biome, profile: &BalanceProfile) -> Option<Biome> {
    let next_key = profile
        .construction
        .terraform_chain
        .get(biome.config_key())?;
    Biome::ALL
        .iter()
        .copied()
        .find(|candidate| candidate.config_key() == next_key)
}

/// The system (first in id order) and planet index hosting `planet`.
pub(crate) fn locate(state: &GameState, planet: &PlanetId) -> Option<(SystemId, usize)> {
    state.systems.iter().find_map(|(id, system)| {
        system
            .planets
            .iter()
            .position(|p| p.id == *planet)
            .map(|index| (id.clone(), index))
    })
}
