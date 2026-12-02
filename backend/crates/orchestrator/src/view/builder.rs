//! The server-side fog-of-war filter: `GameState` → one faction's [`WorldView`].
//!
//! # Security posture: default-deny
//!
//! Agents and clients are untrusted. Nothing about another faction enters a view
//! unless one of the rules below grants it, and what is not in the view cannot be
//! coaxed out of an agent by prompt injection. When adding a field, the question
//! is never "is this harmful?" but "which rule makes this visible?".
//!
//! What a faction observes:
//!
//! * **Own systems and fleets — in full** (planet roster, free slots, shipyard),
//!   with the lanes leaving each own system and each own fleet's location. Those
//!   lanes only ever name systems the sensor rule below already reveals.
//! * **Own wars** — the factions the observer is at war with.
//! * **Revealed neighbours — ownership, rough strength, last-seen tick only.** A
//!   foreign or neutral system is revealed by
//!   1. *sensor range*: it is one lane hop from a system the faction owns or has
//!      a fleet located at (per the supplied [`SystemAdjacency`]; without one this
//!      rule reveals nothing), or it hosts one of the faction's fleets; or
//!   2. *allied vision*: its owner shares an **active** `ALLIANCE` with the faction.
//!
//!   A neutral system the faction has an idle fleet parked at additionally exposes
//!   its planet ids and that fleet, so it can be colonised. Unrevealed systems are
//!   absent entirely.
//! * **Public ledgers**: every faction's reputation; treaties the faction is a
//!   party to; trade offers addressed to it.
//!
//! Never included: other factions' stockpiles, tech, planets, buildings, fleets
//! (even adjacent ones), orders not addressed to the observer, treaties between
//! third parties, wars between third parties, routes.
//!
//! The projection is pure and every list is sorted by id, so the same state
//! always yields the same view.

use std::collections::BTreeSet;

use stellar_engine::state::{
    ActiveSystem, BuildingStatus, BuildingType, Faction, FactionId, Fleet, FleetId, GameState,
    Planet, SystemId, TechId, TechStatus, TreatyStatus, TreatyType,
};

use super::{
    FleetView, InboxMessage, NeighbourView, OfferView, PlanetView, RepEntry, SelfView,
    SystemAdjacency, SystemView, TreatyView, WorldView,
};

/// A view could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ViewError {
    /// The observer is not a faction of the state.
    #[error("unknown faction '{0}'")]
    UnknownFaction(FactionId),
}

/// Builds fog-filtered [`WorldView`]s. See the [module docs](self) for the rules.
#[derive(Debug, Clone, Copy)]
pub struct WorldViewBuilder;

impl WorldViewBuilder {
    /// Builds `observer`'s view of `state`, delivering `inbox` (the negotiation
    /// messages addressed to it, in delivery order) verbatim.
    ///
    /// # Errors
    /// [`ViewError::UnknownFaction`] if `observer` is not in `state`.
    pub fn build(
        state: &GameState,
        adjacency: &SystemAdjacency,
        observer: &FactionId,
        inbox: &[InboxMessage],
    ) -> Result<WorldView, ViewError> {
        let me = state
            .factions
            .get(observer)
            .ok_or_else(|| ViewError::UnknownFaction(observer.clone()))?;

        let allies = active_allies(state, observer);
        let sensor_reach = sensor_reach(state, adjacency, observer);

        let mut own_systems = Vec::new();
        let mut neighbours = Vec::new();
        for system in state.systems.values() {
            if system.is_owned_by(observer) {
                own_systems.push(own_system_view(system, adjacency));
                continue;
            }
            // Foreign or neutral: included only if a visibility rule reveals it.
            let by_sensor = sensor_reach.contains(&system.id);
            let by_ally = system.owner.as_ref().is_some_and(|o| allies.contains(o));
            if !by_sensor && !by_ally {
                continue;
            }
            // Planet ids only for a neutral the observer physically occupies.
            let colony_fleet = if system.owner.is_none() {
                idle_own_fleet_at(state, observer, &system.id)
            } else {
                None
            };
            let colonisable_planets = if colony_fleet.is_some() {
                let mut ids: Vec<_> = system.planets.iter().map(|p| p.id.clone()).collect();
                ids.sort();
                ids
            } else {
                Vec::new()
            };
            neighbours.push(NeighbourView {
                system_id: system.id.clone(),
                owner: system.owner.clone(),
                rough_strength: rough_strength(system),
                last_seen_tick: state.tick,
                explored: true,
                colonisable_planets,
                reachable_via_fleet: colony_fleet,
            });
        }

        let own_fleets = state
            .fleets
            .values()
            .filter(|f| f.owner == *observer)
            .map(|f| fleet_view(f, adjacency))
            .collect();

        let treaties = state
            .treaties
            .values()
            .filter(|t| t.parties.contains(observer))
            .map(|t| TreatyView {
                id: t.id.clone(),
                treaty_type: t.treaty_type,
                parties: t.parties.clone(),
                status: t.status,
            })
            .collect();

        let reputations = state
            .factions
            .values()
            .map(|f| RepEntry {
                faction_id: f.id.clone(),
                reputation: f.reputation,
            })
            .collect();

        let pending_offers = state
            .market_orders
            .values()
            .filter(|o| o.addressee.as_ref() == Some(observer))
            .map(|o| OfferView {
                id: o.id.clone(),
                from: o.faction.clone(),
                expires_tick: o.expires_tick,
            })
            .collect();

        Ok(WorldView {
            tick: state.tick,
            self_view: SelfView {
                id: me.id.clone(),
                name: me.name.clone(),
                reputation: me.reputation,
                stockpiles: me.stockpiles,
                tech_known: techs_with(me, TechStatus::Unlocked),
                tech_researching: techs_with(me, TechStatus::Researching),
            },
            own_systems,
            own_fleets,
            neighbours,
            treaties,
            reputations,
            pending_offers,
            events: Vec::new(),
            inbox: inbox.to_vec(),
            at_war_with: at_war_with(state, observer),
        })
    }

    /// [`build`](Self::build) with nothing in the inbox.
    ///
    /// # Errors
    /// [`ViewError::UnknownFaction`] if `observer` is not in `state`.
    pub fn build_without_inbox(
        state: &GameState,
        adjacency: &SystemAdjacency,
        observer: &FactionId,
    ) -> Result<WorldView, ViewError> {
        Self::build(state, adjacency, observer, &[])
    }
}

/// Factions sharing vision with `observer`: the other parties of its ACTIVE
/// alliances. A proposed, expired or broken alliance grants nothing.
fn active_allies<'a>(state: &'a GameState, observer: &FactionId) -> BTreeSet<&'a FactionId> {
    state
        .treaties
        .values()
        .filter(|t| {
            t.treaty_type == TreatyType::Alliance
                && t.status == TreatyStatus::Active
                && t.parties.contains(observer)
        })
        .flat_map(|t| t.parties.iter())
        .filter(|party| *party != observer)
        .collect()
}

/// Systems in `observer`'s sensor footprint: those it owns, those its fleets are
/// located at, and their one-hop lane neighbours.
fn sensor_reach<'a>(
    state: &'a GameState,
    adjacency: &'a SystemAdjacency,
    observer: &FactionId,
) -> BTreeSet<&'a SystemId> {
    let mut anchors: BTreeSet<&SystemId> = state
        .systems
        .values()
        .filter(|s| s.is_owned_by(observer))
        .map(|s| &s.id)
        .collect();
    anchors.extend(
        state
            .fleets
            .values()
            .filter(|f| f.owner == *observer)
            .filter_map(|f| f.location.as_ref()),
    );
    let mut reach = anchors.clone();
    for anchor in anchors {
        reach.extend(adjacency.neighbours(anchor));
    }
    reach
}

/// True iff the fleet has a non-empty travel path.
fn en_route(fleet: &Fleet) -> bool {
    fleet.enroute_path.as_ref().is_some_and(|p| !p.is_empty())
}

/// The lowest-id fleet of `observer` parked (not en route) at `system`.
fn idle_own_fleet_at(
    state: &GameState,
    observer: &FactionId,
    system: &SystemId,
) -> Option<FleetId> {
    // `fleets` iterates in ascending id order, so the first match is the lowest id.
    state
        .fleets
        .values()
        .find(|f| f.owner == *observer && !en_route(f) && f.location.as_ref() == Some(system))
        .map(|f| f.id.clone())
}

/// The factions `observer` is at war with, ascending and distinct.
fn at_war_with(state: &GameState, observer: &FactionId) -> Vec<FactionId> {
    let enemies: BTreeSet<FactionId> = state
        .wars
        .iter()
        .filter(|war| war.involves(observer))
        .map(|war| {
            if war.a() == observer {
                war.b()
            } else {
                war.a()
            }
        })
        .cloned()
        .collect();
    enemies.into_iter().collect()
}

/// The lane neighbours of `system`, ascending and distinct.
fn lane_neighbours(adjacency: &SystemAdjacency, system: &SystemId) -> Vec<SystemId> {
    let sorted: BTreeSet<&SystemId> = adjacency.neighbours(system).iter().collect();
    sorted.into_iter().cloned().collect()
}

fn techs_with(me: &Faction, status: TechStatus) -> Vec<TechId> {
    let mut known: Vec<TechId> = me
        .tech_progress
        .values()
        .filter(|tp| tp.status == status)
        .map(|tp| tp.tech_id.clone())
        .collect();
    known.sort();
    known
}

fn own_system_view(system: &ActiveSystem, adjacency: &SystemAdjacency) -> SystemView {
    let has_shipyard = system
        .planets
        .iter()
        .flat_map(|p| p.buildings.iter())
        .any(|b| b.building_type == BuildingType::Shipyard);
    let mut owned_planets: Vec<PlanetView> = system.planets.iter().map(planet_view).collect();
    // Stable sort: planets sharing an id keep roster order.
    owned_planets.sort_by(|a, b| a.id.cmp(&b.id));
    SystemView {
        id: system.id.clone(),
        name: system.name.clone(),
        owned: true,
        owned_planets,
        has_shipyard,
        lane_neighbours: lane_neighbours(adjacency, &system.id),
        has_active_shipyard: system
            .planets
            .iter()
            .flat_map(|p| p.buildings.iter())
            .any(|b| {
                b.building_type == BuildingType::Shipyard && b.status == BuildingStatus::Active
            }),
    }
}

fn planet_view(planet: &Planet) -> PlanetView {
    let slots = usize::try_from(planet.slots_total).unwrap_or(0);
    let mut occupied = vec![false; slots];
    for building in &planet.buildings {
        if let Some(slot) = usize::try_from(building.slot_index)
            .ok()
            .and_then(|index| occupied.get_mut(index))
        {
            *slot = true;
        }
    }
    let free_slots = occupied.iter().filter(|taken| !**taken).count();
    let first_free_slot = occupied.iter().position(|taken| !*taken);
    PlanetView {
        id: planet.id.clone(),
        slots_total: planet.slots_total,
        // Both are bounded by `slots_total`, an `i32`.
        free_slots: i32::try_from(free_slots).unwrap_or(i32::MAX),
        first_free_slot: first_free_slot
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1),
    }
}

fn fleet_view(fleet: &Fleet, adjacency: &SystemAdjacency) -> FleetView {
    FleetView {
        lane_neighbours: fleet
            .location
            .as_ref()
            .map_or_else(Vec::new, |at| lane_neighbours(adjacency, at)),
        id: fleet.id.clone(),
        location: fleet.location.clone(),
        en_route: en_route(fleet),
        stance: fleet.stance,
        total_ships: fleet
            .ships
            .iter()
            .fold(0i32, |sum, ship| sum.wrapping_add(ship.count)),
    }
}

/// A coarse strength bucket derived from population scale only.
fn rough_strength(system: &ActiveSystem) -> i32 {
    // Saturate at the top; the low 32 bits below (the reference behaviour for a
    // population under `i32::MIN`, which a valid state never has).
    #[allow(clippy::cast_possible_truncation)]
    {
        system.population.min(i64::from(i32::MAX)) as i32
    }
}
