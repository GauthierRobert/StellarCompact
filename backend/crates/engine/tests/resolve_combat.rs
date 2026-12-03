//! Combat: seeded outcomes inside a variance band, proportional losses on both
//! sides, capture with an occupation penalty.

use std::collections::BTreeMap;

use stellar_engine::action::{Action, AttackTarget};
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SubmittedAction};
use stellar_engine::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId, Fleet,
    FleetId, FleetStance, GameState, GameStatus, Planet, PlanetId, ResourceBundle, Ship, SystemId,
};
use stellar_engine::testkit::resolve::{alpha, beta, combat_profile};

const SEED: i64 = 777;
const TICK: i64 = 3;

fn sys_a() -> SystemId {
    SystemId::new("A")
}
fn sys_b() -> SystemId {
    SystemId::new("B")
}
fn att() -> FleetId {
    FleetId::new("att")
}
fn def() -> FleetId {
    FleetId::new("def")
}

fn faction(id: FactionId) -> Faction {
    let name = format!("F-{id}");
    Faction::new(id, name, 0.0, ResourceBundle::ZERO, BTreeMap::new())
}

fn fleet(
    id: FleetId,
    owner: FactionId,
    at: SystemId,
    stance: FleetStance,
    spec: &str,
    count: i32,
) -> Fleet {
    Fleet::stationed(id, owner, at, stance, vec![Ship::new(spec, count)])
}

fn system(id: SystemId, owner: Option<FactionId>, buildings: Vec<Building>) -> ActiveSystem {
    let planet = Planet::new(
        PlanetId::new(format!("{id}-p1")),
        Biome::Terran,
        4,
        5,
        buildings,
    );
    ActiveSystem {
        name: format!("name-{id}"),
        id,
        coords: Coords::new(0, 0),
        owner,
        planets: vec![planet],
        population: 5,
        loyalty: 1.0,
    }
}

fn state(fleets: Vec<Fleet>, systems: Vec<ActiveSystem>) -> GameState {
    let mut s = GameState::new(SEED, TICK, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha()))
        .with_faction(faction(beta()));
    for f in fleets {
        s.put_fleet(f);
    }
    for sys in systems {
        s.put_system(sys);
    }
    s
}

fn attack(fleet: FleetId, target: AttackTarget) -> Action {
    Action::Attack { fleet, target }
}

fn on_fleet(fleet: FleetId) -> AttackTarget {
    AttackTarget::Fleet { fleet }
}

fn on_system(system: SystemId) -> AttackTarget {
    AttackTarget::System { system }
}

fn resolve(s: GameState, batch: &[SubmittedAction]) -> GameState {
    Resolver::resolve(s, batch, &combat_profile(), SEED, &LaneNetwork::empty())
}

fn resolve_attack(s: GameState, action: Action) -> GameState {
    resolve(s, &[SubmittedAction::new(alpha(), action, 0)])
}

fn ship_count(f: &Fleet) -> i32 {
    f.ships.iter().map(|s| s.count).sum()
}

const fn active(slot: i32, building_type: BuildingType) -> Building {
    Building::new(slot, building_type, BuildingStatus::Active, 0)
}

#[test]
fn same_seed_tick_battle_produces_identical_outcome() {
    let s0 = state(
        vec![
            fleet(att(), alpha(), sys_a(), FleetStance::Balanced, "cruiser", 5),
            fleet(def(), beta(), sys_a(), FleetStance::Balanced, "cruiser", 4),
        ],
        vec![system(sys_a(), None, Vec::new())],
    );
    let r1 = resolve_attack(s0.clone(), attack(att(), on_fleet(def())));
    let r2 = resolve_attack(s0, attack(att(), on_fleet(def())));
    assert_eq!(r1.fleets[&att()].ships, r2.fleets[&att()].ships);
    assert_eq!(r1.fleets, r2.fleets);
}

#[test]
fn both_sides_take_proportional_losses_winner_too() {
    let s0 = state(
        vec![
            fleet(
                att(),
                alpha(),
                sys_a(),
                FleetStance::Aggressive,
                "capital",
                5,
            ),
            fleet(
                def(),
                beta(),
                sys_a(),
                FleetStance::Defensive,
                "corvette",
                1,
            ),
        ],
        vec![system(sys_a(), None, Vec::new())],
    );
    let r = resolve_attack(s0, attack(att(), on_fleet(def())));
    let att_ships = ship_count(&r.fleets[&att()]);
    // A fleet that lost its last ship is removed from the state.
    let def_ships = r.fleets.get(&def()).map_or(0, ship_count);
    assert!(att_ships < 5, "winner takes attrition too: {att_ships}");
    assert!(
        att_ships >= 3,
        "an overwhelming winner is not gutted: {att_ships}"
    );
    assert_eq!(def_ships, 0, "the lone losing ship is destroyed");
}

#[test]
fn variance_band_bounds_not_randomness() {
    let total = 40;
    let mut attacker_wins = 0;
    for i in 0..total {
        let here = SystemId::new(format!("S{i}"));
        let a = FleetId::new(format!("att{i}"));
        let d = FleetId::new(format!("def{i}"));
        let s0 = state(
            vec![
                fleet(
                    a.clone(),
                    alpha(),
                    here.clone(),
                    FleetStance::Balanced,
                    "cruiser",
                    6,
                ),
                fleet(
                    d.clone(),
                    beta(),
                    here.clone(),
                    FleetStance::Balanced,
                    "cruiser",
                    5,
                ),
            ],
            vec![system(here, None, Vec::new())],
        );
        let r = resolve_attack(s0, attack(a.clone(), on_fleet(d.clone())));
        if ship_count(&r.fleets[&a]) > ship_count(&r.fleets[&d]) {
            attacker_wins += 1;
        }
    }
    assert!(
        attacker_wins > total / 2,
        "stronger force usually wins: {attacker_wins}/{total}"
    );
    assert!(
        attacker_wins < total,
        "but not always: {attacker_wins}/{total}"
    );
}

#[test]
fn assault_captures_system_transfers_buildings_and_applies_occupation_penalty() {
    let target = system(
        sys_b(),
        Some(beta()),
        vec![
            active(0, BuildingType::Mine),
            active(1, BuildingType::ResearchLab),
        ],
    );
    let s0 = state(
        vec![fleet(
            att(),
            alpha(),
            sys_b(),
            FleetStance::Aggressive,
            "capital",
            8,
        )],
        vec![target],
    );
    let r = resolve_attack(s0, attack(att(), on_system(sys_b())));
    let captured = &r.systems[&sys_b()];
    assert_eq!(
        captured.owner,
        Some(alpha()),
        "ownership transfers to the captor"
    );
    assert_eq!(
        captured.planets[0].buildings.len(),
        2,
        "buildings transfer to the captor"
    );
    let penalty = combat_profile().combat.occupation_loyalty_penalty;
    assert!((captured.loyalty - (1.0 - penalty).max(0.0)).abs() < 1e-9);
    assert!(
        captured.loyalty < 1.0,
        "freshly captured loyalty is depressed"
    );
}

#[test]
fn failed_assault_does_not_capture() {
    let target = system(
        sys_b(),
        Some(beta()),
        vec![active(0, BuildingType::DefensePlatform)],
    );
    let s0 = state(
        vec![
            fleet(att(), alpha(), sys_b(), FleetStance::Evasive, "scout", 1),
            fleet(def(), beta(), sys_b(), FleetStance::Defensive, "capital", 6),
        ],
        vec![target],
    );
    let r = resolve_attack(s0, attack(att(), on_system(sys_b())));
    assert_eq!(
        r.systems[&sys_b()].owner,
        Some(beta()),
        "a repelled assault leaves ownership"
    );
    assert_eq!(
        r.systems[&sys_b()].loyalty,
        1.0,
        "loyalty unchanged when not captured"
    );
}

#[test]
fn neutral_system_assault_captures() {
    let neutral = system(sys_b(), None, vec![active(0, BuildingType::Mine)]);
    let s0 = state(
        vec![fleet(
            att(),
            alpha(),
            sys_b(),
            FleetStance::Aggressive,
            "capital",
            6,
        )],
        vec![neutral],
    );
    let r = resolve_attack(s0, attack(att(), on_system(sys_b())));
    assert_eq!(r.systems[&sys_b()].owner, Some(alpha()));
}

#[test]
fn system_assault_engages_the_garrison_fleet() {
    let s0 = state(
        vec![
            fleet(
                att(),
                alpha(),
                sys_b(),
                FleetStance::Aggressive,
                "capital",
                8,
            ),
            fleet(def(), beta(), sys_b(), FleetStance::Defensive, "cruiser", 2),
        ],
        vec![system(sys_b(), Some(beta()), Vec::new())],
    );
    let r = resolve_attack(s0, attack(att(), on_system(sys_b())));
    assert_eq!(
        r.systems[&sys_b()].owner,
        Some(alpha()),
        "garrison overrun, system captured"
    );
    assert!(
        r.fleets.get(&def()).map_or(0, ship_count) < 2,
        "the garrison took losses"
    );
    assert!(
        ship_count(&r.fleets[&att()]) < 8,
        "the assault fleet took attrition too"
    );
}

#[test]
fn different_battle_ids_give_independent_outcomes() {
    let (a1, d1) = (FleetId::new("a1"), FleetId::new("d1"));
    let (a2, d2) = (FleetId::new("a2"), FleetId::new("d2"));
    let (s1, s2) = (SystemId::new("X1"), SystemId::new("X2"));
    let s0 = state(
        vec![
            fleet(
                a1.clone(),
                alpha(),
                s1.clone(),
                FleetStance::Balanced,
                "cruiser",
                6,
            ),
            fleet(
                d1.clone(),
                beta(),
                s1.clone(),
                FleetStance::Balanced,
                "cruiser",
                5,
            ),
            fleet(
                a2.clone(),
                alpha(),
                s2.clone(),
                FleetStance::Balanced,
                "cruiser",
                6,
            ),
            fleet(
                d2.clone(),
                beta(),
                s2.clone(),
                FleetStance::Balanced,
                "cruiser",
                5,
            ),
        ],
        vec![system(s1, None, Vec::new()), system(s2, None, Vec::new())],
    );
    let r = resolve(
        s0,
        &[
            SubmittedAction::new(alpha(), attack(a1.clone(), on_fleet(d1.clone())), 0),
            SubmittedAction::new(alpha(), attack(a2.clone(), on_fleet(d2.clone())), 1),
        ],
    );
    let o1 = (ship_count(&r.fleets[&a1]), ship_count(&r.fleets[&d1]));
    let o2 = (ship_count(&r.fleets[&a2]), ship_count(&r.fleets[&d2]));
    assert_ne!(
        o1, o2,
        "independent battle streams produce independent outcomes"
    );
}
