//! The war-making scripted bot.

use serde::{Deserialize, Serialize};

use std::collections::BTreeSet;
use stellar_engine::action::{
    Action, AgentResponse, AttackTarget, BlockadeTarget, EspionageOperation,
};

use stellar_engine::state::{
    BuildingType, FactionId, ResourceBundle, RouteStatus, SystemId, TechId, TreatyStatus,
    TreatyType,
};

use crate::view::{FleetView, WorldView};

use super::retry::RetryBook;
use super::scripted::{
    Budget, balanced_build, choose_colonise, choose_monument, order_hull, prestige_wins, route,
    set_out_with, slot_for, victory_threat,
};
use super::{RestoreError, Sovereign, SovereignConfigError};

/// A deterministic, model-free Sovereign that escalates to war, so combat,
/// capture, elimination and victory are exercised without a model.
///
/// Each tick it emits, in this order, every rung that applies (and `Hold` if
/// none does):
///
/// 1. **Build** — Minerals at or above the build floor: in the first free slot
///    (lowest-id system, lowest-id planet) a Shipyard once Minerals reach the
///    shipyard floor, else a Mine. A system that already has a Shipyard gets a
///    Mine instead.
/// 2. **Colonise** — a neutral system with an idle own fleet parked at it:
///    settle its lowest-id planet.
/// 3. **Research** the warship doctrine ([`WARSHIP_TECH`](Self::WARSHIP_TECH))
///    unless it is known or already in the lab.
/// 4. **Build warship** — the doctrine known, a finished Shipyard, and no fleet left:
///    a `corvette` at the lowest-id owned Shipyard system.
/// 5. **Declare war** — once — on its rival: the lowest-id faction it is already
///    at war with that still owns a revealed neighbour system, else the
///    lowest-id owner of a revealed neighbour system that is not behind an
///    ACTIVE Non-Aggression, Alliance or Ceasefire treaty with this bot.
/// 6. **Attack** — at war with the rival: assault its lowest-id revealed system
///    in range (the fleet parked at it or one lane hop away) with the lowest-id
///    idle fleet that has one in range, every tick.
/// 7. **Advance** — at war, nothing in range and no fleet under way: send the
///    lowest-id idle fleet, through own systems, to the nearest own system one
///    lane hop from one of the rival's revealed systems.
///
/// War is declared on one tick and the first attack follows on the next: the
/// validator checks against the pre-tick state, so an attack submitted alongside
/// the declaration could only be rejected.
///
/// With a price list in the view (`rules`) it plays the full game instead of
/// the legacy script above:
///
/// * it pays for what it orders (colony, building, hull) out of one budget,
///   and adds a Solar Array or Farm when Energy or Food run low, so its fleets
///   do not starve;
/// * it keeps building warships — up to
///   [`WARSHIPS_PER_SYSTEM`](Self::WARSHIPS_PER_SYSTEM) per owned system plus
///   [`WARSHIP_BASE`](Self::WARSHIP_BASE), and up to
///   [`WARSHIP_CAP`](Self::WARSHIP_CAP) while every system of its rival
///   outguns it — not just one;
/// * it only declares war once a fleet of its own can capture a system, and
///   sabre-rattles until then (a `DemandTribute` every
///   [`DEMAND_CADENCE`](Self::DEMAND_CADENCE) ticks);
/// * it assaults only with a fleet that can capture and outguns the target's
///   estimated defence, advances when it is strong enough for a target out of
///   range, and otherwise musters at its Shipyard, where new hulls join it;
///   enemy routes its fleets sight are blockaded, then raided — a route the
///   view shows under escort (`escorted`) is left alone until the escort is
///   gone, so no raid is ordered that could take nothing;
/// * it denies a leader: a faction holding a running victory hold (territory
///   or Influence, `victoryHolds`) that this bot has no part in becomes its
///   rival ahead of everyone else — it breaks a Non-Aggression pact or
///   Ceasefire with that faction once armed, declares war and campaigns
///   against it, and sabotages it every
///   [`SABOTAGE_CADENCE`](Self::SABOTAGE_CADENCE) ticks even while it cannot
///   reach it;
/// * it keeps settling neutral systems: at peace with whatever fleet is idle
///   (one that cannot capture first), at war with the fleets that cannot
///   capture only — its warfleets have other orders, and a conqueror that
///   stops growing stalls just short of the domination share;
/// * every [`SABOTAGE_CADENCE`](Self::SABOTAGE_CADENCE) ticks at war it runs a
///   sabotage operation it can pay for;
/// * it turns down its rival's treaty proposals, signs Non-Aggression with
///   everyone else (one war at a time), accepts a Ceasefire when it has no
///   fleet left that can capture, and — strong and without a rival — breaks
///   its oldest Non-Aggression pact to find one.
///
/// Rungs 1–5 and 7 are one-shot actions and go through a [`RetryBook`], the bot's only
/// memory: one that comes back unchanged (unaffordable, or a doctrine this
/// profile does not have) is retried with a backoff, not every tick. The attack
/// is the one sustained action and is never throttled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AggressiveScriptedSovereign {
    faction_id: FactionId,
    min_minerals_to_build: f64,
    min_minerals_for_shipyard: f64,
    #[serde(default)]
    retries: RetryBook,
}

impl AggressiveScriptedSovereign {
    /// The tech that unlocks [`WARSHIP_SPEC`](Self::WARSHIP_SPEC).
    pub const WARSHIP_TECH: &'static str = "corvetteDoctrine";

    /// Minerals the faction must hold before the bot queues any building.
    pub const DEFAULT_MIN_MINERALS_TO_BUILD: f64 = 50.0;
    /// Minerals at or above which the bot prefers a Shipyard over a Mine.
    pub const DEFAULT_MIN_MINERALS_FOR_SHIPYARD: f64 = 70.0;
    /// The line warship archetype this bot builds.
    pub const WARSHIP_SPEC: &'static str = "corvette";

    /// The techs researched after the doctrine when Influence can win the
    /// match: the way to the Monument.
    pub const PRESTIGE_PATH: &'static [&'static str] = &["marketNetworks", "monumentalWorks"];

    /// Warships kept regardless of size.
    pub const WARSHIP_BASE: i32 = 4;
    /// Further warships kept per owned system.
    pub const WARSHIPS_PER_SYSTEM: i32 = 2;
    /// The most ships the bot keeps under arms.
    pub const WARSHIP_CAP: i32 = 24;
    /// How far a fleet's strength must exceed a target's estimated defence
    /// before the bot assaults it.
    pub const ASSAULT_MARGIN: f64 = 1.2;
    /// Stockpile of Energy / Food under which the bot builds a producer first.
    pub const SUPPLY_FLOOR: f64 = 40.0;
    /// Minerals and Energy the bot keeps back when ordering warships.
    pub const WAR_CHEST_RESERVE: f64 = 30.0;
    /// Ticks between tribute demands on a rival it cannot attack yet.
    pub const DEMAND_CADENCE: i64 = 12;
    /// Ticks between sabotage operations while at war.
    pub const SABOTAGE_CADENCE: i64 = 20;
    /// Ships a fleet needs before the bot breaks a pact to start a new war.
    pub const BREAKOUT_SHIPS: i32 = 4;

    /// A bot for `faction_id` with the default thresholds.
    #[must_use]
    pub const fn new(faction_id: FactionId) -> Self {
        Self {
            faction_id,
            min_minerals_to_build: Self::DEFAULT_MIN_MINERALS_TO_BUILD,
            min_minerals_for_shipyard: Self::DEFAULT_MIN_MINERALS_FOR_SHIPYARD,
            retries: RetryBook::new(),
        }
    }

    /// A bot with explicit Minerals floors.
    ///
    /// # Errors
    /// If `min_minerals_to_build` is negative or NaN, or
    /// `min_minerals_for_shipyard` is below it or NaN.
    pub fn with_thresholds(
        faction_id: FactionId,
        min_minerals_to_build: f64,
        min_minerals_for_shipyard: f64,
    ) -> Result<Self, SovereignConfigError> {
        if min_minerals_to_build.is_nan() || min_minerals_to_build < 0.0 {
            return Err(SovereignConfigError(
                "AggressiveScriptedSovereign.minMineralsToBuild must be >= 0",
            ));
        }
        if min_minerals_for_shipyard.is_nan() || min_minerals_for_shipyard < min_minerals_to_build {
            return Err(SovereignConfigError(
                "AggressiveScriptedSovereign.minMineralsForShipyard must be >= minMineralsToBuild",
            ));
        }
        Ok(Self {
            faction_id,
            min_minerals_to_build,
            min_minerals_for_shipyard,
            retries: RetryBook::new(),
        })
    }

    fn choose_build(&self, view: &WorldView) -> Option<Action> {
        let minerals = view.self_view.stockpiles.minerals;
        if minerals < self.min_minerals_to_build {
            return None;
        }
        let stock = &view.self_view.stockpiles;
        let preferred = if view.rules.is_some() && stock.energy <= Self::SUPPLY_FLOOR {
            BuildingType::SolarArray
        } else if view.rules.is_some() && stock.food <= Self::SUPPLY_FLOOR {
            BuildingType::Farm
        } else if minerals >= self.min_minerals_for_shipyard {
            BuildingType::Shipyard
        } else {
            BuildingType::Mine
        };
        if view.rules.is_some() {
            // Full rules: put producers where the biome yields something, and
            // one Shipyard in all is enough.
            let has_yard = view.own_systems.iter().any(|s| s.has_shipyard);
            if preferred == BuildingType::Shipyard && !has_yard {
                return slot_for(view, preferred).map(|(planet, slot)| Action::Build {
                    planet,
                    slot,
                    building_type: preferred,
                });
            }
            return balanced_build(view, Self::SUPPLY_FLOOR, Self::SUPPLY_FLOOR);
        }
        let mut systems: Vec<_> = view.own_systems.iter().collect();
        systems.sort_by(|a, b| a.id.cmp(&b.id));
        for system in systems {
            // One Shipyard per system is enough: fall back to a Mine there.
            let building_type = if preferred == BuildingType::Shipyard && system.has_shipyard {
                BuildingType::Mine
            } else {
                preferred
            };
            let mut planets: Vec<_> = system.owned_planets.iter().collect();
            planets.sort_by(|a, b| a.id.cmp(&b.id));
            if let Some(planet) = planets.into_iter().find(|p| p.has_free_slot()) {
                return Some(Action::Build {
                    planet: planet.id.clone(),
                    slot: planet.first_free_slot,
                    building_type,
                });
            }
        }
        None
    }

    /// The faction to fight: with a price list, the lowest-id holder of a
    /// running victory hold (see [`victory_threat`]) that owns a revealed
    /// neighbour system and is an enemy already or not shielded by a binding
    /// peace; else the lowest-id current enemy that still owns a
    /// revealed neighbour system (one war at a time), else the lowest-id owner
    /// of a revealed neighbour system that is neither this bot nor shielded by a
    /// binding peace.
    fn choose_rival<'a>(&self, view: &'a WorldView) -> Option<&'a FactionId> {
        let owners = || {
            view.neighbours
                .iter()
                .filter_map(|n| n.owner.as_ref())
                .filter(|owner| **owner != self.faction_id)
        };
        // A faction on course to win comes first, whoever else it is fighting.
        if view.rules.is_some()
            && let Some(threat) = victory_threat(view)
            && let Some(leader) = owners()
                .filter(|owner| threat.names(owner))
                .filter(|owner| {
                    view.at_war_with.contains(owner) || !self.has_binding_peace(view, owner)
                })
                .min()
        {
            return Some(leader);
        }
        owners()
            .filter(|owner| view.at_war_with.contains(owner))
            .min()
            .or_else(|| {
                owners()
                    .filter(|owner| !self.has_binding_peace(view, owner))
                    .min()
            })
    }

    /// True iff an ACTIVE Non-Aggression, Alliance or Ceasefire treaty in the
    /// view names both this bot and `other`.
    fn has_binding_peace(&self, view: &WorldView, other: &FactionId) -> bool {
        view.treaties.iter().any(|t| {
            t.status == TreatyStatus::Active
                && matches!(
                    t.treaty_type,
                    TreatyType::NonAggression | TreatyType::Alliance | TreatyType::Ceasefire
                )
                && t.parties.contains(&self.faction_id)
                && t.parties.contains(other)
        })
    }
}

impl AggressiveScriptedSovereign {
    /// The full game, played against the view's price list.
    fn decide_priced(&mut self, view: &WorldView) -> AgentResponse {
        let Some(rules) = view.rules.as_ref() else {
            return AgentResponse::now(Vec::new(), vec![Action::hold()]);
        };
        let tick = view.tick;
        let rival = self.choose_rival(view);
        let at_war = rival.is_some_and(|rival| view.at_war_with.contains(rival));
        let armed = view.own_fleets.iter().any(|f| f.can_capture);
        let mut budget = Budget::of(view);

        // One-shot orders, conditioned on the view and paid for: no backoff.
        let mut actions = Vec::new();
        // Warships first: the war chest is what this bot is for.
        let doctrine = TechId::new(Self::WARSHIP_TECH);
        let ships: i32 = view.own_fleets.iter().map(|f| f.total_ships).sum();
        let queued = i32::try_from(view.ship_builds.len()).unwrap_or(i32::MAX);
        let systems = i32::try_from(view.own_systems.len()).unwrap_or(i32::MAX);
        // Outgunned by every system of the rival it can see: arm to the cap.
        let outgunned = rival.is_some_and(|rival| {
            let best = view
                .own_fleets
                .iter()
                .map(|f| f.strength)
                .max()
                .unwrap_or(0);
            !view
                .neighbours
                .iter()
                .filter(|n| n.owner.as_ref() == Some(rival))
                .any(|n| {
                    f64::from(best)
                        >= Self::ASSAULT_MARGIN
                            * f64::from(n.rough_strength)
                            * rules.system_defense_per_pop
                })
        });
        let wanted_ships = if outgunned {
            Self::WARSHIP_CAP
        } else {
            Self::WARSHIP_BASE
                .saturating_add(Self::WARSHIPS_PER_SYSTEM.saturating_mul(systems))
                .min(Self::WARSHIP_CAP)
        };
        if view.self_view.tech_known.contains(&doctrine)
            && ships.saturating_add(queued) < wanted_ships
        {
            let reserve = ResourceBundle::new(
                Self::WAR_CHEST_RESERVE,
                Self::WAR_CHEST_RESERVE,
                0.0,
                0.0,
                0.0,
            );
            let mut chest = Budget {
                left: budget.left.minus(reserve),
            };
            if let Some(order) = order_hull(view, Self::WARSHIP_SPEC, &mut chest) {
                budget.left = chest.left.plus(reserve);
                actions.push(order);
            }
        }
        if let Some((colonise, _)) = choose_colonise(view, None) {
            if budget.spend(rules.colony_cost) {
                actions.push(colonise);
            } else {
                // Parked at a world it cannot pay for yet: save for it.
                budget.reserve(rules.colony_cost);
            }
        } else if let Some((expedition, _)) = set_out_with(view, None, Self::SUPPLY_FLOOR, at_war) {
            // At peace it grows with whatever is idle; at war its warfleets
            // have other orders and only the settlers keep expanding.
            actions.push(expedition);
        }
        // One lab so the doctrine can be researched at all.
        let labs: i32 = view
            .own_systems
            .iter()
            .map(|s| s.count_of(BuildingType::ResearchLab))
            .sum();
        let lab = (labs == 0).then(|| {
            slot_for(view, BuildingType::ResearchLab).map(|(planet, slot)| Action::Build {
                planet,
                slot,
                building_type: BuildingType::ResearchLab,
            })
        });
        // At peace its wealth goes into prestige: a Monument per three systems
        // (the builder's rule), ahead of the economy.
        let monument = (!at_war).then(|| choose_monument(view)).flatten();
        if let Some(build) = lab
            .flatten()
            .or(monument)
            .or_else(|| self.choose_build(view))
            && let Action::Build { building_type, .. } = &build
            && rules
                .buildings
                .get(building_type.name())
                .is_some_and(|cost| budget.spend(*cost))
        {
            actions.push(build);
        }
        // The doctrine first; then, when Influence can win the match, the
        // two techs that lead to the Monument.
        let prestige_path = prestige_wins(rules)
            .then_some(Self::PRESTIGE_PATH)
            .unwrap_or_default();
        if view.self_view.tech_researching.is_empty()
            && let Some((tech, cost)) = std::iter::once(doctrine)
                .chain(prestige_path.iter().map(|id| TechId::new(*id)))
                .find_map(|tech| rules.research.get(&tech).map(|cost| (tech, *cost)))
            && budget.spend(ResourceBundle::new(0.0, 0.0, 0.0, cost, 0.0))
        {
            actions.push(Action::Research { tech_id: tech });
        }

        // Diplomacy: refuse the rival, sign with the rest, yield when disarmed.
        for treaty in view.treaties.iter().filter(|t| {
            t.status == TreatyStatus::Proposed && t.parties.first() != Some(&self.faction_id)
        }) {
            let from_rival = rival.is_some_and(|rival| treaty.parties.contains(rival));
            let accept = match treaty.treaty_type {
                TreatyType::Ceasefire => !armed,
                TreatyType::NonAggression => !from_rival,
                _ => false,
            };
            actions.push(if accept {
                Action::AcceptTreaty {
                    treaty_id: treaty.id.clone(),
                }
            } else {
                Action::DeclineTreaty {
                    treaty_id: treaty.id.clone(),
                }
            });
        }
        // Offers are not this bot's business: it turns them down.
        for offer in view.trade_offers.iter().filter(|o| o.to == self.faction_id) {
            actions.push(Action::DeclineTrade {
                offer_id: offer.id.clone(),
            });
        }

        match rival {
            Some(rival) if at_war => {
                actions.extend(choose_campaign(view, rival, rules.system_defense_per_pop));
                if tick % Self::SABOTAGE_CADENCE == 0
                    && let Some(cost) = rules.espionage.get(EspionageOperation::Sabotage.name())
                    && budget.spend(*cost)
                {
                    actions.push(Action::Espionage {
                        target: rival.clone(),
                        operation_type: EspionageOperation::Sabotage,
                    });
                }
            }
            Some(rival) if armed => actions.push(Action::DeclareWar {
                target: rival.clone(),
            }),
            Some(rival) => {
                if tick % Self::DEMAND_CADENCE == 0 {
                    actions.push(Action::DemandTribute {
                        from: rival.clone(),
                        resources: ResourceBundle::new(0.0, 50.0, 0.0, 0.0, 0.0),
                        or_else: Some("war".to_owned()),
                    });
                }
            }
            None => {
                // Everyone in reach is behind a pact: strong enough, it breaks
                // the lowest-id one.
                let strong = view
                    .own_fleets
                    .iter()
                    .any(|f| f.can_capture && f.total_ships >= Self::BREAKOUT_SHIPS);
                let neighbours: BTreeSet<&FactionId> = view
                    .neighbours
                    .iter()
                    .filter_map(|n| n.owner.as_ref())
                    .collect();
                let pact = view
                    .treaties
                    .iter()
                    .filter(|t| {
                        t.status == TreatyStatus::Active
                            && matches!(
                                t.treaty_type,
                                TreatyType::NonAggression | TreatyType::Ceasefire
                            )
                            && t.parties
                                .iter()
                                .any(|p| *p != self.faction_id && neighbours.contains(p))
                    })
                    .map(|t| &t.id)
                    .min();
                if let Some(pact) = pact
                    && strong
                {
                    actions.push(Action::BreakTreaty {
                        treaty_id: pact.clone(),
                    });
                }
            }
        }
        // Denying a leader it is not fighting yet: sabotage wherever it is,
        // and no pact with it once this bot is armed.
        if let Some(threat) = victory_threat(view) {
            let fighting = rival.is_some_and(|rival| at_war && threat.names(rival));
            if !fighting
                && tick % Self::SABOTAGE_CADENCE == 0
                && let Some(leader) = threat.holders.first()
                && let Some(cost) = rules.espionage.get(EspionageOperation::Sabotage.name())
                && budget.spend(*cost)
            {
                actions.push(Action::Espionage {
                    target: leader.clone(),
                    operation_type: EspionageOperation::Sabotage,
                });
            }
            let pact = view
                .treaties
                .iter()
                .filter(|t| {
                    t.status == TreatyStatus::Active
                        && matches!(
                            t.treaty_type,
                            TreatyType::NonAggression | TreatyType::Ceasefire
                        )
                        && t.parties.iter().any(|party| threat.names(party))
                })
                .map(|t| &t.id)
                .min();
            if armed && let Some(pact) = pact {
                let break_out = Action::BreakTreaty {
                    treaty_id: pact.clone(),
                };
                if !actions.contains(&break_out) {
                    actions.push(break_out);
                }
            }
        }
        // Commerce raiding: blockade a working route, raid a blockaded one.
        // Not under a pact signed with the enemy while the war still runs: the
        // validator holds the bot to it (`TREATY_FORBIDS`).
        for sighted in &view.sighted_routes {
            if self.has_binding_peace(view, &sighted.owner) {
                continue;
            }
            match sighted.status {
                RouteStatus::Active => actions.push(Action::Blockade {
                    fleet: sighted.via_fleet.clone(),
                    target: BlockadeTarget::Route {
                        route: sighted.id.clone(),
                    },
                }),
                // One raid per escort period: each one ordered lands.
                RouteStatus::Blockaded if !sighted.escorted => {
                    actions.push(Action::Raid {
                        fleet: sighted.via_fleet.clone(),
                        route_id: sighted.id.clone(),
                    });
                }
                RouteStatus::Blockaded | RouteStatus::Suspended => {}
            }
        }
        if actions.is_empty() {
            actions.push(Action::hold());
        }
        AgentResponse::now(Vec::new(), actions)
    }
}

impl Sovereign for AggressiveScriptedSovereign {
    fn faction_id(&self) -> &FactionId {
        &self.faction_id
    }

    fn decide(&mut self, view: &WorldView) -> AgentResponse {
        if view.rules.is_some() {
            return self.decide_priced(view);
        }
        let rival = self.choose_rival(view);
        let at_war = rival.is_some_and(|rival| view.at_war_with.contains(rival));

        let mut wanted = Vec::new();
        wanted.extend(self.choose_build(view));
        wanted.extend(choose_colonise(view, None).map(|(action, _)| action));
        wanted.extend(choose_research(view));
        wanted.extend(choose_build_fleet(view));
        if let Some(rival) = rival
            && !at_war
        {
            wanted.push(Action::DeclareWar {
                target: rival.clone(),
            });
        }
        // At war: strike if a fleet is in range, else move one into range.
        let attack = rival
            .filter(|_| at_war)
            .and_then(|rival| choose_attack(view, rival, false));
        if let Some(rival) = rival
            && at_war
            && attack.is_none()
        {
            wanted.extend(choose_advance(view, rival, false));
        }
        let mut actions = self.retries.admit(view.tick, wanted);
        actions.extend(attack);
        if actions.is_empty() {
            actions.push(Action::hold());
        }
        // Silent in negotiation: no messages.
        AgentResponse::now(Vec::new(), actions)
    }

    fn snapshot(&self) -> serde_json::Value {
        // A map of plain strings and integers always serialises.
        serde_json::to_value(&self.retries).unwrap_or(serde_json::Value::Null)
    }

    fn restore(&mut self, snapshot: &serde_json::Value) -> Result<(), RestoreError> {
        // `null` is the snapshot of the memoryless bot this one used to be.
        self.retries = if snapshot.is_null() {
            RetryBook::new()
        } else {
            RetryBook::deserialize(snapshot).map_err(|e| RestoreError(e.to_string()))?
        };
        Ok(())
    }
}

/// Researches the warship doctrine unless it is known or in the lab.
fn choose_research(view: &WorldView) -> Option<Action> {
    let doctrine = TechId::new(AggressiveScriptedSovereign::WARSHIP_TECH);
    let me = &view.self_view;
    if me.tech_known.contains(&doctrine) || me.tech_researching.contains(&doctrine) {
        return None;
    }
    Some(Action::Research { tech_id: doctrine })
}

/// Orders a warship once the doctrine is known — only when no fleet is left.
fn choose_build_fleet(view: &WorldView) -> Option<Action> {
    let doctrine = TechId::new(AggressiveScriptedSovereign::WARSHIP_TECH);
    if !view.own_fleets.is_empty() || !view.self_view.tech_known.contains(&doctrine) {
        return None;
    }
    view.own_systems
        .iter()
        .filter(|s| s.has_active_shipyard)
        .map(|s| &s.id)
        .min()
        .map(|system| Action::BuildFleet {
            system: system.clone(),
            ship_spec: AggressiveScriptedSovereign::WARSHIP_SPEC.to_owned(),
        })
}

/// True iff the view shows no lane at all: the match has no lane graph, so the
/// engine does not model range and a fleet can strike from where it stands.
fn range_is_not_modelled(view: &WorldView) -> bool {
    view.own_systems
        .iter()
        .all(|s| s.lane_neighbours.is_empty())
        && view.own_fleets.iter().all(|f| f.lane_neighbours.is_empty())
}

/// `rival`'s revealed systems, ascending.
fn targets<'a>(view: &'a WorldView, rival: &FactionId) -> Vec<&'a SystemId> {
    let mut targets: Vec<&SystemId> = view
        .neighbours
        .iter()
        .filter(|n| n.owner.as_ref() == Some(rival))
        .map(|n| &n.system_id)
        .collect();
    targets.sort();
    targets
}

/// The lowest-id system of `targets` that `fleet` is in range of: the one it is
/// parked at, or one lane hop away.
fn target_in_range<'a>(
    view: &WorldView,
    fleet: &FleetView,
    targets: &[&'a SystemId],
) -> Option<&'a SystemId> {
    if range_is_not_modelled(view) {
        return targets.first().copied();
    }
    targets
        .iter()
        .find(|target| {
            fleet.location.as_ref() == Some(**target) || fleet.lane_neighbours.contains(**target)
        })
        .copied()
}

/// Assaults `rival`'s lowest-id revealed system in range with the lowest-id
/// idle fleet that has one in range.
fn choose_attack(view: &WorldView, rival: &FactionId, capturing_only: bool) -> Option<Action> {
    let targets = targets(view, rival);
    let mut fleets: Vec<&FleetView> = view
        .own_fleets
        .iter()
        .filter(|f| f.is_idle() && (f.can_capture || !capturing_only))
        .collect();
    fleets.sort_by(|a, b| a.id.cmp(&b.id));
    fleets.into_iter().find_map(|fleet| {
        let target = target_in_range(view, fleet, &targets)?;
        Some(Action::Attack {
            fleet: fleet.id.clone(),
            target: AttackTarget::System {
                system: target.clone(),
            },
        })
    })
}

/// The war desk under the full rules, for the lowest-id idle fleet that can
/// capture and has something to do:
///
/// 1. **Assault** the weakest of `rival`'s revealed systems in its range whose
///    estimated defence (`roughStrength x defence_per_pop`) it outguns by
///    [`ASSAULT_MARGIN`](AggressiveScriptedSovereign::ASSAULT_MARGIN).
/// 2. Strong enough for one of the rival's systems but not in range of it:
///    **advance** to an own system one lane hop from such a system.
/// 3. Too weak for any of them: **fall back** to the nearest own finished
///    Shipyard, where new hulls join it, and wait there.
///
/// Moves need Energy above the supply floor.
pub(super) fn choose_campaign(
    view: &WorldView,
    rival: &FactionId,
    defence_per_pop: f64,
) -> Option<Action> {
    let needed = |rough: i32| {
        AggressiveScriptedSovereign::ASSAULT_MARGIN * f64::from(rough) * defence_per_pop
    };
    let mut targets: Vec<_> = view
        .neighbours
        .iter()
        .filter(|n| n.owner.as_ref() == Some(rival))
        .collect();
    targets.sort_by(|a, b| {
        a.rough_strength
            .cmp(&b.rough_strength)
            .then_with(|| a.system_id.cmp(&b.system_id))
    });
    let no_range = range_is_not_modelled(view);
    let can_move = view.self_view.stockpiles.energy > AggressiveScriptedSovereign::SUPPLY_FLOOR
        && !view.own_fleets.iter().any(|f| f.en_route && f.can_capture);
    let yards: BTreeSet<&SystemId> = view
        .own_systems
        .iter()
        .filter(|s| s.has_active_shipyard)
        .map(|s| &s.id)
        .collect();
    let mut fleets: Vec<&FleetView> = view
        .own_fleets
        .iter()
        .filter(|f| f.is_idle() && f.can_capture)
        .collect();
    fleets.sort_by(|a, b| a.id.cmp(&b.id));
    fleets.into_iter().find_map(|fleet| {
        let strength = f64::from(fleet.strength);
        let beatable: Vec<&SystemId> = targets
            .iter()
            .filter(|n| strength >= needed(n.rough_strength))
            .map(|n| &n.system_id)
            .collect();
        let in_range = |system: &SystemId| {
            no_range
                || fleet.location.as_ref() == Some(system)
                || fleet.lane_neighbours.contains(system)
        };
        if let Some(target) = beatable.iter().find(|system| in_range(system)) {
            return Some(Action::Attack {
                fleet: fleet.id.clone(),
                target: AttackTarget::System {
                    system: (*target).clone(),
                },
            });
        }
        if !can_move {
            return None;
        }
        let path = if beatable.is_empty() {
            // Outgunned everywhere: muster at a yard (stay if already there).
            if fleet.location.as_ref().is_some_and(|at| yards.contains(at)) {
                return None;
            }
            route(view, fleet, |system| yards.contains(system), None)?
        } else {
            let staging: BTreeSet<&SystemId> = view
                .own_systems
                .iter()
                .filter(|s| beatable.iter().any(|t| s.lane_neighbours.contains(*t)))
                .map(|s| &s.id)
                .collect();
            route(view, fleet, |system| staging.contains(system), None)?
        };
        let destination = path.last()?.clone();
        Some(Action::MoveFleet {
            fleet: fleet.id.clone(),
            path,
            destination,
        })
    })
}

/// No fleet is in range of `rival` and none is under way: sends the lowest-id
/// idle fleet that can get there to the nearest own system one lane hop from
/// one of the rival's revealed systems.
fn choose_advance(view: &WorldView, rival: &FactionId, capturing_only: bool) -> Option<Action> {
    if view.own_fleets.iter().any(|f| f.en_route) {
        return None;
    }
    let targets = targets(view, rival);
    let staging: BTreeSet<&SystemId> = view
        .own_systems
        .iter()
        .filter(|s| targets.iter().any(|t| s.lane_neighbours.contains(*t)))
        .map(|s| &s.id)
        .collect();
    let mut fleets: Vec<&FleetView> = view
        .own_fleets
        .iter()
        .filter(|f| f.is_idle() && (f.can_capture || !capturing_only))
        .collect();
    fleets.sort_by(|a, b| a.id.cmp(&b.id));
    fleets.into_iter().find_map(|fleet| {
        let path = route(view, fleet, |system| staging.contains(system), None)?;
        let destination = path.last()?.clone();
        Some(Action::MoveFleet {
            fleet: fleet.id.clone(),
            path,
            destination,
        })
    })
}
