//! The war-making scripted bot.

use serde::{Deserialize, Serialize};

use stellar_engine::action::{Action, AgentResponse, AttackTarget};
use stellar_engine::state::{BuildingType, FactionId, TreatyStatus, TreatyType};

use crate::view::WorldView;

use super::{Sovereign, SovereignConfigError};

/// A deterministic, model-free Sovereign that escalates to war, so combat,
/// capture, elimination and victory are exercised without a model.
///
/// Stateless: a pure function of the view. Each tick it emits, in this order,
/// every rung that applies (and `Hold` if none does):
///
/// 1. **Build** — Minerals at or above the build floor: in the first free slot
///    (lowest-id system, lowest-id planet) a Shipyard once Minerals reach the
///    shipyard floor, else a Mine. A system that already has a Shipyard gets a
///    Mine instead.
/// 2. **Build warship** — a `corvette` at the lowest-id owned Shipyard system.
/// 3. **Declare war** on the lowest-id faction that owns a revealed neighbour
///    system and is not behind an ACTIVE Non-Aggression, Alliance or Ceasefire
///    treaty with this bot.
/// 4. **Attack** that rival's lowest-id revealed system with the lowest-id idle
///    fleet.
///
/// War and attack are emitted together every tick. The validator checks against
/// the pre-tick state, so the first attack is rejected (not yet at war) and
/// dropped; from the next tick the war exists, the repeated declaration is a
/// no-op in the engine, and the attack goes through. That two-tick escalation
/// needs no memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AggressiveScriptedSovereign {
    faction_id: FactionId,
    min_minerals_to_build: f64,
    min_minerals_for_shipyard: f64,
}

impl AggressiveScriptedSovereign {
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

    /// The lowest-id owner of a revealed neighbour system that is neither this
    /// bot nor shielded by a binding peace.
    fn choose_rival<'a>(&self, view: &'a WorldView) -> Option<&'a FactionId> {
        view.neighbours
            .iter()
            .filter_map(|n| n.owner.as_ref())
            .filter(|owner| **owner != self.faction_id && !self.has_binding_peace(view, owner))
            .min()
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
        let mut actions = Vec::new();
        actions.extend(self.choose_build(view));
        actions.extend(choose_build_fleet(view));
        if let Some(rival) = self.choose_rival(view) {
            actions.push(Action::DeclareWar {
                target: rival.clone(),
            });
            actions.extend(choose_attack(view, rival));
        }
        if actions.is_empty() {
            actions.push(Action::hold());
        }
        // Silent in negotiation: no messages.
        AgentResponse::now(Vec::new(), actions)
    }
}

fn choose_build_fleet(view: &WorldView) -> Option<Action> {
    view.own_systems
        .iter()
        .filter(|s| s.has_shipyard)
        .map(|s| &s.id)
        .min()
        .map(|system| Action::BuildFleet {
            system: system.clone(),
            ship_spec: AggressiveScriptedSovereign::WARSHIP_SPEC.to_owned(),
        })
}

/// Assaults `rival`'s lowest-id revealed system with the lowest-id idle fleet.
fn choose_attack(view: &WorldView, rival: &FactionId) -> Option<Action> {
    let fleet = view
        .own_fleets
        .iter()
        .filter(|f| f.is_idle())
        .map(|f| &f.id)
        .min()?;
    let target = view
        .neighbours
        .iter()
        .filter(|n| n.owner.as_ref() == Some(rival))
        .map(|n| &n.system_id)
        .min()?;
    Some(Action::Attack {
        fleet: fleet.clone(),
        target: AttackTarget::System {
            system: target.clone(),
        },
    })
}
