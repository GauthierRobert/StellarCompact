//! The espionage step: seeded covert operations.

use std::borrow::Borrow;

use crate::action::{Action, EspionageOperation};
use crate::compat::is_blank;
use crate::config::{BalanceProfile, Espionage};
use crate::rng::{SaltDomain, rng};
use crate::state::{
    BuildingStatus, Faction, FactionId, GameState, TechId, TechProgress, TechStatus,
};

use super::SubmittedAction;
use super::jmath;
use super::ledger::SpendLedger;

/// Resolves the ordered `Espionage` slice; any other action is skipped (but
/// still counts towards an operation's position in the slice, which keys its
/// rolls).
///
/// Each operation escrows its configured cost win or lose, then draws two
/// rolls from one generator seeded by
/// `(gameSeed, tick, actor, target, operation, position)`: success first,
/// detection second. The target's counter-intelligence tech lowers the success
/// odds and raises the detection odds. On success the effect applies:
///
/// * `SCOUT` — the target is revealed to the actor;
/// * `STEAL_INTEL` — the actor gains the first (by id) tech the target has
///   unlocked and the actor has not; if there is none, the configured fraction
///   of the target's stockpile moves to the actor directly;
/// * `SABOTAGE` — the first active building (system-id order, then planet and
///   building list order) on the target's systems goes `IDLE`;
/// * `INCITE_UNREST` — the target's first system (id order) loses population
///   and loyalty.
///
/// On detection the actor loses the configured reputation, whether or not the
/// operation succeeded.
pub fn resolve(
    state: &mut GameState,
    slice: &[impl Borrow<SubmittedAction>],
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
) {
    for (order, sa) in slice.iter().enumerate() {
        let sa = sa.borrow();
        if let Action::Espionage {
            target,
            operation_type,
        } = &sa.action
        {
            resolve_one(
                state,
                &sa.actor,
                target,
                *operation_type,
                order,
                game_seed,
                tick,
                profile,
                ledger,
            );
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one operation plus the shared step context"
)]
fn resolve_one(
    state: &mut GameState,
    actor: &FactionId,
    target_id: &FactionId,
    operation: EspionageOperation,
    order: usize,
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
) {
    let (Some(_), Some(target)) = (state.factions.get(actor), state.factions.get(target_id)) else {
        return;
    };
    if actor == target_id {
        return;
    }
    let esp = &profile.espionage;
    let key = operation.config_key();
    if let Some(cost) = esp.cost.get(key) {
        ledger.escrow(actor, *cost);
    }

    let counter_intel = target_has_counter_intel(target, esp);
    let success_odds = jmath::clamp01(
        odds(&esp.success_base, key)
            - if counter_intel {
                esp.counter_intel_success_penalty
            } else {
                0.0
            },
    );
    let detection_odds = jmath::clamp01(
        odds(&esp.detection_base, key)
            + if counter_intel {
                esp.counter_intel_detection_bonus
            } else {
                0.0
            },
    );

    let op_key = format!("e|{actor}|{target_id}|{}|{order}", operation.name());
    let op_id = jmath::mix_id(SaltDomain::Espionage.salt_str(&op_key), game_seed, tick);
    let mut roll = rng(game_seed, tick, SaltDomain::Espionage, op_id);
    let success_roll = roll.next_double();
    let detection_roll = roll.next_double();

    if success_roll < success_odds {
        match operation {
            EspionageOperation::Scout => apply_scout(state, actor, target_id),
            EspionageOperation::StealIntel => apply_steal_intel(state, actor, target_id, esp),
            EspionageOperation::Sabotage => apply_sabotage(state, target_id),
            EspionageOperation::InciteUnrest => apply_incite_unrest(state, target_id, esp),
        }
    }
    if detection_roll < detection_odds
        && let Some(faction) = state.factions.get_mut(actor)
    {
        faction.reputation -= profile.diplomacy.reputation.espionage_detected_penalty;
    }
}

fn apply_scout(state: &mut GameState, actor: &FactionId, target_id: &FactionId) {
    if let Some(target) = state.factions.get_mut(target_id) {
        target.revealed_intel.insert(actor.clone());
    }
}

fn apply_steal_intel(
    state: &mut GameState,
    actor: &FactionId,
    target_id: &FactionId,
    esp: &Espionage,
) {
    let (Some(actor_faction), Some(target)) =
        (state.factions.get(actor), state.factions.get(target_id))
    else {
        return;
    };
    if let Some(stolen) = stealable_tech(target, actor_faction) {
        if let Some(actor_faction) = state.factions.get_mut(actor) {
            actor_faction.tech_progress.insert(
                stolen.clone(),
                TechProgress::new(stolen, TechStatus::Unlocked, 0),
            );
        }
        return;
    }
    let fraction = jmath::clamp01(esp.steal_resource_fraction);
    if fraction <= 0.0 {
        return;
    }
    let loot = target.stockpiles.scale(fraction);
    let target_after = target.stockpiles.minus(loot);
    let actor_after = actor_faction.stockpiles.plus(loot);
    if let Some(target) = state.factions.get_mut(target_id) {
        target.stockpiles = target_after;
    }
    if let Some(actor_faction) = state.factions.get_mut(actor) {
        actor_faction.stockpiles = actor_after;
    }
}

fn apply_sabotage(state: &mut GameState, target_id: &FactionId) {
    for system in state.systems.values_mut() {
        if !system.is_owned_by(target_id) {
            continue;
        }
        for planet in &mut system.planets {
            if let Some(building) = planet
                .buildings
                .iter_mut()
                .find(|b| b.status == BuildingStatus::Active)
            {
                building.status = BuildingStatus::Idle;
                return;
            }
        }
    }
}

fn apply_incite_unrest(state: &mut GameState, target_id: &FactionId, esp: &Espionage) {
    // Only the first owned system is struck, even when it has nothing to lose.
    let Some(system) = state
        .systems
        .values_mut()
        .find(|system| system.is_owned_by(target_id))
    else {
        return;
    };
    let new_pop = system
        .population
        .wrapping_sub(esp.unrest_population_loss)
        .max(0);
    let new_loyalty = jmath::max(0.0, system.loyalty - esp.unrest_loyalty_loss);
    #[allow(
        clippy::float_cmp,
        reason = "exact comparison decides whether anything was taken"
    )]
    let untouched = new_pop == system.population && new_loyalty == system.loyalty;
    if !untouched {
        system.population = new_pop;
        system.loyalty = new_loyalty;
    }
}

/// The first tech (by id) the target has unlocked and the actor has not.
fn stealable_tech(target: &Faction, actor: &Faction) -> Option<TechId> {
    target
        .tech_progress
        .iter()
        .filter(|(_, tp)| tp.status == TechStatus::Unlocked)
        .map(|(id, _)| id)
        .find(|id| !actor.has_unlocked(id))
        .cloned()
}

fn target_has_counter_intel(target: &Faction, esp: &Espionage) -> bool {
    if is_blank(&esp.counter_intel_tech) {
        return false;
    }
    TechId::try_new(esp.counter_intel_tech.as_str())
        .ok()
        .is_some_and(|tech| target.has_unlocked(&tech))
}

fn odds(table: &std::collections::BTreeMap<String, f64>, key: &str) -> f64 {
    table.get(key).copied().unwrap_or(0.0)
}
