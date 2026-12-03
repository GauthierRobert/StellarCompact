//! The combat step: interception battles, fleet engagements and system assaults.

use std::borrow::Borrow;
use std::collections::BTreeMap;

use crate::action::{Action, AttackTarget, BlockadeTarget};
use crate::config::{BalanceProfile, Combat};
use crate::map::LaneNetwork;
use crate::rng::{SaltDomain, rng};
use crate::state::{
    ActiveSystem, BuildingStatus, BuildingType, FactionId, Fleet, FleetId, GameState, RouteId,
    Ship, SystemId,
};

use super::SubmittedAction;
use super::diplomacy;
use super::event::PublicEvent;
use super::jmath;
use super::movement::PendingBattle;

/// True iff `fleet` is in range to strike at `system` — assault it, blockade
/// it, or raid a route that ends there.
///
/// "In range" (game-design 03 §C) is: parked — not under way — at the system or
/// at a system one lane hop from it. Without a lane graph range is not
/// modelled and every fleet is in range, the same convention `MoveFleet` paths
/// follow.
#[must_use]
pub fn in_strike_range(network: &LaneNetwork, fleet: &Fleet, system: &SystemId) -> bool {
    if network.is_empty() {
        return true;
    }
    if fleet.en_route() {
        return false;
    }
    fleet
        .location
        .as_ref()
        .is_some_and(|at| at == system || network.adjacent(at, system))
}

/// True iff the kinetic `action` (`Attack`, `Blockade`, `Raid`) names a fleet
/// that is in range of its target on the current snapshot; `true` for every
/// other action. A missing fleet or target is out of range.
///
/// The validator applies the same rule to the pre-tick snapshot; the resolver
/// re-checks it at the step the action resolves in, by which time the fleet may
/// have launched or been destroyed.
#[must_use]
pub fn kinetic_action_in_range(state: &GameState, network: &LaneNetwork, action: &Action) -> bool {
    let in_range = |fleet: &FleetId, system: &SystemId| {
        state
            .fleets
            .get(fleet)
            .is_some_and(|fleet| in_strike_range(network, fleet, system))
    };
    let route_in_range = |fleet: &FleetId, route: &RouteId| {
        state.routes.get(route).is_some_and(|route| {
            in_range(fleet, &route.system_a) || in_range(fleet, &route.system_b)
        })
    };
    if network.is_empty() {
        return true;
    }
    match action {
        Action::Attack { fleet, target } => match target {
            AttackTarget::System { system } => in_range(fleet, system),
            AttackTarget::Fleet { fleet: defender } => state
                .fleets
                .get(defender)
                .and_then(|defender| defender.location.as_ref())
                .is_some_and(|at| in_range(fleet, at)),
        },
        Action::Blockade { fleet, target } => match target {
            BlockadeTarget::System { system } => in_range(fleet, system),
            BlockadeTarget::Route { route } => route_in_range(fleet, route),
        },
        Action::Raid { fleet, route_id } => route_in_range(fleet, route_id),
        _ => true,
    }
}

/// Resolves the ordered `Attack` slice; any other action in the slice is skipped.
pub fn resolve(
    state: &mut GameState,
    attack_slice: &[impl Borrow<SubmittedAction>],
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
) {
    for sa in attack_slice {
        let sa = sa.borrow();
        if let Action::Attack { fleet, target } = &sa.action {
            resolve_attack(
                state, &sa.actor, fleet, target, game_seed, tick, profile, events,
            );
        }
    }
}

/// Resolves one interception: the moving fleet attacks, the interceptor
/// defends. Skipped when either fleet no longer exists.
pub fn resolve_interception(
    state: &mut GameState,
    battle: &PendingBattle,
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
) {
    let (Some(attacker), Some(defender)) = (
        state.fleets.get(&battle.moving_fleet),
        state.fleets.get(&battle.interceptor),
    ) else {
        return;
    };
    let (attacker_owner, defender_owner) = (attacker.owner.clone(), defender.owner.clone());
    fleet_engagement(
        state,
        &battle.moving_fleet,
        &battle.interceptor,
        battle.battle_id,
        game_seed,
        tick,
        profile,
    );
    events.push(PublicEvent::BattleResolved {
        attacker: attacker_owner,
        defender: defender_owner,
        system: None,
        tick,
    });
}

#[allow(
    clippy::too_many_arguments,
    reason = "one attack plus the shared step context"
)]
fn resolve_attack(
    state: &mut GameState,
    actor: &FactionId,
    fleet: &FleetId,
    target: &AttackTarget,
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
) {
    let Some(attacker) = state.fleets.get(fleet) else {
        return;
    };
    if attacker.owner != *actor {
        return;
    }
    match target {
        AttackTarget::Fleet { fleet: defender_id } => {
            let Some(defender) = state.fleets.get(defender_id) else {
                return;
            };
            let (attacker_owner, defender_owner) = (attacker.owner.clone(), defender.owner.clone());
            let key = format!("f|{fleet}|{defender_id}");
            let battle_id = jmath::mix_id(SaltDomain::Combat.salt_str(&key), game_seed, tick);
            fleet_engagement(
                state,
                fleet,
                defender_id,
                battle_id,
                game_seed,
                tick,
                profile,
            );
            events.push(PublicEvent::BattleResolved {
                attacker: attacker_owner,
                defender: defender_owner,
                system: None,
                tick,
            });
        }
        AttackTarget::System { system } => {
            resolve_system_assault(state, fleet, system, game_seed, tick, profile, events);
        }
    }
}

/// One fleet-versus-fleet battle: decide the winner, then apply the winner and
/// loser loss fractions. Both fleets must exist. The ships the two sides lose
/// count towards their war's exhaustion.
fn fleet_engagement(
    state: &mut GameState,
    attacker_id: &FleetId,
    defender_id: &FleetId,
    battle_id: i64,
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
) {
    let c = &profile.combat;
    let (Some(attacker), Some(defender)) =
        (state.fleets.get(attacker_id), state.fleets.get(defender_id))
    else {
        return;
    };
    let attack_power = fleet_attack_power(attacker, c);
    let defend_power = fleet_defense_power(defender, c);
    let attacker_wins = decide(attack_power, defend_power, game_seed, tick, battle_id, c);
    let (attacker_loss, defender_loss) = loss_fractions(attacker_wins, c);
    // Both outcomes are computed from the pre-battle fleets, attacker written first.
    let new_attacker = surviving_ships(attacker, attacker_loss);
    let new_defender = surviving_ships(defender, defender_loss);
    let (attacker_owner, defender_owner) = (attacker.owner.clone(), defender.owner.clone());
    let lost = ships_lost(attacker, new_attacker.as_deref())
        .saturating_add(ships_lost(defender, new_defender.as_deref()));
    set_ships(&mut state.fleets, attacker_id, new_attacker);
    set_ships(&mut state.fleets, defender_id, new_defender);
    diplomacy::note_losses(state, &attacker_owner, &defender_owner, lost, profile);
}

/// How many ships `fleet` loses when its ship list becomes `survivors`
/// (`None`: it loses nothing).
fn ships_lost(fleet: &Fleet, survivors: Option<&[Ship]>) -> i64 {
    let count = |ships: &[Ship]| -> i64 { ships.iter().map(|s| i64::from(s.count.max(0))).sum() };
    survivors.map_or(0, |left| {
        count(&fleet.ships).saturating_sub(count(left)).max(0)
    })
}

fn resolve_system_assault(
    state: &mut GameState,
    attacker_id: &FleetId,
    system_id: &SystemId,
    game_seed: i64,
    tick: i64,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
) {
    let (Some(attacker), Some(system)) =
        (state.fleets.get(attacker_id), state.systems.get(system_id))
    else {
        return;
    };
    let c = &profile.combat;
    let attacker_owner = attacker.owner.clone();
    let defender_owner = system.owner.clone();

    // Every fleet stationed here that is not the attacker's own defends.
    let garrison: Vec<&Fleet> = state
        .fleets
        .values()
        .filter(|f| f.owner != attacker_owner && f.location.as_ref() == Some(&system.id))
        .collect();
    let attack_power = fleet_attack_power(attacker, c);
    let mut garrison_defense = 0.0_f64;
    for g in &garrison {
        garrison_defense += fleet_defense_power(g, c);
    }
    let platform = if has_active_defense_platform(system) {
        c.defense_platform_bonus
    } else {
        1.0
    };
    // The population of an owned system fights for it alongside the garrison
    // — harder when it is the last system its faction has.
    let militia = defender_owner.as_ref().map_or(0.0, |owner| {
        jmath::long_to_f64(system.population.max(0))
            * c.militia_defense_per_pop
            * last_stand_mod(state, owner, c)
    });
    let defend_power = (garrison_defense + militia) * c.terrain_defense_mod * platform;

    let key = format!("s|{attacker_id}|{}", system.id);
    let battle_id = jmath::mix_id(SaltDomain::Combat.salt_str(&key), game_seed, tick);
    let attacker_wins = decide(attack_power, defend_power, game_seed, tick, battle_id, c);
    let (attacker_loss, defender_loss) = loss_fractions(attacker_wins, c);

    let new_attacker = surviving_ships(attacker, attacker_loss);
    let new_garrison: Vec<(FleetId, Option<Vec<Ship>>)> = garrison
        .iter()
        .map(|g| (g.id.clone(), surviving_ships(g, defender_loss)))
        .collect();
    // War exhaustion: the attacker's losses weigh on its war with the
    // system's owner, each garrison fleet's on its owner's war with the
    // attacker.
    let attacker_lost = ships_lost(attacker, new_attacker.as_deref());
    let mut losses: Vec<(FactionId, i64)> = garrison
        .iter()
        .zip(&new_garrison)
        .map(|(g, (_, ships))| (g.owner.clone(), ships_lost(g, ships.as_deref())))
        .collect();
    if let Some(defender) = &defender_owner {
        losses.push((defender.clone(), attacker_lost));
    }
    set_ships(&mut state.fleets, attacker_id, new_attacker);
    for (id, ships) in new_garrison {
        set_ships(&mut state.fleets, &id, ships);
    }
    for (other, lost) in losses {
        diplomacy::note_losses(state, &attacker_owner, &other, lost, profile);
    }

    if let Some(defender) = &defender_owner {
        events.push(PublicEvent::BattleResolved {
            attacker: attacker_owner.clone(),
            defender: defender.clone(),
            system: Some(system_id.clone()),
            tick,
        });
    }
    if !attacker_wins || defender_owner.as_ref() == Some(&attacker_owner) {
        return;
    }
    // Winning the field is not taking the system: occupation needs a force
    // with real striking power (a freighter or a lone scout cannot hold a
    // world).
    if attack_power < c.capture_min_attack_power {
        return;
    }
    if let Some(system) = state.systems.get_mut(system_id) {
        system.loyalty = jmath::max(0.0, system.loyalty - c.occupation_loyalty_penalty);
        system.owner = Some(attacker_owner.clone());
        events.push(PublicEvent::SystemCaptured {
            new_owner: attacker_owner,
            system: system.id.clone(),
            tick,
        });
    }
}

/// Decides a battle. An undefended target (`defend_power <= 0`) always falls
/// without a roll. Otherwise one draw `r` from the configured variance band,
/// seeded by `(gameSeed, tick, battleId)`, weights the two sides: the attacker
/// wins iff `attack * r >= defend * (1 - r)`.
#[must_use]
pub fn decide(
    attack_power: f64,
    defend_power: f64,
    game_seed: i64,
    tick: i64,
    battle_id: i64,
    c: &Combat,
) -> bool {
    if defend_power <= 0.0 {
        return true;
    }
    let lo = c.variance_band.first().copied().unwrap_or(0.5);
    let hi = c.variance_band.get(1).copied().unwrap_or(lo);
    let mut roll = rng(game_seed, tick, SaltDomain::Combat, battle_id);
    // A malformed band (rejected by the profile loader) degrades to its lower bound.
    let r = roll.next_in_range(lo, hi).unwrap_or(lo);
    let attacker_score = attack_power * r;
    let defender_score = defend_power * (1.0 - r);
    attacker_score >= defender_score
}

const fn loss_fractions(attacker_wins: bool, c: &Combat) -> (f64, f64) {
    if attacker_wins {
        (c.loss_fraction_winner, c.loss_fraction_loser)
    } else {
        (c.loss_fraction_loser, c.loss_fraction_winner)
    }
}

/// The attack power `fleet` brings to an assault (ship attack x tier x count,
/// times the stance modifier).
#[must_use]
pub fn attack_power(fleet: &Fleet, profile: &BalanceProfile) -> f64 {
    fleet_attack_power(fleet, &profile.combat)
}

/// The defence an owned system's population alone puts up against an assault
/// (`population x combat.militiaDefensePerPop x combat.terrainDefenseMod`,
/// before garrison fleets and a defence platform).
#[must_use]
pub fn militia_defense(population: i64, profile: &BalanceProfile) -> f64 {
    jmath::long_to_f64(population.max(0))
        * profile.combat.militia_defense_per_pop
        * profile.combat.terrain_defense_mod
}

/// `combat.lastStandMilitiaMod` if `owner` holds exactly one system, else 1.
fn last_stand_mod(state: &GameState, owner: &FactionId, c: &Combat) -> f64 {
    let mut owned = state.systems.values().filter(|s| s.is_owned_by(owner));
    if owned.next().is_some() && owned.next().is_none() {
        c.last_stand_militia_mod
    } else {
        1.0
    }
}

/// The population-equivalent strength of `system`'s militia: its population,
/// multiplied by `combat.lastStandMilitiaMod` (rounded down) when it is the
/// last system its owner has. Times [`militia_defense`] of one head, this is
/// the defence the system puts up before garrison fleets and a platform.
#[must_use]
pub fn militia_strength(state: &GameState, system: &ActiveSystem, profile: &BalanceProfile) -> i64 {
    let population = system.population.max(0);
    let Some(owner) = system.owner.as_ref() else {
        return population;
    };
    let scaled = jmath::long_to_f64(population) * last_stand_mod(state, owner, &profile.combat);
    // Saturating float-to-int; a population is far inside `i64`.
    #[allow(clippy::cast_possible_truncation)]
    {
        scaled.floor() as i64
    }
}

/// True iff `fleet`, winning an assault, would also take the system: its
/// attack power reaches `combat.captureMinAttackPower`.
#[must_use]
pub fn can_capture(fleet: &Fleet, profile: &BalanceProfile) -> bool {
    fleet_attack_power(fleet, &profile.combat) >= profile.combat.capture_min_attack_power
}

fn fleet_attack_power(fleet: &Fleet, c: &Combat) -> f64 {
    let mut base = 0.0_f64;
    for ship in &fleet.ships {
        base += lookup(&c.ship_attack, &ship.spec, 0.0)
            * lookup(&c.tier_multipliers, &ship.spec, 1.0)
            * f64::from(ship.count);
    }
    base * lookup(&c.stance_attack_mod, fleet.stance.name(), 1.0)
}

fn fleet_defense_power(fleet: &Fleet, c: &Combat) -> f64 {
    let mut base = 0.0_f64;
    for ship in &fleet.ships {
        base += lookup(&c.ship_defense, &ship.spec, 0.0)
            * lookup(&c.tier_multipliers, &ship.spec, 1.0)
            * f64::from(ship.count);
    }
    base * lookup(&c.stance_defense_mod, fleet.stance.name(), 1.0)
}

fn lookup(table: &BTreeMap<String, f64>, key: &str, default: f64) -> f64 {
    table.get(key).copied().unwrap_or(default)
}

/// The fleet's ship list after losing `fraction` of every stack (rounded half
/// up, emptied stacks dropped), or `None` when the fraction takes nothing.
fn surviving_ships(fleet: &Fleet, fraction: f64) -> Option<Vec<Ship>> {
    if fraction <= 0.0 {
        return None;
    }
    let mut survivors = Vec::with_capacity(fleet.ships.len());
    for ship in &fleet.ships {
        let mut destroyed = jmath::round_to_i32(f64::from(ship.count) * fraction);
        if destroyed > ship.count {
            destroyed = ship.count;
        }
        let remaining = ship.count.wrapping_sub(destroyed);
        if remaining > 0 {
            survivors.push(Ship::new(ship.spec.clone(), remaining));
        }
    }
    Some(survivors)
}

fn set_ships(fleets: &mut BTreeMap<FleetId, Fleet>, id: &FleetId, ships: Option<Vec<Ship>>) {
    if let (Some(fleet), Some(ships)) = (fleets.get_mut(id), ships) {
        fleet.ships = ships;
    }
}

fn has_active_defense_platform(system: &ActiveSystem) -> bool {
    system.planets.iter().any(|planet| {
        planet.buildings.iter().any(|b| {
            b.building_type == BuildingType::DefensePlatform && b.status == BuildingStatus::Active
        })
    })
}
