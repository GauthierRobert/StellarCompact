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
/// Each operation escrows its configured cost win or lose — an operation the
/// actor can no longer pay for this tick does not run at all — then draws two
/// rolls from one generator seeded by
/// `(gameSeed, tick, actor, target, operation, position)`: success first,
/// detection second. The target's counter-intelligence tech lowers the success
/// odds and raises the detection odds. On success the effect applies:
///
/// * `SCOUT` — the target is revealed to the actor;
/// * `STEAL_INTEL` — the actor gains the first (by id) tech the target has
///   unlocked and the actor has not; if there is none, the configured fraction
///   of the target's stockpile moves to the actor through the ledger (capped
///   at what the target has not already committed this tick);
/// * `SABOTAGE` — the first active building (system-id order, then planet and
///   building list order) on the target's systems goes `IDLE`;
/// * `INCITE_UNREST` — the target's first system (id order) loses population
///   (taken from its planets in list order, so the system total and its
///   planets stay in step) and loyalty.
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
    if let Some(cost) = esp.cost.get(key)
        && !jmath::is_zero_bundle(*cost)
        && !ledger.try_escrow(
            actor,
            state
                .factions
                .get(actor)
                .map_or(crate::state::ResourceBundle::ZERO, |f| f.stockpiles),
            *cost,
        )
    {
        return;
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
            EspionageOperation::StealIntel => {
                apply_steal_intel(state, actor, target_id, esp, ledger);
            }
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
    ledger: &mut SpendLedger,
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
    // Through the ledger like every other movement: the loot is a share of
    // what the target still has uncommitted, so the same resources cannot be
    // both stolen and spent (or stolen twice) in one tick.
    let loot = ledger
        .available(target_id, target.stockpiles)
        .scale(fraction);
    ledger.transfer(target_id, target.stockpiles, actor, loot);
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
                // The repair clock starts from zero.
                building.progress = 0;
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
    let loss = esp.unrest_population_loss.max(0);
    let new_pop = system.population.saturating_sub(loss).max(0);
    let new_loyalty = jmath::max(0.0, system.loyalty - esp.unrest_loyalty_loss);
    #[allow(
        clippy::float_cmp,
        reason = "exact comparison decides whether anything was taken"
    )]
    let untouched = new_pop == system.population && new_loyalty == system.loyalty;
    if !untouched {
        // The planets carry the population the economy reads: take the loss
        // from them too, or the next population pass would simply restore it.
        let mut remaining = system.population.saturating_sub(new_pop);
        for planet in &mut system.planets {
            let taken = remaining.min(planet.population.max(0));
            planet.population -= taken;
            remaining -= taken;
        }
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
