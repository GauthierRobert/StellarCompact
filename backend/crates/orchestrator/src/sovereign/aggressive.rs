//! The war-making scripted bot.

use serde::{Deserialize, Serialize};

use std::collections::BTreeSet;
use stellar_engine::action::{Action, AgentResponse, AttackTarget};

use stellar_engine::state::{BuildingType, FactionId, SystemId, TechId, TreatyStatus, TreatyType};

use crate::view::{FleetView, WorldView};

use super::retry::RetryBook;
use super::scripted::{choose_colonise, route};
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
        let preferred = if minerals >= self.min_minerals_for_shipyard {
            BuildingType::Shipyard
        } else {
            BuildingType::Mine
        };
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

    /// The faction to fight: the lowest-id current enemy that still owns a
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

impl Sovereign for AggressiveScriptedSovereign {
    fn faction_id(&self) -> &FactionId {
        &self.faction_id
    }

    fn decide(&mut self, view: &WorldView) -> AgentResponse {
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
            .and_then(|rival| choose_attack(view, rival));
        if let Some(rival) = rival
            && at_war
            && attack.is_none()
        {
            wanted.extend(choose_advance(view, rival));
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
fn choose_attack(view: &WorldView, rival: &FactionId) -> Option<Action> {
    let targets = targets(view, rival);
    let mut fleets: Vec<&FleetView> = view.own_fleets.iter().filter(|f| f.is_idle()).collect();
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

/// No fleet is in range of `rival` and none is under way: sends the lowest-id
/// idle fleet that can get there to the nearest own system one lane hop from
/// one of the rival's revealed systems.
fn choose_advance(view: &WorldView, rival: &FactionId) -> Option<Action> {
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
    let mut fleets: Vec<&FleetView> = view.own_fleets.iter().filter(|f| f.is_idle()).collect();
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
