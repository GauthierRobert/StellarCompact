//! Production and upkeep on the shipped `small-default` numbers: yields,
//! brownout, the mine taper, deficits, attrition, population.

use std::collections::BTreeMap;

use stellar_engine::config::BalanceProfile;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::Resolver;
use stellar_engine::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId, Fleet,
    FleetId, FleetStance, GameState, GameStatus, Planet, PlanetId, ResourceBundle, Ship, SystemId,
};

fn alpha() -> FactionId {
    FactionId::new("alpha")
}
fn sys() -> SystemId {
    SystemId::new("sys-1")
}
fn fleet_id() -> FleetId {
    FleetId::new("fleet-1")
}

const fn active(slot: i32, building_type: BuildingType) -> Building {
    Building::new(slot, building_type, BuildingStatus::Active, 0)
}

fn planet(biome: Biome, pop: i64, buildings: Vec<Building>) -> Planet {
    Planet::new(PlanetId::new("p-1"), biome, 8, pop, buildings)
}

fn fleet(spec: &str, count: i32) -> Fleet {
    Fleet::stationed(
        fleet_id(),
        alpha(),
        sys(),
        FleetStance::Balanced,
        vec![Ship::new(spec, count)],
    )
}

fn state_with(stockpile: ResourceBundle, planet: Planet, fleet: Option<Fleet>) -> GameState {
    let system = ActiveSystem {
        id: sys(),
        name: "Sys 1".to_owned(),
        coords: Coords::new(1, 1),
        owner: Some(alpha()),
        population: planet.population,
        planets: vec![planet],
        loyalty: 1.0,
    };
    let mut s = GameState::new(7, 3, GameStatus::Running, "small-default", 1)
        .with_faction(Faction::new(
            alpha(),
            "Alpha",
            0.0,
            stockpile,
            BTreeMap::new(),
        ))
        .with_system(system);
    if let Some(f) = fleet {
        s.put_fleet(f);
    }
    s
}

fn resolve(before: GameState) -> GameState {
    let seed = before.game_seed;
    Resolver::resolve(
        before,
        &[],
        &stellar_engine::testkit::without_subsistence(BalanceProfile::small_default()),
        seed,
        &LaneNetwork::empty(),
    )
}

fn stock_of(s: &GameState) -> ResourceBundle {
    s.factions[&alpha()].stockpiles
}
fn planet_of(s: &GameState) -> &Planet {
    &s.systems[&sys()].planets[0]
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

const fn all(v: f64) -> ResourceBundle {
    ResourceBundle::new(v, v, v, v, v)
}

#[test]
fn surplus_produces_and_grows_population() {
    let p = planet(
        Biome::Terran,
        4,
        vec![active(0, BuildingType::Farm), active(1, BuildingType::Mine)],
    );
    let after = resolve(state_with(all(100.0), p, None));
    let s = stock_of(&after);
    close(s.energy, 98.0);
    close(s.minerals, 101.4);
    close(s.food, 105.6);
    assert_eq!(planet_of(&after).population, 5, "population grows by 1");
}

#[test]
fn population_is_capped_by_base_cap_plus_buildings() {
    let p = planet(Biome::Terran, 8, vec![active(0, BuildingType::Farm)]);
    let after = resolve(state_with(all(100.0), p, None));
    assert_eq!(planet_of(&after).population, 8, "population stays at cap");
}

#[test]
fn deficit_floors_stockpile_and_attrites_fleet() {
    let p = planet(Biome::Frozen, 0, vec![active(0, BuildingType::Mine)]);
    let after = resolve(state_with(
        ResourceBundle::ZERO,
        p,
        Some(fleet("corvette", 10)),
    ));
    let s = stock_of(&after);
    close(s.energy, 0.0);
    close(s.food, 0.0);
    close(s.minerals, 0.5);
    assert_eq!(
        after.fleets[&fleet_id()].ships[0].count,
        9,
        "fleet attrites under deficit"
    );
}

fn mines(n: i32) -> Vec<Building> {
    (0..n)
        .map(|slot| active(slot, BuildingType::Mine))
        .collect()
}

#[test]
fn mine_taper_engages_past_soft_cap_and_bounds_per_planet_mine_yield() {
    let after = resolve(state_with(
        all(1000.0),
        planet(Biome::Volcanic, 0, mines(5)),
        None,
    ));
    let s = stock_of(&after);
    close(s.energy, 995.0);
    close(s.minerals, 1018.75);
}

#[test]
fn mines_within_soft_cap_are_not_tapered() {
    let after = resolve(state_with(
        all(1000.0),
        planet(Biome::Volcanic, 0, mines(3)),
        None,
    ));
    close(stock_of(&after).minerals, 1015.0);
}

fn arid_mine_and_farm() -> Planet {
    planet(
        Biome::Arid,
        0,
        vec![active(0, BuildingType::Mine), active(1, BuildingType::Farm)],
    )
}

#[test]
fn energy_deficit_browns_out_all_production() {
    let stock = ResourceBundle::new(0.0, 100.0, 100.0, 0.0, 0.0);
    let after = resolve(state_with(stock, arid_mine_and_farm(), None));
    let s = stock_of(&after);
    close(s.energy, 0.0);
    close(s.minerals, 102.0);
    close(s.food, 100.5);
}

#[test]
fn energy_surplus_produces_full_output_no_brownout() {
    let stock = ResourceBundle::new(100.0, 100.0, 100.0, 0.0, 0.0);
    let after = resolve(state_with(stock, arid_mine_and_farm(), None));
    let s = stock_of(&after);
    close(s.energy, 98.0);
    close(s.minerals, 104.0);
    close(s.food, 101.0);
}

#[test]
fn no_negative_balance_even_with_large_upkeep() {
    let p = planet(Biome::Desert, 0, vec![active(0, BuildingType::SolarArray)]);
    let after = resolve(state_with(
        ResourceBundle::ZERO,
        p,
        Some(fleet("capital", 50)),
    ));
    let s = stock_of(&after);
    assert!(
        s.energy >= 0.0
            && s.minerals >= 0.0
            && s.food >= 0.0
            && s.tech >= 0.0
            && s.influence >= 0.0
    );
}

#[test]
fn famine_shrinks_population_on_food_deficit() {
    let p = planet(Biome::Arid, 10, vec![active(0, BuildingType::Mine)]);
    let stock = ResourceBundle::new(100.0, 100.0, 0.0, 100.0, 0.0);
    let after = resolve(state_with(stock, p, Some(fleet("corvette", 20))));
    assert_eq!(
        planet_of(&after).population,
        5,
        "famine halves the population"
    );
}

#[test]
fn idle_and_under_construction_buildings_neither_produce_nor_consume() {
    let p = planet(
        Biome::Terran,
        0,
        vec![
            Building::new(0, BuildingType::Farm, BuildingStatus::Idle, 0),
            Building::new(1, BuildingType::Mine, BuildingStatus::UnderConstruction, 0),
        ],
    );
    let after = resolve(state_with(all(100.0), p, None));
    let s = stock_of(&after);
    close(s.energy, 100.0);
    close(s.minerals, 100.0);
    close(s.food, 100.0);
    let mine = planet_of(&after)
        .buildings
        .iter()
        .find(|b| b.building_type == BuildingType::Mine)
        .expect("mine");
    assert_eq!(mine.status, BuildingStatus::UnderConstruction);
    assert_eq!(mine.progress, 1);
}

#[test]
fn economy_resolution_is_deterministic_across_runs() {
    let p = planet(
        Biome::Terran,
        4,
        vec![active(0, BuildingType::Farm), active(1, BuildingType::Mine)],
    );
    let before = state_with(all(50.0), p, Some(fleet("corvette", 7)));
    assert_eq!(
        sha256_hex(&resolve(before.clone())),
        sha256_hex(&resolve(before))
    );
}
