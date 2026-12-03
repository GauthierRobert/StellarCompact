//! The peaceful scripted bot: develop, expand, research, make peace, never fight.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use stellar_engine::action::{Action, AgentResponse};
use stellar_engine::compat::is_blank;
use stellar_engine::state::{
    BuildingType, FactionId, MarketSide, PhysicalResource, PlanetId, ResourceBundle, RouteKind,
    SystemId, TechId, TreatyStatus, TreatyType,
};

use crate::view::{FleetView, RulesView, WorldView};

use super::aggressive::choose_campaign;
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
    /// The foreign factions one of whose systems this bot has surveyed
    /// (`Explore`, the first contact), with the tick it ordered that.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub surveyed: BTreeMap<FactionId, i64>,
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
            surveyed: BTreeMap::new(),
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
/// With a price list in the view (`rules`) the bot also works the newer
/// mechanics, never ordering what it cannot pay for:
///
/// * **Costs** — a colony, a building, a hull, a tech are ordered only when
///   the price list says they are unlocked and affordable (one tick's orders
///   are budgeted together).
/// * **Market Hub / Terraformer** — one Market Hub once it is unlocked; one
///   Terraformer on a planet the biome ladder can improve, then a `Terraform`
///   step whenever it is ready.
/// * **Routes** — a route of the largest affordable volume between two of its
///   own systems (or one of its own and a trade partner's) joined by a lane,
///   carrying its thinnest resource, while it has a free route slot.
/// * **Trade** — a Trade Pact proposed to every Non-Aggression partner; a
///   directed offer of its richest stockpile for its thinnest every
///   [`TRADE_CADENCE`](Self::TRADE_CADENCE) ticks while they are badly out of
///   balance; fair incoming offers accepted, the rest declined; an offer it
///   can no longer honour withdrawn. With a market hub in reach it keeps one
///   limit order on the lowest-id hub's book.
/// * **Defence** — at war it researches the warship doctrine, keeps up to
///   [`HOME_GUARD`](Self::HOME_GUARD) warships in its yards and asks every
///   enemy for a ceasefire.
///
/// * **Victory** — it reads both ways to win from the price list and the
///   running holds from the view. While a rival is on course to win it
///   embargoes that rival (no trade, no aid, no new pact or route with it);
///   against an Influence lead it researches
///   [`PRESTIGE_TECH`](Self::PRESTIGE_TECH) and raises Monuments (up to one
///   per owned system) to take the lead itself; against a territorial hold
///   on its border, or when it is itself on course to win, it arms as if at
///   war; on course to win it also fortifies, a Defence Platform on every
///   system of its own. Whenever Influence can win the match it keeps one
///   Monument per three owned systems.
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
    let mut queue: Vec<TechId> = ScriptedSovereign::DEFAULT_RESEARCH_QUEUE
        .iter()
        .map(|id| TechId::new(*id))
        .collect();
    queue.insert(1, TechId::new(ScriptedSovereign::TERRAFORM_TECH));
    queue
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
    /// The tech researched after the default queue's first entry, so the
    /// Terraformer becomes available.
    pub const TERRAFORM_TECH: &'static str = "terraformingI";
    /// The doctrine researched first once someone is at war with the bot.
    pub const DEFENCE_TECH: &'static str = "corvetteDoctrine";
    /// The warship the bot defends itself with.
    pub const DEFENCE_SPEC: &'static str = "corvette";
    /// Warships (ships in fleets able to capture, plus hulls in the yards) the
    /// bot keeps while at war, before the one per owned system.
    pub const HOME_GUARD: usize = 2;
    /// The most warships the bot keeps, however many systems it owns (it
    /// keeps [`HOME_GUARD`](Self::HOME_GUARD) plus one per owned system).
    pub const HOME_GUARD_CAP: usize = 12;
    /// The tech that unlocks the Monument, researched first while a rival
    /// leads on Influence.
    pub const PRESTIGE_TECH: &'static str = "monumentalWorks";
    /// Producers (Mine, Solar Array, Farm) per owned system the bot builds
    /// before the buildings that do not feed its economy.
    pub const PRODUCERS_PER_SYSTEM: i32 = 3;
    /// Ticks after meeting a neighbour that still has no pact with the bot
    /// before the bot arms against it (two proposal rounds).
    pub const WARY_AFTER: i64 = 40;
    /// Ticks between treaty proposals (so a refused one is not asked every tick).
    pub const PROPOSAL_CADENCE: i64 = 20;
    /// Ticks between directed trade proposals and between market orders.
    pub const TRADE_CADENCE: i64 = 6;
    /// Units offered in one directed trade or one market order.
    pub const TRADE_LOT: f64 = 30.0;
    /// A stockpile the bot will not trade or spend itself below.
    pub const TRADE_RESERVE: f64 = 60.0;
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
    fn choose_development(&self, view: &WorldView, budget: &mut Budget) -> Option<Action> {
        // With a price list: the economy first. Until every system has its
        // [`PRODUCERS_PER_SYSTEM`](Self::PRODUCERS_PER_SYSTEM) producers, only
        // what cannot wait goes ahead of them — fortifying a lead, the yard,
        // the first lab, and a Monument while a rival leads on Influence.
        let growing = view.rules.is_some() && {
            let producers: i32 = view
                .own_systems
                .iter()
                .map(|s| {
                    s.count_of(BuildingType::Mine)
                        + s.count_of(BuildingType::SolarArray)
                        + s.count_of(BuildingType::Farm)
                })
                .sum();
            let systems = i32::try_from(view.own_systems.len()).unwrap_or(i32::MAX);
            producers < Self::PRODUCERS_PER_SYSTEM.saturating_mul(systems)
        };
        let contested = victory_threat(view).is_some_and(|threat| threat.prestige);
        let build = choose_platform(view)
            .or_else(|| {
                (!growing || contested)
                    .then(|| choose_monument(view))
                    .flatten()
            })
            .or_else(|| self.choose_shipyard(view))
            .or_else(|| choose_first_lab(view))
            .or_else(|| growing.then(|| self.choose_build(view)).flatten())
            .or_else(|| choose_special_building(view))
            .or_else(|| self.choose_build(view))?;
        let Action::Build { building_type, .. } = &build else {
            return Some(build);
        };
        budget
            .pay(view, |rules| {
                rules.buildings.get(building_type.name()).copied()
            })
            .then_some(build)
    }

    /// The expansion desk. Returns the action, its phase and the system it
    /// heads for.
    fn choose_expansion(
        &self,
        view: &WorldView,
        target: Option<&SystemId>,
        budget: &mut Budget,
    ) -> Option<(Action, Phase, Option<SystemId>)> {
        if let Some((action, system)) = choose_colonise(view, target) {
            // Parked at a world it cannot pay for yet: wait there, and save
            // for it — the colony comes before anything else the stockpile
            // could buy this tick (a Mine at 30 Minerals would otherwise keep
            // a 60-Mineral colony out of reach for good).
            if budget.pay(view, |rules| Some(rules.colony_cost)) {
                return Some((action, Phase::Colonise, Some(system)));
            }
            if let Some(rules) = view.rules.as_ref() {
                budget.reserve(rules.colony_cost);
            }
            return None;
        }
        if let Some((action, system)) = self.choose_set_out(view, target) {
            return Some((action, Phase::Scout, Some(system)));
        }
        if let Some(action) = self.choose_construct_colony_ship(view, budget) {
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
        set_out(view, committed, self.energy_floor)
    }

    /// The research desk: the next tech of the queue, one at a time.
    fn choose_research(&self, view: &WorldView, budget: &mut Budget) -> Option<Action> {
        let me = &view.self_view;
        if me.stockpiles.tech < self.research_floor || !me.tech_researching.is_empty() {
            return None;
        }
        let defence = TechId::new(Self::DEFENCE_TECH);
        let prestige = TechId::new(Self::PRESTIGE_TECH);
        let threat = victory_threat(view);
        let urgent = if self.wary(view) {
            Some(&defence)
        } else if threat.is_some_and(|threat| threat.prestige) {
            Some(&prestige)
        } else {
            None
        };
        // Its queue first; with a price list, then whatever else can be
        // researched, cheapest first (ties by id).
        let mut further: Vec<(&TechId, f64)> = view
            .rules
            .iter()
            .flat_map(|rules| rules.research.iter().map(|(tech, cost)| (tech, *cost)))
            .collect();
        further.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(b.0)));
        let tech = urgent
            .into_iter()
            .chain(self.research_queue.iter())
            .chain(further.into_iter().map(|(tech, _)| tech))
            .find(|tech| {
                !me.tech_known.contains(tech)
                    && view
                        .rules
                        .as_ref()
                        .is_none_or(|rules| rules.research.contains_key(*tech))
            })?;
        budget
            .pay(view, |rules| {
                rules
                    .research
                    .get(tech)
                    .map(|cost| ResourceBundle::new(0.0, 0.0, 0.0, *cost, 0.0))
            })
            .then(|| Action::Research {
                tech_id: tech.clone(),
            })
    }

    /// The diplomacy desk's one-shot actions: accept peaceful proposals, propose
    /// Non-Aggression to every foreign neighbour without one.
    fn choose_diplomacy(&self, view: &WorldView) -> Vec<Action> {
        let leader = victory_threat(view);
        let mut actions: Vec<Action> = view
            .treaties
            .iter()
            .filter(|t| {
                // Peace with anyone; commerce and common cause not with a
                // rival that is on course to win (the proposal lapses).
                let from_leader = t
                    .parties
                    .first()
                    .is_some_and(|p| leader.is_some_and(|threat| threat.names(p)));
                t.status == TreatyStatus::Proposed
                    && t.parties.first() != Some(&self.faction_id)
                    && !(from_leader
                        && matches!(t.treaty_type, TreatyType::TradePact | TreatyType::Alliance))
                    && (matches!(
                        t.treaty_type,
                        TreatyType::NonAggression | TreatyType::TradePact | TreatyType::Ceasefire
                    ) || (t.treaty_type == TreatyType::Alliance
                        && view.rules.is_some()
                        && t.parties.first().is_some_and(|proposer| {
                            trade_partner(view, proposer) && !view.at_war_with.contains(proposer)
                        })))
            })
            .map(|t| Action::AcceptTreaty {
                treaty_id: t.id.clone(),
            })
            .collect();
        // With the full rules a refused proposal is asked again only every
        // `PROPOSAL_CADENCE` ticks (a refusal leaves nothing in the view).
        let proposal_tick = view.rules.is_none() || view.tick % Self::PROPOSAL_CADENCE == 0;
        for other in foreign_neighbours(view) {
            let has_pact = view.treaties.iter().any(|t| {
                t.treaty_type == TreatyType::NonAggression
                    && matches!(t.status, TreatyStatus::Proposed | TreatyStatus::Active)
                    && t.parties.contains(other)
            });
            if !has_pact && !view.at_war_with.contains(other) && proposal_tick {
                actions.push(Action::ProposeTreaty {
                    to: other.clone(),
                    treaty_type: TreatyType::NonAggression,
                    terms: BTreeMap::new(),
                    duration: None,
                });
            }
        }
        if view.rules.is_none() || !proposal_tick {
            return actions;
        }
        // Peace first, then commerce: a Trade Pact with every Non-Aggression
        // partner, a Ceasefire asked of every enemy.
        let with = |kind: TreatyType, other: &FactionId, live: bool| {
            view.treaties.iter().any(|t| {
                t.treaty_type == kind
                    && t.parties.contains(other)
                    && (t.status == TreatyStatus::Active
                        || (!live && t.status == TreatyStatus::Proposed))
            })
        };
        let threat = victory_threat(view);
        let partners: BTreeSet<&FactionId> = view
            .treaties
            .iter()
            .filter(|t| t.status == TreatyStatus::Active)
            .flat_map(|t| t.parties.iter())
            .filter(|party| **party != self.faction_id)
            // Every pact is Influence for both sides: none for a rival that
            // is on course to win.
            .filter(|party| !threat.is_some_and(|threat| threat.names(party)))
            .collect();
        for other in partners {
            if with(TreatyType::NonAggression, other, true)
                && !with(TreatyType::TradePact, other, false)
                && !view.at_war_with.contains(other)
            {
                actions.push(Action::ProposeTreaty {
                    to: other.clone(),
                    treaty_type: TreatyType::TradePact,
                    terms: BTreeMap::new(),
                    duration: None,
                });
            }
        }
        // At war, commerce becomes a common cause: an Alliance asked of every
        // Trade Pact partner.
        if !view.at_war_with.is_empty() {
            let allies: Vec<&FactionId> = foreign_parties(view, &self.faction_id)
                .into_iter()
                .filter(|other| {
                    with(TreatyType::TradePact, other, true)
                        && !with(TreatyType::Alliance, other, false)
                        && !view.at_war_with.contains(*other)
                        && !threat.is_some_and(|threat| threat.names(other))
                })
                .collect();
            for other in allies {
                actions.push(Action::ProposeTreaty {
                    to: other.clone(),
                    treaty_type: TreatyType::Alliance,
                    terms: BTreeMap::new(),
                    duration: None,
                });
            }
        }
        for enemy in &view.at_war_with {
            if !with(TreatyType::Ceasefire, enemy, false) {
                actions.push(Action::ProposeTreaty {
                    to: enemy.clone(),
                    treaty_type: TreatyType::Ceasefire,
                    terms: BTreeMap::new(),
                    duration: None,
                });
            }
        }
        actions
    }

    fn choose_shipyard(&self, view: &WorldView) -> Option<Action> {
        // Arming does not wait for the ship economy: the yard comes first.
        if view.self_view.stockpiles.minerals < self.ship_economy_mineral_threshold
            && !self.wary(view)
        {
            return None;
        }
        if view.own_systems.iter().any(|s| s.has_shipyard) {
            return None;
        }
        slot_for(view, BuildingType::Shipyard).map(|(planet, slot)| Action::Build {
            planet,
            slot,
            building_type: BuildingType::Shipyard,
        })
    }

    fn choose_build(&self, view: &WorldView) -> Option<Action> {
        let stockpiles = &view.self_view.stockpiles;
        // Under the build floor it only builds, with a price list to check the
        // cost against, the producer of a supply that is running out (an
        // empty Energy stockpile halves production and starves the fleets).
        let starving = view.rules.is_some()
            && (stockpiles.energy <= self.energy_floor || stockpiles.food <= self.food_floor);
        if stockpiles.minerals < self.min_minerals_to_build && !starving {
            return None;
        }
        // Under a pressure floor: fix that first. Otherwise shore up whichever
        // of the three physical stockpiles is thinnest, so that upkeep on the
        // buildings it keeps adding cannot quietly drain one of them to zero
        // (an empty Energy or Food stockpile starves its fleets). Ties go to the
        // Mine, then the Farm.
        balanced_build(view, self.energy_floor, self.food_floor)
    }

    /// Orders a colony ship — only when the bot has no fleet left to expand
    /// with.
    fn choose_construct_colony_ship(
        &self,
        view: &WorldView,
        budget: &mut Budget,
    ) -> Option<Action> {
        if !view.own_fleets.is_empty() || !view.ship_builds.is_empty() {
            return None;
        }
        if view.self_view.stockpiles.minerals < self.ship_economy_mineral_threshold {
            return None;
        }
        order_hull(view, &self.colony_ship_spec, budget)
    }

    /// The defence desk: at war, keep [`HOME_GUARD`](Self::HOME_GUARD) warships.
    fn choose_defence(&self, view: &WorldView, budget: &mut Budget) -> Option<Action> {
        view.rules.as_ref()?;
        if !self.wary(view) {
            return None;
        }
        let afloat: i32 = view
            .own_fleets
            .iter()
            .filter(|f| f.can_capture)
            .map(|f| f.total_ships)
            .sum();
        let queued = view
            .ship_builds
            .iter()
            .filter(|b| b.ship_spec == Self::DEFENCE_SPEC)
            .count();
        let wanted = (Self::HOME_GUARD + view.own_systems.len()).min(Self::HOME_GUARD_CAP);
        if usize::try_from(afloat).unwrap_or(0) + queued >= wanted {
            return None;
        }
        order_hull(view, Self::DEFENCE_SPEC, budget)
    }

    /// True iff the bot should arm: it is [`alarmed`], or — with the full
    /// rules — a neighbour it met at least
    /// [`WARY_AFTER`](Self::WARY_AFTER) ticks ago still has no treaty with it
    /// that forbids hostility (its proposals were turned down: armed
    /// neutrality until that neighbour signs).
    fn wary(&self, view: &WorldView) -> bool {
        if alarmed(view) {
            return true;
        }
        if view.rules.is_none() {
            return false;
        }
        foreign_neighbours(view).into_iter().any(|other| {
            let met = self.plan.contacted.get(other).copied().unwrap_or(view.tick);
            view.tick.saturating_sub(met) >= Self::WARY_AFTER
                && !view.treaties.iter().any(|t| {
                    t.status == TreatyStatus::Active
                        && t.treaty_type.forbids_hostility()
                        && t.parties.contains(other)
                })
        })
    }

    /// The war desk: at war, the home guard strikes back. For the lowest-id
    /// enemy with a revealed system: assault what a guard fleet outguns,
    /// advance on it, or fall back to the yard (the aggressor's campaign
    /// rules). It never starts a war.
    fn choose_counterattack(view: &WorldView) -> Option<Action> {
        let rules = view.rules.as_ref()?;
        let enemy = view
            .neighbours
            .iter()
            .filter_map(|n| n.owner.as_ref())
            .filter(|owner| view.at_war_with.contains(owner))
            .min()?;
        choose_campaign(view, enemy, rules.system_defense_per_pop)
    }

    /// The trade desk: answer offers, keep one offer and one order going.
    fn choose_trade(&self, view: &WorldView, budget: &mut Budget) -> Vec<Action> {
        let Some(rules) = view.rules.as_ref() else {
            return Vec::new();
        };
        let me = &self.faction_id;
        let mut actions = Vec::new();
        // A rival on course to win gets nothing from this bot.
        let threat = victory_threat(view);
        let embargoed = |other: &FactionId| threat.is_some_and(|threat| threat.names(other));
        // Incoming: accept what is fair and affordable, decline the rest.
        for offer in view.trade_offers.iter().filter(|o| o.to == *me) {
            let left = budget.left.minus(offer.receive);
            let keeps_reserve = budget.left.can_afford(offer.receive)
                && physical(offer.receive)
                    .iter()
                    .zip(physical(left))
                    .all(|(paid, after)| *paid <= 0.0 || after >= Self::TRADE_RESERVE);
            let fair = total(offer.give) >= 0.9 * total(offer.receive)
                && offer.give.influence >= 0.0
                && offer.receive.influence <= 0.0;
            if keeps_reserve
                && fair
                && !view.at_war_with.contains(&offer.from)
                && !embargoed(&offer.from)
            {
                budget.left = left;
                actions.push(Action::AcceptTrade {
                    offer_id: offer.id.clone(),
                });
            } else {
                actions.push(Action::DeclineTrade {
                    offer_id: offer.id.clone(),
                });
            }
        }
        // Outgoing: withdraw what it can no longer deliver, and anything
        // offered to a faction that has since become an enemy.
        let mut open = 0usize;
        for offer in view.trade_offers.iter().filter(|o| o.from == *me) {
            if budget.left.can_afford(offer.give)
                && !view.at_war_with.contains(&offer.to)
                && !embargoed(&offer.to)
            {
                open += 1;
            } else {
                actions.push(Action::WithdrawTrade {
                    offer_id: offer.id.clone(),
                });
            }
        }
        if view.tick % Self::TRADE_CADENCE != 0 {
            return actions;
        }
        let (rich, rich_amount) = richest(budget.left);
        let (poor, poor_amount) = poorest(budget.left);
        let lopsided = rich_amount >= 3.0 * poor_amount.max(1.0)
            && rich_amount >= Self::TRADE_LOT + 2.0 * Self::TRADE_RESERVE;
        if !lopsided {
            return actions;
        }
        // One directed offer at a time, to the lowest-id partner at peace.
        let partner = view
            .treaties
            .iter()
            .filter(|t| t.status == TreatyStatus::Active)
            .flat_map(|t| t.parties.iter())
            .filter(|party| *party != me && !view.at_war_with.contains(party) && !embargoed(party))
            .min();
        if let Some(partner) = partner
            && open == 0
            && rules.offer_slots_free > 0
        {
            actions.push(Action::ProposeTrade {
                to: partner.clone(),
                give: bundle_of(rich, Self::TRADE_LOT),
                receive: bundle_of(poor, Self::TRADE_LOT),
                expires_in: None,
            });
        }
        // One order on the lowest-id hub in reach: sell the glut for the
        // market currency, or buy the shortage with it.
        if let Some(hub) = view.trade_hubs.iter().min()
            && view.orders.is_empty()
            && rules.order_slots_free > 0
        {
            let currency = rules.market_currency;
            let (side, resource) = if rich == currency {
                (MarketSide::Buy, poor)
            } else {
                (MarketSide::Sell, rich)
            };
            let backing = match side {
                MarketSide::Buy => bundle_of(currency, Self::TRADE_LOT),
                MarketSide::Sell => bundle_of(resource, Self::TRADE_LOT),
            };
            if resource != currency && budget.spend(backing) {
                actions.push(Action::PlaceOrder {
                    hub: hub.clone(),
                    side,
                    resource,
                    quantity: Self::TRADE_LOT,
                    price: 1.0,
                    expires_in: None,
                });
            }
        }
        actions
    }

    /// The logistics desk: one new route while a slot is free.
    fn choose_route(&self, view: &WorldView, budget: &mut Budget) -> Option<Action> {
        let rules = view.rules.as_ref()?;
        if rules.route_slots_free <= 0 {
            return None;
        }
        // A route into a partner's system pays that partner: not one who is
        // on course to win.
        let threat = victory_threat(view);
        let partners: BTreeSet<&FactionId> = view
            .treaties
            .iter()
            .filter(|t| {
                t.status == TreatyStatus::Active
                    && matches!(t.treaty_type, TreatyType::TradePact | TreatyType::Alliance)
            })
            .flat_map(|t| t.parties.iter())
            .filter(|party| !threat.is_some_and(|threat| threat.names(party)))
            .collect();
        let serviceable = |system: &SystemId| {
            view.own_systems.iter().any(|s| s.id == *system)
                || view.neighbours.iter().any(|n| {
                    n.system_id == *system && n.owner.as_ref().is_some_and(|o| partners.contains(o))
                })
        };
        let linked = |a: &SystemId, b: &SystemId| {
            view.routes.iter().any(|r| {
                (r.system_a == *a && r.system_b == *b) || (r.system_a == *b && r.system_b == *a)
            })
        };
        let mut systems: Vec<_> = view.own_systems.iter().collect();
        systems.sort_by(|a, b| a.id.cmp(&b.id));
        let (a, b) = systems.into_iter().find_map(|system| {
            system
                .lane_neighbours
                .iter()
                .find(|other| serviceable(other) && !linked(&system.id, other))
                .map(|other| (system.id.clone(), other.clone()))
        })?;
        // The largest whole volume the budget covers, keeping a reserve.
        let per_volume = rules.route_setup_cost_per_volume;
        let mut volume = rules.route_max_volume.floor();
        while volume >= 1.0 {
            let cost = per_volume.scale(volume);
            let after = budget.left.minus(cost);
            if budget.left.can_afford(cost)
                && after.minerals >= Self::TRADE_RESERVE
                && after.energy >= Self::TRADE_RESERVE
            {
                budget.left = after;
                let (poor, _) = poorest(budget.left);
                return Some(Action::EstablishRoute {
                    system_a: a,
                    system_b: b,
                    kind: RouteKind::Commercial,
                    resources: vec![poor],
                    volume,
                });
            }
            volume -= 1.0;
        }
        None
    }
}

impl Sovereign for ScriptedSovereign {
    fn faction_id(&self) -> &FactionId {
        &self.faction_id
    }

    fn decide(&mut self, view: &WorldView) -> AgentResponse {
        let tick = view.tick;
        let target = self.reconcile(view);
        // One tick's orders share one budget, most urgent first.
        let mut budget = Budget::of(view);
        let defence = self.choose_defence(view, &mut budget);
        let expansion = self.choose_expansion(view, target.as_ref(), &mut budget);
        let development = self.choose_development(view, &mut budget);
        let research = self.choose_research(view, &mut budget);
        let terraform = choose_terraform(view, &mut budget);
        let trade = self.choose_trade(view, &mut budget);
        let route = self.choose_route(view, &mut budget);
        let aid = choose_aid(view, &self.faction_id, &mut budget);

        let mut wanted = Vec::new();
        wanted.extend(development);
        wanted.extend(expansion.as_ref().map(|(action, _, _)| action.clone()));
        wanted.extend(research);
        wanted.extend(self.choose_diplomacy(view));
        wanted.extend(route);
        let contact = choose_contact(view, &self.plan.surveyed);
        wanted.extend(contact.as_ref().map(|(action, _)| action.clone()));
        let mut actions = self.plan.retries.admit(tick, wanted);
        // Checked against the price list and conditioned on the view, so a
        // repeat is a new order, not a nag: these bypass the backoff.
        actions.extend(defence);
        actions.extend(Self::choose_counterattack(view));
        actions.extend(terraform);
        actions.extend(trade);
        actions.extend(aid);
        if let Some((action, owner)) = contact
            && actions.contains(&action)
        {
            self.plan.surveyed.insert(owner, tick);
        }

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

/// A rival on course to win: the holders of the running victory hold (public,
/// `victoryHolds`) that is closest to its end and that this bot has no part
/// in.
#[derive(Debug, Clone, Copy)]
pub(super) struct Threat<'a> {
    /// The factions holding it, ascending.
    pub(super) holders: &'a [FactionId],
    /// True iff the hold is about Influence (the prestige condition or the
    /// Influence lead) rather than territory.
    pub(super) prestige: bool,
}

impl Threat<'_> {
    /// True iff `faction` is one of the holders.
    pub(super) fn names(&self, faction: &FactionId) -> bool {
        self.holders.contains(faction)
    }
}

/// The condition name of the Influence win.
const ECONOMIC: &str = "ECONOMIC";
/// The hold record of the Influence lead.
const INFLUENCE_TOP: &str = "INFLUENCE_TOP";

/// The most pressing [`Threat`] in the view: the hold with the fewest ticks
/// left (an unknown length counts as none left), then the lowest kind.
pub(super) fn victory_threat(view: &WorldView) -> Option<Threat<'_>> {
    let me = &view.self_view.id;
    view.victory_holds
        .iter()
        .filter(|hold| !hold.holders.is_empty() && !hold.holders.contains(me))
        .min_by_key(|hold| {
            let left = hold.required_ticks.map_or(0, |required| {
                required.saturating_sub(view.tick.saturating_sub(hold.since_tick))
            });
            (left, &hold.kind)
        })
        .map(|hold| Threat {
            holders: &hold.holders,
            prestige: hold.kind == INFLUENCE_TOP || hold.condition.as_deref() == Some(ECONOMIC),
        })
}

/// True iff the match can be won on Influence: the primary or the alternate
/// victory condition is the economic one.
pub(super) fn prestige_wins(rules: &RulesView) -> bool {
    rules.victory_condition == ECONOMIC
        || rules
            .victory_alternate
            .as_ref()
            .is_some_and(|alternate| alternate.condition == ECONOMIC)
}

/// What is left of the stockpiles after the orders already chosen this tick.
#[derive(Debug, Clone, Copy)]
pub(super) struct Budget {
    /// Unspent stockpiles.
    pub(super) left: ResourceBundle,
}

impl Budget {
    /// The whole stockpile of the view's faction.
    pub(super) const fn of(view: &WorldView) -> Self {
        Self {
            left: view.self_view.stockpiles,
        }
    }

    /// Sets `cost` aside if it is covered.
    pub(super) fn spend(&mut self, cost: ResourceBundle) -> bool {
        if self.left.can_afford(cost) {
            self.left = self.left.minus(cost);
            true
        } else {
            false
        }
    }

    /// Keeps `cost` out of reach of this tick's later orders without spending
    /// it: what is saved for an order the stockpile cannot cover yet. Each
    /// stockpile is floored at zero, so an order that needs none of a reserved
    /// resource still goes through.
    pub(super) fn reserve(&mut self, cost: ResourceBundle) {
        let left = self.left.minus(cost);
        self.left = ResourceBundle::new(
            left.energy.max(0.0),
            left.minerals.max(0.0),
            left.food.max(0.0),
            left.tech.max(0.0),
            left.influence.max(0.0),
        );
    }

    /// Pays what `price` quotes from the view's price list. Without a price
    /// list the bot cannot know the cost and orders blind (`true`); with one,
    /// an unlisted item is locked and an uncovered one unaffordable (`false`).
    pub(super) fn pay(
        &mut self,
        view: &WorldView,
        price: impl FnOnce(&RulesView) -> Option<ResourceBundle>,
    ) -> bool {
        view.rules
            .as_ref()
            .is_none_or(|rules| price(rules).is_some_and(|cost| self.spend(cost)))
    }
}

/// Orders one hull of `spec` at the lowest-id finished Shipyard with queue
/// room, if the price list (when there is one) allows and covers it.
pub(super) fn order_hull(view: &WorldView, spec: &str, budget: &mut Budget) -> Option<Action> {
    let queue_cap = view.rules.as_ref().map_or(usize::MAX, |r| {
        usize::try_from(r.ship_queue_per_system).unwrap_or(0)
    });
    let system = view
        .own_systems
        .iter()
        .filter(|s| s.has_active_shipyard)
        .filter(|s| view.ship_builds.iter().filter(|b| b.system == s.id).count() < queue_cap)
        .map(|s| &s.id)
        .min()?;
    if let Some(rules) = view.rules.as_ref() {
        // A hull that launches where no own fleet is parked needs a fleet slot.
        let joins = view
            .own_fleets
            .iter()
            .any(|f| f.is_idle() && f.location.as_ref() == Some(system));
        if !joins && rules.fleet_slots_free <= 0 {
            return None;
        }
    }
    budget
        .pay(view, |rules| rules.ships.get(spec).map(|ship| ship.cost))
        .then(|| Action::BuildFleet {
            system: system.clone(),
            ship_spec: spec.to_owned(),
        })
}

/// The four physical amounts of a bundle, in `PhysicalResource` order.
fn physical(bundle: ResourceBundle) -> [f64; 4] {
    [bundle.energy, bundle.minerals, bundle.food, bundle.tech]
}

fn total(bundle: ResourceBundle) -> f64 {
    physical(bundle).iter().sum()
}

/// `amount` of one physical resource.
fn bundle_of(resource: PhysicalResource, amount: f64) -> ResourceBundle {
    match resource {
        PhysicalResource::Energy => ResourceBundle::new(amount, 0.0, 0.0, 0.0, 0.0),
        PhysicalResource::Minerals => ResourceBundle::new(0.0, amount, 0.0, 0.0, 0.0),
        PhysicalResource::Food => ResourceBundle::new(0.0, 0.0, amount, 0.0, 0.0),
        PhysicalResource::Tech => ResourceBundle::new(0.0, 0.0, 0.0, amount, 0.0),
    }
}

/// The three bulk stockpiles (Tech is spent on research, not traded).
fn bulk(bundle: ResourceBundle) -> [(PhysicalResource, f64); 3] {
    [
        (PhysicalResource::Energy, bundle.energy),
        (PhysicalResource::Minerals, bundle.minerals),
        (PhysicalResource::Food, bundle.food),
    ]
}

/// The fullest bulk stockpile (first in Energy, Minerals, Food order on a tie).
fn richest(bundle: ResourceBundle) -> (PhysicalResource, f64) {
    bulk(bundle)
        .into_iter()
        .reduce(|best, next| if next.1 > best.1 { next } else { best })
        .unwrap_or((PhysicalResource::Energy, 0.0))
}

/// The thinnest bulk stockpile (first in Energy, Minerals, Food order on a tie).
fn poorest(bundle: ResourceBundle) -> (PhysicalResource, f64) {
    bulk(bundle)
        .into_iter()
        .reduce(|best, next| if next.1 < best.1 { next } else { best })
        .unwrap_or((PhysicalResource::Energy, 0.0))
}

/// A Research Lab while the bot has too few; else a Market Hub once it is
/// unlocked and the bot has none; else a Terraformer
/// on the lowest-id planet the biome ladder can improve, while it has none.
/// Only with a price list (which says what is unlocked).
pub(super) fn choose_special_building(view: &WorldView) -> Option<Action> {
    let rules = view.rules.as_ref()?;
    let unlocked = |kind: BuildingType| rules.buildings.contains_key(kind.name());
    let have =
        |kind: BuildingType| -> i32 { view.own_systems.iter().map(|s| s.count_of(kind)).sum() };
    let systems = i32::try_from(view.own_systems.len()).unwrap_or(i32::MAX);
    // Research needs Tech income: one lab, then one more per three systems.
    let labs_wanted = 1 + systems / 3;
    let wanted =
        if unlocked(BuildingType::ResearchLab) && have(BuildingType::ResearchLab) < labs_wanted {
            Some(BuildingType::ResearchLab)
        } else if unlocked(BuildingType::MarketHub) && have(BuildingType::MarketHub) == 0 {
            Some(BuildingType::MarketHub)
        } else {
            None
        };
    if let Some(building_type) = wanted
        && let Some((planet, slot)) = slot_for(view, building_type)
    {
        return Some(Action::Build {
            planet,
            slot,
            building_type,
        });
    }
    let planets = || view.own_systems.iter().flat_map(|s| s.owned_planets.iter());
    if unlocked(BuildingType::Terraformer) && !planets().any(|p| p.has_terraformer) {
        return planets()
            .filter(|p| p.terraforms_to.is_some() && p.has_free_slot())
            .min_by(|a, b| a.id.cmp(&b.id))
            .map(|planet| Action::Build {
                planet: planet.id.clone(),
                slot: planet.first_free_slot,
                building_type: BuildingType::Terraformer,
            });
    }
    None
}

/// The first Research Lab: without one there is no Tech income to speak of.
/// Only with a price list that offers it.
fn choose_first_lab(view: &WorldView) -> Option<Action> {
    let rules = view.rules.as_ref()?;
    let kind = BuildingType::ResearchLab;
    if !rules.buildings.contains_key(kind.name())
        || view.own_systems.iter().any(|s| s.count_of(kind) > 0)
    {
        return None;
    }
    slot_for(view, kind).map(|(planet, slot)| Action::Build {
        planet,
        slot,
        building_type: kind,
    })
}

/// The prestige desk, when Influence can win the match: a Monument in the
/// first free slot, up to one per three owned systems — and up to one per
/// owned system while a rival holds an Influence lead, to take it. Only with
/// a price list that has the Monument unlocked.
pub(super) fn choose_monument(view: &WorldView) -> Option<Action> {
    let rules = view.rules.as_ref()?;
    if !prestige_wins(rules) {
        return None;
    }
    let contested = victory_threat(view).is_some_and(|threat| threat.prestige);
    let kind = BuildingType::Monument;
    if !rules.buildings.contains_key(kind.name()) {
        return None;
    }
    let have: usize = view
        .own_systems
        .iter()
        .map(|s| usize::try_from(s.count_of(kind)).unwrap_or(0))
        .sum();
    let wanted = if contested {
        view.own_systems.len()
    } else {
        view.own_systems.len() / 3
    };
    if have >= wanted {
        return None;
    }
    slot_for(view, kind).map(|(planet, slot)| Action::Build {
        planet,
        slot,
        building_type: kind,
    })
}

/// Fortifying a lead: while the bot itself is on course to win (and so is
/// what every rival wants to stop), a Defence Platform on the lowest-id own
/// system that has none and a free slot. Only with a price list that offers it.
fn choose_platform(view: &WorldView) -> Option<Action> {
    let rules = view.rules.as_ref()?;
    let kind = BuildingType::DefensePlatform;
    if !holds_the_lead(view) || !rules.buildings.contains_key(kind.name()) {
        return None;
    }
    let mut systems: Vec<_> = view
        .own_systems
        .iter()
        .filter(|s| s.count_of(kind) == 0)
        .collect();
    systems.sort_by(|a, b| a.id.cmp(&b.id));
    systems.into_iter().find_map(|system| {
        system
            .owned_planets
            .iter()
            .filter(|p| p.has_free_slot())
            .min_by(|a, b| a.id.cmp(&b.id))
            .map(|planet| Action::Build {
                planet: planet.id.clone(),
                slot: planet.first_free_slot,
                building_type: kind,
            })
    })
}

/// True iff the bot itself is on course to win (and so is everyone's target).
fn holds_the_lead(view: &WorldView) -> bool {
    view.rules.is_some()
        && view
            .victory_holds
            .iter()
            .any(|hold| hold.holders.contains(&view.self_view.id))
}

/// True iff the bot should arm: it is at war, or a rival it can see is
/// holding a territorial victory condition (a conqueror on its border).
fn alarmed(view: &WorldView) -> bool {
    !view.at_war_with.is_empty()
        || holds_the_lead(view)
        || (view.rules.is_some()
            && victory_threat(view).is_some_and(|threat| {
                !threat.prestige
                    && view
                        .neighbours
                        .iter()
                        .any(|n| n.owner.as_ref().is_some_and(|owner| threat.names(owner)))
            }))
}

/// One terraform step on the lowest-id planet that is ready for one.
fn choose_terraform(view: &WorldView, budget: &mut Budget) -> Option<Action> {
    let rules = view.rules.as_ref()?;
    let planet = view
        .own_systems
        .iter()
        .flat_map(|s| s.owned_planets.iter())
        .filter(|p| p.terraform_ready)
        .min_by(|a, b| a.id.cmp(&b.id))?;
    // A step is a luxury: never out of the reserve the fleets live on.
    let after = budget.left.minus(rules.terraform_step_cost);
    if after.energy < ScriptedSovereign::TRADE_RESERVE {
        return None;
    }
    budget
        .spend(rules.terraform_step_cost)
        .then(|| Action::Terraform {
            planet: planet.id.clone(),
        })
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
/// True iff the view shows an ACTIVE Trade Pact with `other`.
fn trade_partner(view: &WorldView, other: &FactionId) -> bool {
    view.treaties.iter().any(|t| {
        t.treaty_type == TreatyType::TradePact
            && t.status == TreatyStatus::Active
            && t.parties.contains(other)
    })
}

/// Every other party of an ACTIVE treaty in the view.
fn foreign_parties<'a>(view: &'a WorldView, me: &FactionId) -> BTreeSet<&'a FactionId> {
    view.treaties
        .iter()
        .filter(|t| t.status == TreatyStatus::Active)
        .flat_map(|t| t.parties.iter())
        .filter(|party| *party != me)
        .collect()
}

/// First contact: the lowest-id system of a faction not yet in `surveyed`
/// that lies one lane from an own system or fleet. Only with the full rules.
fn choose_contact(
    view: &WorldView,
    surveyed: &BTreeMap<FactionId, i64>,
) -> Option<(Action, FactionId)> {
    view.rules.as_ref()?;
    let in_reach: BTreeSet<&SystemId> = view
        .own_systems
        .iter()
        .flat_map(|s| s.lane_neighbours.iter())
        .chain(
            // A fleet under way is nowhere: only a parked one extends reach.
            view.own_fleets
                .iter()
                .filter(|f| !f.en_route)
                .flat_map(|f| f.lane_neighbours.iter()),
        )
        .collect();
    view.neighbours
        .iter()
        .filter(|n| !n.surveyed && in_reach.contains(&n.system_id))
        .filter_map(|n| Some((&n.system_id, n.owner.as_ref()?)))
        .filter(|(_, owner)| {
            // Asked again within the tick it gave the order, it gives it again.
            **owner != view.self_view.id && surveyed.get(*owner).is_none_or(|at| *at == view.tick)
        })
        .min()
        .map(|(target, owner)| {
            (
                Action::Explore {
                    target_system: target.clone(),
                },
                owner.clone(),
            )
        })
}

/// War aid: on a proposal tick, one trade lot of the fullest stockpile to
/// each ally, while the reserve allows it.
fn choose_aid(view: &WorldView, me: &FactionId, budget: &mut Budget) -> Vec<Action> {
    let mut actions = Vec::new();
    if view.rules.is_none() || view.tick % ScriptedSovereign::PROPOSAL_CADENCE != 0 {
        return actions;
    }
    let allies: BTreeSet<&FactionId> = view
        .treaties
        .iter()
        .filter(|t| t.treaty_type == TreatyType::Alliance && t.status == TreatyStatus::Active)
        .flat_map(|t| t.parties.iter())
        .filter(|party| *party != me)
        .filter(|party| !victory_threat(view).is_some_and(|threat| threat.names(party)))
        .collect();
    for ally in allies {
        let (rich, amount) = richest(budget.left);
        let lot = ScriptedSovereign::TRADE_LOT;
        if amount < lot + 3.0 * ScriptedSovereign::TRADE_RESERVE {
            break;
        }
        let gift = bundle_of(rich, lot);
        budget.left = budget.left.minus(gift);
        actions.push(Action::Tribute {
            to: ally.clone(),
            resources: gift,
        });
    }
    actions
}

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

/// Sends the lowest-id idle fleet that can reach a neutral system there (to
/// `committed` if reachable, else the nearest). Needs Energy above
/// `energy_floor`; nothing sets out while a fleet is under way. With a price
/// list, a fleet that cannot capture (a colony ship, scouts) goes before a
/// warfleet.
pub(super) fn set_out(
    view: &WorldView,
    committed: Option<&SystemId>,
    energy_floor: f64,
) -> Option<(Action, SystemId)> {
    set_out_with(view, committed, energy_floor, false)
}

/// [`set_out`]; with `settlers_only`, only a fleet that cannot capture sets
/// out, and only while none of those is under way (a warfleet on the move
/// does not hold the settlers back).
pub(super) fn set_out_with(
    view: &WorldView,
    committed: Option<&SystemId>,
    energy_floor: f64,
    settlers_only: bool,
) -> Option<(Action, SystemId)> {
    if view.self_view.stockpiles.energy <= energy_floor {
        return None;
    }
    let eligible = |f: &&crate::view::FleetView| !(settlers_only && f.can_capture);
    if view.own_fleets.iter().filter(eligible).any(|f| f.en_route) {
        return None;
    }
    let mut fleets: Vec<_> = view
        .own_fleets
        .iter()
        .filter(eligible)
        .filter(|f| f.is_idle())
        .collect();
    fleets.sort_by(|a, b| a.can_capture.cmp(&b.can_capture).then(a.id.cmp(&b.id)));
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

/// The economy building the stockpiles call for, where a planet can yield it:
/// a Solar Array under `energy_floor`, a Farm under `food_floor`, otherwise
/// the producer of the thinnest of Minerals, Food and Energy (ties in that
/// order) — falling back along that order when no free slot yields it.
pub(super) fn balanced_build(
    view: &WorldView,
    energy_floor: f64,
    food_floor: f64,
) -> Option<Action> {
    let stockpiles = &view.self_view.stockpiles;
    let mut by_need = [
        (stockpiles.minerals, BuildingType::Mine),
        (stockpiles.food, BuildingType::Farm),
        (stockpiles.energy, BuildingType::SolarArray),
    ];
    by_need.sort_by(|a, b| a.0.total_cmp(&b.0));
    let urgent = if stockpiles.energy <= energy_floor {
        Some(BuildingType::SolarArray)
    } else if stockpiles.food <= food_floor {
        Some(BuildingType::Farm)
    } else {
        None
    };
    urgent
        .into_iter()
        .chain(by_need.into_iter().map(|(_, kind)| kind))
        .find_map(|building_type| {
            slot_for(view, building_type).map(|(planet, slot)| Action::Build {
                planet,
                slot,
                building_type,
            })
        })
}

/// Where to put a `kind`: for a producer, the free slot on the planet whose
/// biome yields the most of what it produces (none if no planet with a free
/// slot yields any); otherwise, and without a price list, the first free slot.
pub(super) fn slot_for(view: &WorldView, kind: BuildingType) -> Option<(PlanetId, i32)> {
    let Some(rules) = view.rules.as_ref() else {
        return first_free_slot(view);
    };
    let output: fn(&ResourceBundle) -> f64 = match kind {
        BuildingType::Mine => |b| b.minerals,
        BuildingType::SolarArray => |b| b.energy,
        BuildingType::Farm => |b| b.food,
        BuildingType::ResearchLab => |b| b.tech,
        _ => return first_free_slot(view),
    };
    let mut systems: Vec<_> = view.own_systems.iter().collect();
    systems.sort_by(|a, b| a.id.cmp(&b.id));
    let mut best: Option<(f64, &crate::view::PlanetView)> = None;
    for system in systems {
        let mut planets: Vec<_> = system.owned_planets.iter().collect();
        planets.sort_by(|a, b| a.id.cmp(&b.id));
        for planet in planets.into_iter().filter(|p| p.has_free_slot()) {
            let yields = planet
                .biome
                .and_then(|biome| rules.biome_yields.get(biome.name()))
                .map_or(0.0, output);
            if yields > best.map_or(0.0, |(most, _)| most) {
                best = Some((yields, planet));
            }
        }
    }
    best.map(|(_, planet)| (planet.id.clone(), planet.first_free_slot))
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
