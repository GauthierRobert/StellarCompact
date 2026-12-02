//! The peaceful scripted bot: develop, expand, never fight.

use serde::{Deserialize, Serialize};

use stellar_engine::action::{Action, AgentResponse};
use stellar_engine::compat::is_blank;
use stellar_engine::state::{BuildingType, FactionId, PlanetId, SystemId};

use crate::view::{NeighbourView, WorldView};

use super::{RestoreError, Sovereign, SovereignConfigError};

/// What the bot was doing when it last acted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Phase {
    /// Heading for a committed expansion target it has not reached yet.
    Scout,
    /// Settling the committed target.
    Colonise,
    /// Developing its holdings; no live expansion target.
    Fortify,
}

/// The bot's whole memory between ticks: the one neutral system it has committed
/// to expanding into, and the phase it last acted in. Bounded by construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanMemory {
    /// The committed expansion target, if any.
    pub colonise_target: Option<SystemId>,
    /// The phase of the last action.
    pub phase: Phase,
}

impl PlanMemory {
    /// No target, fortifying: the memory of a new bot.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            colonise_target: None,
            phase: Phase::Fortify,
        }
    }
}

impl Default for PlanMemory {
    fn default() -> Self {
        Self::empty()
    }
}

/// A deterministic, model-free Sovereign for tests and empty seats.
///
/// Each tick it emits exactly one action — the first rung of this ladder that
/// applies:
///
/// 1. **Shipyard** — Minerals at or above the ship-economy threshold and no
///    Shipyard anywhere: build one in the first free slot.
/// 2. **Economy** — Minerals at or above the build floor: build in the first
///    free slot a Solar Array if Energy is at or below its floor, else a Farm if
///    Food is at or below its floor, else a Mine.
/// 3. **Colonise** — a neutral neighbour with an idle own fleet parked at it:
///    settle its lowest-id planet (the committed target first).
/// 4. **Colony ship** — a Shipyard, Minerals at or above the threshold and any
///    neutral neighbour: build the colony-ship archetype at the lowest-id
///    Shipyard system.
/// 5. **Explore** — an idle fleet and an *unexplored* neutral neighbour: explore
///    it (the committed target first).
/// 6. **Hold**.
///
/// "First free slot" is: lowest-id owned system, then lowest-id planet, then its
/// lowest free slot. The thresholds are stockpile proxies because costs live in
/// the balance profile, not in the view; the engine still validates every action.
///
/// # Plan memory
///
/// The bot carries a [`PlanMemory`] so it pursues one expansion target across
/// ticks. At the top of every `decide` the target is reconciled against the
/// view: kept if it is still a neutral neighbour, otherwise replaced by the
/// lowest-id colonisable neutral, else the lowest-id neutral, else nothing.
/// Development rungs clear the target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptedSovereign {
    faction_id: FactionId,
    min_minerals_to_build: f64,
    energy_floor: f64,
    food_floor: f64,
    ship_economy_mineral_threshold: f64,
    colony_ship_spec: String,
    #[serde(default)]
    plan: PlanMemory,
}

impl ScriptedSovereign {
    /// Minerals the faction must hold before the bot queues an economy building.
    pub const DEFAULT_MIN_MINERALS_TO_BUILD: f64 = 50.0;
    /// Minerals at or above which the bot pivots into shipyard and colony ships.
    pub const DEFAULT_SHIP_ECONOMY_MINERAL_THRESHOLD: f64 = 200.0;
    /// The ungated hauler archetype built as the colony ship.
    pub const DEFAULT_COLONY_SHIP_SPEC: &'static str = "freighter";
    /// Energy at or below which the bot prefers a Solar Array.
    pub const DEFAULT_ENERGY_FLOOR: f64 = 50.0;
    /// Food at or below which the bot prefers a Farm.
    pub const DEFAULT_FOOD_FLOOR: f64 = 30.0;

    /// A bot for `faction_id` with the default thresholds.
    #[must_use]
    pub fn new(faction_id: FactionId) -> Self {
        Self {
            faction_id,
            min_minerals_to_build: Self::DEFAULT_MIN_MINERALS_TO_BUILD,
            energy_floor: Self::DEFAULT_ENERGY_FLOOR,
            food_floor: Self::DEFAULT_FOOD_FLOOR,
            ship_economy_mineral_threshold: Self::DEFAULT_SHIP_ECONOMY_MINERAL_THRESHOLD,
            colony_ship_spec: Self::DEFAULT_COLONY_SHIP_SPEC.to_owned(),
            plan: PlanMemory::empty(),
        }
    }

    /// Overrides the Minerals build floor.
    ///
    /// # Errors
    /// If the value is negative or NaN.
    pub fn with_min_minerals_to_build(
        mut self,
        minerals: f64,
    ) -> Result<Self, SovereignConfigError> {
        self.min_minerals_to_build = non_negative(
            minerals,
            "ScriptedSovereign.minMineralsToBuild must be >= 0",
        )?;
        Ok(self)
    }

    /// Overrides the Energy and Food pressure floors.
    ///
    /// # Errors
    /// If either value is negative or NaN.
    pub fn with_pressure_floors(
        mut self,
        energy_floor: f64,
        food_floor: f64,
    ) -> Result<Self, SovereignConfigError> {
        self.energy_floor =
            non_negative(energy_floor, "ScriptedSovereign.energyFloor must be >= 0")?;
        self.food_floor = non_negative(food_floor, "ScriptedSovereign.foodFloor must be >= 0")?;
        Ok(self)
    }

    /// Overrides the ship-economy threshold and the colony-ship archetype.
    ///
    /// # Errors
    /// If the threshold is negative or NaN, or the archetype is blank.
    pub fn with_ship_economy(
        mut self,
        mineral_threshold: f64,
        colony_ship_spec: impl Into<String>,
    ) -> Result<Self, SovereignConfigError> {
        let colony_ship_spec = colony_ship_spec.into();
        if is_blank(&colony_ship_spec) {
            return Err(SovereignConfigError(
                "ScriptedSovereign.colonyShipSpec must be non-blank",
            ));
        }
        self.ship_economy_mineral_threshold = non_negative(
            mineral_threshold,
            "ScriptedSovereign.shipEconomyMineralThreshold must be >= 0",
        )?;
        self.colony_ship_spec = colony_ship_spec;
        Ok(self)
    }

    /// The bot's current plan memory.
    #[must_use]
    pub const fn plan(&self) -> &PlanMemory {
        &self.plan
    }

    /// Replaces the plan memory (resuming a match).
    pub fn set_plan(&mut self, plan: PlanMemory) {
        self.plan = plan;
    }

    /// Keeps a committed target the view still supports; otherwise commits to
    /// the canonical frontier target, if there is one.
    fn reconcile(&self, view: &WorldView) -> PlanMemory {
        if let Some(held) = &self.plan.colonise_target
            && is_live_target(view, held)
        {
            return self.plan.clone();
        }
        pick_expansion_target(view).map_or_else(PlanMemory::empty, |target| PlanMemory {
            colonise_target: Some(target),
            phase: Phase::Scout,
        })
    }

    /// The ladder. Returns the action, its phase, and whether it keeps the
    /// committed target alive.
    fn choose(&self, view: &WorldView, target: Option<&SystemId>) -> (Action, Phase, bool) {
        if let Some(action) = self.choose_shipyard(view) {
            return (action, Phase::Fortify, false);
        }
        if let Some(action) = self.choose_build(view) {
            return (action, Phase::Fortify, false);
        }
        if let Some(action) = choose_colonise(view, target) {
            return (action, Phase::Colonise, true);
        }
        if let Some(action) = self.choose_construct_colony_ship(view) {
            return (action, Phase::Scout, true);
        }
        if let Some(action) = choose_explore(view, target) {
            return (action, Phase::Scout, true);
        }
        (Action::hold(), Phase::Fortify, false)
    }

    fn choose_shipyard(&self, view: &WorldView) -> Option<Action> {
        if view.self_view.stockpiles.minerals < self.ship_economy_mineral_threshold {
            return None;
        }
        if view.own_systems.iter().any(|s| s.has_shipyard) {
            return None;
        }
        first_free_slot(view).map(|(planet, slot)| Action::Build {
            planet,
            slot,
            building_type: BuildingType::Shipyard,
        })
    }

    fn choose_build(&self, view: &WorldView) -> Option<Action> {
        let stockpiles = &view.self_view.stockpiles;
        if stockpiles.minerals < self.min_minerals_to_build {
            return None;
        }
        let building_type = if stockpiles.energy <= self.energy_floor {
            BuildingType::SolarArray
        } else if stockpiles.food <= self.food_floor {
            BuildingType::Farm
        } else {
            BuildingType::Mine
        };
        first_free_slot(view).map(|(planet, slot)| Action::Build {
            planet,
            slot,
            building_type,
        })
    }

    fn choose_construct_colony_ship(&self, view: &WorldView) -> Option<Action> {
        if view.self_view.stockpiles.minerals < self.ship_economy_mineral_threshold {
            return None;
        }
        if !view.neighbours.iter().any(NeighbourView::is_neutral) {
            return None;
        }
        view.own_systems
            .iter()
            .filter(|s| s.has_shipyard)
            .map(|s| &s.id)
            .min()
            .map(|system| Action::BuildFleet {
                system: system.clone(),
                ship_spec: self.colony_ship_spec.clone(),
            })
    }
}

impl Sovereign for ScriptedSovereign {
    fn faction_id(&self) -> &FactionId {
        &self.faction_id
    }

    fn decide(&mut self, view: &WorldView) -> AgentResponse {
        let reconciled = self.reconcile(view);
        let (action, phase, keeps_target) = self.choose(view, reconciled.colonise_target.as_ref());
        self.plan = PlanMemory {
            colonise_target: reconciled.colonise_target.filter(|_| keeps_target),
            phase,
        };
        // Silent in negotiation: no messages.
        AgentResponse::now(Vec::new(), vec![action])
    }

    fn snapshot(&self) -> serde_json::Value {
        // A two-field struct of plain strings always serialises.
        serde_json::to_value(&self.plan).unwrap_or(serde_json::Value::Null)
    }

    fn restore(&mut self, snapshot: &serde_json::Value) -> Result<(), RestoreError> {
        self.plan = PlanMemory::deserialize(snapshot).map_err(|e| RestoreError(e.to_string()))?;
        Ok(())
    }
}

fn non_negative(value: f64, message: &'static str) -> Result<f64, SovereignConfigError> {
    if value >= 0.0 {
        Ok(value)
    } else {
        Err(SovereignConfigError(message))
    }
}

/// True iff `target` is still in the neighbour set and still neutral.
fn is_live_target(view: &WorldView, target: &SystemId) -> bool {
    view.neighbours
        .iter()
        .any(|n| n.system_id == *target && n.is_neutral())
}

/// The lowest-id colonisable neutral, else the lowest-id neutral.
fn pick_expansion_target(view: &WorldView) -> Option<SystemId> {
    view.neighbours
        .iter()
        .filter(|n| n.is_colonisable())
        .map(|n| &n.system_id)
        .min()
        .or_else(|| {
            view.neighbours
                .iter()
                .filter(|n| n.is_neutral())
                .map(|n| &n.system_id)
                .min()
        })
        .cloned()
}

/// Lowest-id owned system, then lowest-id planet, then its lowest free slot.
fn first_free_slot(view: &WorldView) -> Option<(PlanetId, i32)> {
    let mut systems: Vec<_> = view.own_systems.iter().collect();
    systems.sort_by(|a, b| a.id.cmp(&b.id));
    for system in systems {
        let mut planets: Vec<_> = system.owned_planets.iter().collect();
        planets.sort_by(|a, b| a.id.cmp(&b.id));
        if let Some(planet) = planets.into_iter().find(|p| p.has_free_slot()) {
            return Some((planet.id.clone(), planet.first_free_slot));
        }
    }
    None
}

/// Settles the committed target if it is colonisable now, else the lowest-id
/// colonisable neutral.
fn choose_colonise(view: &WorldView, committed: Option<&SystemId>) -> Option<Action> {
    let neutral = committed
        .and_then(|target| {
            view.neighbours
                .iter()
                .find(|n| n.system_id == *target && n.is_colonisable())
        })
        .or_else(|| {
            // First of the minima, as a stable `min` returns.
            view.neighbours
                .iter()
                .filter(|n| n.is_colonisable())
                .reduce(|best, n| {
                    if n.system_id < best.system_id {
                        n
                    } else {
                        best
                    }
                })
        })?;
    let planet = neutral.colonisable_planets.iter().min()?;
    let via_fleet = neutral.reachable_via_fleet.as_ref()?;
    Some(Action::Colonize {
        planet: planet.clone(),
        via_fleet: via_fleet.clone(),
    })
}

/// Explores the committed target if it is an unexplored neutral, else the
/// lowest-id unexplored neutral. Needs an idle fleet.
fn choose_explore(view: &WorldView, committed: Option<&SystemId>) -> Option<Action> {
    if !view.own_fleets.iter().any(|f| f.is_idle()) {
        return None;
    }
    let unexplored = || {
        view.neighbours
            .iter()
            .filter(|n| n.is_neutral() && !n.explored)
            .map(|n| &n.system_id)
    };
    committed
        .filter(|target| unexplored().any(|id| id == *target))
        .or_else(|| unexplored().min())
        .map(|target| Action::Explore {
            target_system: target.clone(),
        })
}
