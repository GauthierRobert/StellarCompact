//! Influence: accrual from capitals, monuments, trade and treaties, then decay
//! (shipped `small-default` numbers).

use std::collections::BTreeMap;

use stellar_engine::config::BalanceProfile;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, influence};
use stellar_engine::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId,
    GameState, GameStatus, PhysicalResource, Planet, PlanetId, ResourceBundle, Route, RouteId,
    RouteKind, RouteStatus, SystemId, Treaty, TreatyId, TreatyStatus, TreatyType,
};
use stellar_engine::testkit::resolve::{alpha, beta};

/// The shipped profile with the Influence rates these tests are written
/// against, so a balance pass does not move their expectations.
fn small() -> BalanceProfile {
    let mut profile = BalanceProfile::small_default();
    profile.influence.per_capital_system = 1.0;
    profile.influence.per_monument = 3.0;
    profile.influence.per_trade_volume = 0.5;
    profile.influence.per_active_treaty = 0.5;
    profile.influence.decay_rate = 0.02;
    profile
}

fn faction(id: FactionId, influence: f64) -> Faction {
    let name = format!("F-{id}");
    Faction::new(
        id,
        name,
        0.0,
        ResourceBundle::new(0.0, 0.0, 0.0, 0.0, influence),
        BTreeMap::new(),
    )
}

fn owned_system(id: &str, owner: FactionId, buildings: Vec<Building>) -> ActiveSystem {
    let planet = Planet::new(
        PlanetId::new(format!("p-{id}")),
        Biome::Terran,
        8,
        0,
        buildings,
    );
    ActiveSystem {
        id: SystemId::new(id),
        name: format!("Sys {id}"),
        coords: Coords::new(1, 1),
        owner: Some(owner),
        planets: vec![planet],
        population: 0,
        loyalty: 1.0,
    }
}

const fn active(slot: i32, building_type: BuildingType) -> Building {
    Building::new(slot, building_type, BuildingStatus::Active, 0)
}

fn empty() -> GameState {
    GameState::new(7, 3, GameStatus::Running, "small-default", 1)
}

fn route(id: &str, resource: PhysicalResource, volume: f64, status: RouteStatus) -> Route {
    Route {
        id: RouteId::new(id),
        owner: alpha(),
        system_a: SystemId::new("s1"),
        system_b: SystemId::new("s2"),
        kind: RouteKind::Commercial,
        resources: vec![resource],
        volume,
        status,
    }
}

fn treaty(id: &str, treaty_type: TreatyType, status: TreatyStatus) -> Treaty {
    Treaty {
        id: TreatyId::new(id),
        treaty_type,
        parties: vec![alpha(), beta()],
        terms: BTreeMap::new(),
        signed_tick: 1,
        expires_tick: i64::MAX,
        status,
    }
}

fn resolved(mut state: GameState) -> GameState {
    influence::resolve(&mut state, &small());
    state
}

fn influence_of(s: &GameState, id: &FactionId) -> f64 {
    s.factions[id].stockpiles.influence
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn capitals_accrue_flat_influence_per_owned_system() {
    let state = empty()
        .with_faction(faction(alpha(), 0.0))
        .with_system(owned_system("s1", alpha(), Vec::new()))
        .with_system(owned_system("s2", alpha(), Vec::new()));
    // 2 capitals x 1.0, then x 0.98 decay.
    close(influence_of(&resolved(state), &alpha()), 1.96);
}

#[test]
fn monuments_accrue_per_active_monument() {
    let buildings = vec![
        active(0, BuildingType::Monument),
        active(1, BuildingType::Monument),
        Building::new(
            2,
            BuildingType::Monument,
            BuildingStatus::UnderConstruction,
            0,
        ),
    ];
    let state = empty()
        .with_faction(faction(alpha(), 0.0))
        .with_system(owned_system("s1", alpha(), buildings));
    // 1 capital + 2 active monuments x 3.0; the one under construction earns nothing.
    close(influence_of(&resolved(state), &alpha()), 6.86);
}

#[test]
fn trade_volume_accrues_and_blockade_scales_it_down() {
    let state = empty()
        .with_faction(faction(alpha(), 0.0))
        .with_system(owned_system("s1", alpha(), Vec::new()))
        .with_route(route(
            "r-active",
            PhysicalResource::Minerals,
            10.0,
            RouteStatus::Active,
        ))
        .with_route(route(
            "r-blockaded",
            PhysicalResource::Energy,
            10.0,
            RouteStatus::Blockaded,
        ));
    close(influence_of(&resolved(state), &alpha()), 7.105);
}

#[test]
fn active_treaties_accrue_but_non_active_do_not() {
    let state = empty()
        .with_faction(faction(alpha(), 0.0))
        .with_faction(faction(beta(), 0.0))
        .with_system(owned_system("s1", alpha(), Vec::new()))
        .with_system(owned_system("s2", beta(), Vec::new()))
        .with_treaty(treaty(
            "t-active",
            TreatyType::Alliance,
            TreatyStatus::Active,
        ))
        .with_treaty(treaty(
            "t-proposed",
            TreatyType::TradePact,
            TreatyStatus::Proposed,
        ));
    let after = resolved(state);
    close(influence_of(&after, &alpha()), 1.47);
    close(influence_of(&after, &beta()), 1.47);
}

#[test]
fn decay_bleeds_an_idle_stockpile_with_no_sources() {
    let state = empty().with_faction(faction(alpha(), 100.0));
    close(influence_of(&resolved(state), &alpha()), 98.0);
}

#[test]
fn influence_is_the_only_component_touched() {
    let rich = Faction::new(
        alpha(),
        "Alpha",
        0.0,
        ResourceBundle::new(11.0, 22.0, 33.0, 44.0, 0.0),
        BTreeMap::new(),
    );
    let state = empty()
        .with_faction(rich)
        .with_system(owned_system("s1", alpha(), Vec::new()));
    let s = resolved(state).factions[&alpha()].stockpiles;
    assert_eq!(
        (s.energy, s.minerals, s.food, s.tech),
        (11.0, 22.0, 33.0, 44.0)
    );
    close(s.influence, 0.98);
}

#[test]
fn influence_step_is_wired_into_the_resolver() {
    let state = empty()
        .with_faction(faction(alpha(), 0.0))
        .with_system(owned_system("s1", alpha(), Vec::new()));
    let after = Resolver::resolve(state, &[], &small(), 7, &LaneNetwork::empty());
    close(influence_of(&after, &alpha()), 0.98);
}

#[test]
fn influence_resolution_is_deterministic_across_runs() {
    let before = empty()
        .with_faction(faction(alpha(), 42.0))
        .with_system(owned_system(
            "s1",
            alpha(),
            vec![active(0, BuildingType::Monument)],
        ))
        .with_treaty(treaty("t1", TreatyType::Alliance, TreatyStatus::Active))
        .with_route(route(
            "r1",
            PhysicalResource::Minerals,
            7.0,
            RouteStatus::Active,
        ));
    assert_eq!(
        sha256_hex(&resolved(before.clone())),
        sha256_hex(&resolved(before))
    );
}
