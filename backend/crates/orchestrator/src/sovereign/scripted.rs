//! The peaceful scripted bot: develop, expand, research, make peace, never fight.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use stellar_engine::action::{Action, AgentResponse};
use stellar_engine::compat::is_blank;
use stellar_engine::state::{
    BuildingType, FactionId, PlanetId, SystemId, TechId, TreatyStatus, TreatyType,
};

use crate::view::{FleetView, WorldView};

use super::retry::RetryBook;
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
/// to expanding into, the phase it last acted in, whom it has greeted, and the
/// actions it is backing off from. Bounded by construction: one target, one
/// entry per faction ever met, one entry per action wanted this tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanMemory {
    /// The committed expansion target, if any.
    pub colonise_target: Option<SystemId>,
    /// The phase of the last action.
    pub phase: Phase,
    /// The tick each foreign faction was first met (and greeted) on.
    #[serde(default)]
    pub contacted: BTreeMap<FactionId, i64>,
    /// One-shot actions being retried with a backoff.
    #[serde(default)]
    pub retries: RetryBook,
}

impl PlanMemory {
    /// No target, fortifying, nobody met: the memory of a new bot.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            colonise_target: None,
            phase: Phase::Fortify,
            contacted: BTreeMap::new(),
            retries: RetryBook::new(),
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
/// Each tick it works four independent desks and submits at most one action
/// from each of the first three (and `Hold` if no desk has anything to do):
///
/// 1. **Development** — Minerals at or above the ship-economy threshold and no
///    Shipyard anywhere: build one in the first free slot. Otherwise, Minerals
///    at or above the build floor: build in the first free slot a Solar Array if
///    Energy is at or below its floor, else a Farm if Food is at or below its
///    floor, else the producer of whichever of Minerals, Food and Energy is the
///    thinnest stockpile (Mine, Farm, Solar Array; ties in that order).
/// 2. **Expansion** — the first of:
///    * *Colonise*: a neutral system with an idle own fleet parked at it —
///      settle its lowest-id planet (the committed target first).
///    * *Set out*: no own fleet under way and Energy above its floor — send the
///      lowest-id idle fleet that can reach a neutral system along lanes it
///      knows (out of its own position, through own systems) to the committed
///      target if reachable, else to the nearest, lowest-id one.
///    * *Colony ship*: no fleet at all, a finished Shipyard and Minerals at or above the
///      threshold — order the colony-ship archetype at the lowest-id Shipyard
///      system.
///    * *Explore*: an idle fleet and an *unexplored* neutral neighbour.
/// 3. **Research** — Tech points at or above their floor and nothing in the lab:
///    the first tech of the research queue that is neither known nor skipped.
/// 4. **Diplomacy** — accepts every Non-Aggression, Trade Pact or Ceasefire
///    proposed to it; greets each foreign neighbour once (a `SendMessage`
///    action, so it is said exactly once however many negotiation rounds a tick
///    has) and proposes a Non-Aggression pact to every neighbour it is not at
///    war with and has no such pact, proposed or active, with.
///
/// "First free slot" is: lowest-id owned system, then lowest-id planet, then its
/// lowest free slot. The thresholds are stockpile proxies because costs live in
/// the balance profile, not in the view; the engine still validates every action.
///
/// # It does not nag
///
/// Every rung is conditioned on what the view shows, so an action that took
/// effect is not asked for again. What the view cannot show — a cost the bot
/// cannot afford, a tech id this profile does not have — is caught by the
/// [`RetryBook`]: an action wanted again unchanged is retried with an
/// exponential backoff instead of every tick.
///
/// # Plan memory
///
/// The bot carries a [`PlanMemory`] so it pursues one expansion target across
/// ticks. At the top of every `decide` the target is reconciled against the
/// view: kept if it is still a neutral neighbour, otherwise replaced by the
/// lowest-id colonisable neutral, else the lowest-id neutral, else nothing.
/// Deciding twice on the same view gives the same answer and the same memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptedSovereign {
    faction_id: FactionId,
    min_minerals_to_build: f64,
    energy_floor: f64,
    food_floor: f64,
    ship_economy_mineral_threshold: f64,
    colony_ship_spec: String,
    #[serde(default = "default_research_floor")]
    research_floor: f64,
    #[serde(default = "default_research_queue")]
    research_queue: Vec<TechId>,
    #[serde(default)]
    plan: PlanMemory,
}

fn default_research_floor() -> f64 {
    ScriptedSovereign::DEFAULT_RESEARCH_FLOOR
}

fn default_research_queue() -> Vec<TechId> {
    ScriptedSovereign::DEFAULT_RESEARCH_QUEUE
        .iter()
        .map(|id| TechId::new(*id))
        .collect()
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
    /// Tech points the faction must hold before the bot starts a tech.
    pub const DEFAULT_RESEARCH_FLOOR: f64 = 60.0;
    /// The prerequisite-free economy techs the bot researches, in order.
    pub const DEFAULT_RESEARCH_QUEUE: [&'static str; 4] = [
        "improvedExtraction",
        "hydroponics",
        "colonialLogistics",
        "marketNetworks",
    ];
    /// What the bot says to a faction it meets.
    pub const GREETING: &'static str =
        "Greetings. We seek peaceful borders and propose a non-aggression pact.";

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
            research_floor: Self::DEFAULT_RESEARCH_FLOOR,
            research_queue: default_research_queue(),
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

    /// Overrides the Research floor and the research queue (empty: no research).
    ///
    /// # Errors
    /// If the floor is negative or NaN.
    pub fn with_research(
        mut self,
        research_floor: f64,
        queue: impl IntoIterator<Item = TechId>,
    ) -> Result<Self, SovereignConfigError> {
        self.research_floor = non_negative(
            research_floor,
            "ScriptedSovereign.researchFloor must be >= 0",
        )?;
        self.research_queue = queue.into_iter().collect();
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
    fn reconcile(&self, view: &WorldView) -> Option<SystemId> {
        if let Some(held) = &self.plan.colonise_target
            && is_live_target(view, held)
        {
            return Some(held.clone());
        }
        pick_expansion_target(view)
    }

    /// The development desk: a Shipyard first, then the economy.
    fn choose_development(&self, view: &WorldView) -> Option<Action> {
        self.choose_shipyard(view)
            .or_else(|| self.choose_build(view))
    }

    /// The expansion desk. Returns the action, its phase and the system it
    /// heads for.
    fn choose_expansion(
        &self,
        view: &WorldView,
        target: Option<&SystemId>,
    ) -> Option<(Action, Phase, Option<SystemId>)> {
        if let Some((action, system)) = choose_colonise(view, target) {
            return Some((action, Phase::Colonise, Some(system)));
        }
        if let Some((action, system)) = self.choose_set_out(view, target) {
            return Some((action, Phase::Scout, Some(system)));
        }
        if let Some(action) = self.choose_construct_colony_ship(view) {
            return Some((action, Phase::Scout, target.cloned()));
        }
        choose_explore(view, target).map(|action| (action, Phase::Scout, target.cloned()))
    }

    /// Sends the lowest-id idle fleet that can reach a neutral system there.
    /// One expedition at a time: nothing sets out while a fleet is under way.
    fn choose_set_out(
        &self,
        view: &WorldView,
        committed: Option<&SystemId>,
    ) -> Option<(Action, SystemId)> {
        if view.self_view.stockpiles.energy <= self.energy_floor {
            return None;
        }
        if view.own_fleets.iter().any(|f| f.en_route) {
            return None;
        }
        let mut fleets: Vec<_> = view.own_fleets.iter().filter(|f| f.is_idle()).collect();
        fleets.sort_by(|a, b| a.id.cmp(&b.id));
        let neutral: BTreeSet<&SystemId> = view
            .neighbours
            .iter()
            .filter(|n| n.is_neutral())
            .map(|n| &n.system_id)
            .collect();
        fleets.into_iter().find_map(|fleet| {
            let path = route(view, fleet, |system| neutral.contains(system), committed)?;
            let destination = path.last()?.clone();
            Some((
                Action::MoveFleet {
                    fleet: fleet.id.clone(),
                    path,
                    destination: destination.clone(),
                },
                destination,
            ))
        })
    }

    /// The research desk: the next tech of the queue, one at a time.
    fn choose_research(&self, view: &WorldView) -> Option<Action> {
        let me = &view.self_view;
        if me.stockpiles.tech < self.research_floor || !me.tech_researching.is_empty() {
            return None;
        }
        self.research_queue
            .iter()
            .find(|tech| !me.tech_known.contains(tech))
            .map(|tech| Action::Research {
                tech_id: tech.clone(),
            })
    }

    /// The diplomacy desk's one-shot actions: accept peaceful proposals, propose
    /// Non-Aggression to every foreign neighbour without one.
    fn choose_diplomacy(&self, view: &WorldView) -> Vec<Action> {
        let mut actions: Vec<Action> = view
            .treaties
            .iter()
            .filter(|t| {
                t.status == TreatyStatus::Proposed
                    && t.parties.first() != Some(&self.faction_id)
                    && matches!(
                        t.treaty_type,
                        TreatyType::NonAggression | TreatyType::TradePact | TreatyType::Ceasefire
                    )
            })
            .map(|t| Action::AcceptTreaty {
                treaty_id: t.id.clone(),
            })
            .collect();
        for other in foreign_neighbours(view) {
            let has_pact = view.treaties.iter().any(|t| {
                t.treaty_type == TreatyType::NonAggression
                    && matches!(t.status, TreatyStatus::Proposed | TreatyStatus::Active)
                    && t.parties.contains(other)
            });
            if !has_pact && !view.at_war_with.contains(other) {
                actions.push(Action::ProposeTreaty {
                    to: other.clone(),
                    treaty_type: TreatyType::NonAggression,
                    terms: BTreeMap::new(),
                    duration: None,
                });
            }
        }
        actions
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
        // Under a pressure floor: fix that first. Otherwise shore up whichever
        // of the three physical stockpiles is thinnest, so that upkeep on the
        // buildings it keeps adding cannot quietly drain one of them to zero
        // (an empty Energy or Food stockpile starves its fleets). Ties go to the
        // Mine, then the Farm.
        let building_type = if stockpiles.energy <= self.energy_floor {
            BuildingType::SolarArray
        } else if stockpiles.food <= self.food_floor {
            BuildingType::Farm
        } else if stockpiles.minerals <= stockpiles.energy && stockpiles.minerals <= stockpiles.food
        {
            BuildingType::Mine
        } else if stockpiles.food <= stockpiles.energy {
            BuildingType::Farm
        } else {
            BuildingType::SolarArray
        };
        first_free_slot(view).map(|(planet, slot)| Action::Build {
            planet,
            slot,
            building_type,
        })
    }

    /// Orders a colony ship — only when the bot has no fleet left to expand
    /// with.
    fn choose_construct_colony_ship(&self, view: &WorldView) -> Option<Action> {
        if !view.own_fleets.is_empty() {
            return None;
        }
        if view.self_view.stockpiles.minerals < self.ship_economy_mineral_threshold {
            return None;
        }
        view.own_systems
            .iter()
            .filter(|s| s.has_active_shipyard)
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
        let tick = view.tick;
        let target = self.reconcile(view);
        let expansion = self.choose_expansion(view, target.as_ref());

        let mut wanted = Vec::new();
        wanted.extend(self.choose_development(view));
        wanted.extend(expansion.as_ref().map(|(action, _, _)| action.clone()));
        wanted.extend(self.choose_research(view));
        wanted.extend(self.choose_diplomacy(view));
        let mut actions = self.plan.retries.admit(tick, wanted);

        // A greeting has no effect a later view could show, so the memory of
        // having met someone is what makes it a one-off. It is an action, not a
        // negotiation message: actions count once per tick, however many rounds
        // the bot is asked in.
        for other in foreign_neighbours(view) {
            let met = *self.plan.contacted.entry(other.clone()).or_insert(tick);
            if met == tick {
                actions.push(Action::SendMessage {
                    to: other.clone(),
                    text: Self::GREETING.to_owned(),
                });
            }
        }

        let (phase, heading) = expansion.map_or((Phase::Fortify, None), |(action, phase, to)| {
            if actions.contains(&action) {
                (phase, to)
            } else {
                // Backing off from it: still the plan, but not this tick's act.
                (Phase::Fortify, to)
            }
        });
        self.plan.colonise_target = heading.or(target);
        self.plan.phase = phase;

        if actions.is_empty() {
            actions.push(Action::hold());
        }
        AgentResponse::now(Vec::new(), actions)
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

/// The foreign owners of revealed neighbour systems, ascending and distinct.
fn foreign_neighbours(view: &WorldView) -> BTreeSet<&FactionId> {
    view.neighbours
        .iter()
        .filter_map(|n| n.owner.as_ref())
        .filter(|owner| **owner != view.self_view.id)
        .collect()
}

/// The lane path from `fleet`'s position to a system satisfying `is_goal`: to
/// `preferred` if it can be reached, else to the nearest goal (lowest id among
/// equals). `None` if the fleet is in deep space or no goal can be reached.
///
/// The bot only knows the lanes its view shows — those leaving the fleet's
/// position and those leaving its own systems — so the path runs through own
/// systems only and ends at the first goal it touches. Breadth-first over
/// ascending ids: the same view always gives the same path.
pub(super) fn route(
    view: &WorldView,
    fleet: &FleetView,
    is_goal: impl Fn(&SystemId) -> bool,
    preferred: Option<&SystemId>,
) -> Option<Vec<SystemId>> {
    let origin = fleet.location.as_ref()?;
    let mut lanes: BTreeMap<&SystemId, &[SystemId]> = view
        .own_systems
        .iter()
        .map(|s| (&s.id, s.lane_neighbours.as_slice()))
        .collect();
    lanes.insert(origin, fleet.lane_neighbours.as_slice());

    // `came_from` doubles as the visited set; depth grows one layer at a time.
    let mut came_from: BTreeMap<&SystemId, &SystemId> = BTreeMap::new();
    let mut goals: Vec<(usize, &SystemId)> = Vec::new();
    let mut layer: Vec<&SystemId> = vec![origin];
    let mut depth = 0usize;
    while !layer.is_empty() {
        depth += 1;
        let mut next: BTreeSet<&SystemId> = BTreeSet::new();
        for from in layer {
            for to in lanes.get(from).copied().unwrap_or_default() {
                if to == origin || came_from.contains_key(to) {
                    continue;
                }
                came_from.insert(to, from);
                if is_goal(to) {
                    // A destination, never a waypoint.
                    goals.push((depth, to));
                } else if lanes.contains_key(to) {
                    next.insert(to);
                }
            }
        }
        layer = next.into_iter().collect();
    }
    let goal = preferred
        .filter(|held| goals.iter().any(|(_, goal)| goal == held))
        .or_else(|| goals.iter().min().map(|(_, goal)| *goal))?;
    let mut path = vec![goal.clone()];
    let mut at = goal;
    while let Some(previous) = came_from.get(at) {
        if *previous == origin {
            break;
        }
        path.push((*previous).clone());
        at = previous;
    }
    path.reverse();
    Some(path)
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
pub(super) fn first_free_slot(view: &WorldView) -> Option<(PlanetId, i32)> {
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
/// colonisable neutral. Returns the action and the system it settles.
pub(super) fn choose_colonise(
    view: &WorldView,
    committed: Option<&SystemId>,
) -> Option<(Action, SystemId)> {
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
    Some((
        Action::Colonize {
            planet: planet.clone(),
            via_fleet: via_fleet.clone(),
        },
        neutral.system_id.clone(),
    ))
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
