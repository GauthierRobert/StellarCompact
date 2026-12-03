//! Development: construction queues, the research DAG and terraforming, on the
//! shipped `small-default` numbers.

use std::collections::BTreeMap;

use stellar_engine::action::Action;
use stellar_engine::config::BalanceProfile;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SubmittedAction, development};
use stellar_engine::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId,
    GameState, GameStatus, Planet, PlanetId, ResourceBundle, SystemId, TechId, TechProgress,
    TechStatus,
};

fn alpha() -> FactionId {
    FactionId::new("alpha")
}
fn sys() -> SystemId {
    SystemId::new("sys-1")
}
fn p1() -> PlanetId {
    PlanetId::new("p-1")
}
fn small() -> BalanceProfile {
    stellar_engine::testkit::without_subsistence(BalanceProfile::small_default())
}

fn state_with(
    stock: ResourceBundle,
    planet: Planet,
    tech: BTreeMap<TechId, TechProgress>,
) -> GameState {
    let system = ActiveSystem {
        id: sys(),
        name: "Sys 1".to_owned(),
        coords: Coords::new(1, 1),
        owner: Some(alpha()),
        population: planet.population,
        planets: vec![planet],
        loyalty: 1.0,
    };
    GameState::new(7, 3, GameStatus::Running, "small-default", 1)
        .with_faction(Faction::new(alpha(), "Alpha", 0.0, stock, tech))
        .with_system(system)
}

fn resolve(before: GameState, actions: &[SubmittedAction]) -> GameState {
    let seed = before.game_seed;
    Resolver::resolve(before, actions, &small(), seed, &LaneNetwork::empty())
}

/// Resolves `ticks` ticks; the actions are submitted on the first only.
fn resolve_n(s: GameState, ticks: usize, first_tick: &[SubmittedAction]) -> GameState {
    let mut cur = resolve(s, first_tick);
    for _ in 1..ticks {
        cur = resolve(cur, &[]);
    }
    cur
}

fn alpha_of(s: &GameState) -> &Faction {
    &s.factions[&alpha()]
}
fn planet_of(s: &GameState) -> &Planet {
    &s.systems[&sys()].planets[0]
}
fn building_of(s: &GameState) -> &Building {
    &planet_of(s).buildings[0]
}

fn unlocked(keys: &[&str]) -> BTreeMap<TechId, TechProgress> {
    keys.iter()
        .map(|k| {
            let id = TechId::new(*k);
            (id.clone(), TechProgress::new(id, TechStatus::Unlocked, 0))
        })
        .collect()
}

fn build(building_type: BuildingType, order: u32) -> SubmittedAction {
    SubmittedAction::new(
        alpha(),
        Action::Build {
            planet: p1(),
            slot: 0,
            building_type,
        },
        order,
    )
}

fn research(tech: &str, order: u32) -> SubmittedAction {
    SubmittedAction::new(
        alpha(),
        Action::Research {
            tech_id: TechId::new(tech),
        },
        order,
    )
}

fn terraform(order: u32) -> SubmittedAction {
    SubmittedAction::new(alpha(), Action::Terraform { planet: p1() }, order)
}

const fn stock(e: f64, m: f64, f: f64, t: f64) -> ResourceBundle {
    ResourceBundle::new(e, m, f, t, 0.0)
}

#[test]
fn build_escrows_cost_and_completes_after_configured_build_time() {
    let bare = Planet::new(p1(), Biome::Arid, 4, 0, Vec::new());
    let before = state_with(stock(0.0, 100.0, 0.0, 0.0), bare, BTreeMap::new());

    let t1 = resolve(before, &[build(BuildingType::Mine, 0)]);
    assert_eq!(building_of(&t1).status, BuildingStatus::UnderConstruction);
    assert_eq!(
        building_of(&t1).progress,
        1,
        "progress advances the tick it is queued"
    );
    assert!(
        (alpha_of(&t1).stockpiles.minerals - 70.0).abs() < 1e-9,
        "100 - 30 cost"
    );

    let t2 = resolve(t1, &[]);
    assert_eq!(building_of(&t2).status, BuildingStatus::UnderConstruction);
    assert_eq!(building_of(&t2).progress, 2);

    let t3 = resolve(t2, &[]);
    assert_eq!(
        building_of(&t3).status,
        BuildingStatus::Active,
        "active after exactly 3 ticks"
    );
    assert_eq!(building_of(&t3).progress, 0);
}

#[test]
fn monument_takes_its_longer_configured_build_time() {
    let bare = Planet::new(p1(), Biome::Terran, 4, 0, Vec::new());
    let before = state_with(
        stock(0.0, 1000.0, 0.0, 1000.0),
        bare,
        unlocked(&["monumentalWorks", "marketNetworks"]),
    );
    let t9 = resolve_n(before, 9, &[build(BuildingType::Monument, 0)]);
    assert_eq!(
        building_of(&t9).status,
        BuildingStatus::UnderConstruction,
        "still building at tick 9"
    );
    let t10 = resolve(t9, &[]);
    assert_eq!(
        building_of(&t10).status,
        BuildingStatus::Active,
        "active at tick 10"
    );
}

#[test]
fn research_unlocks_after_configured_time_and_gates_ship_tier() {
    let bare = Planet::new(p1(), Biome::Frozen, 4, 0, Vec::new());
    let before = state_with(stock(0.0, 0.0, 0.0, 100.0), bare, BTreeMap::new());
    let corvette = TechId::new("corvetteDoctrine");
    assert!(!development::capability_unlocked(
        alpha_of(&before),
        "corvette",
        &small()
    ));

    let t1 = resolve(before, &[research("corvetteDoctrine", 0)]);
    let p = &alpha_of(&t1).tech_progress[&corvette];
    assert_eq!(p.status, TechStatus::Researching);
    assert_eq!(p.progress, 1);
    assert!(
        (alpha_of(&t1).stockpiles.tech - 60.0).abs() < 1e-9,
        "100 - 40 cost"
    );

    let t4 = resolve_n(t1, 3, &[]);
    assert_eq!(
        alpha_of(&t4).tech_progress[&corvette].status,
        TechStatus::Researching
    );
    assert_eq!(alpha_of(&t4).tech_progress[&corvette].progress, 4);

    let t5 = resolve(t4, &[]);
    assert_eq!(
        alpha_of(&t5).tech_progress[&corvette].status,
        TechStatus::Unlocked
    );
    assert!(development::capability_unlocked(
        alpha_of(&t5),
        "corvette",
        &small()
    ));
}

#[test]
fn research_prerequisite_gate_blocks_until_prereq_unlocked() {
    let bare = || Planet::new(p1(), Biome::Frozen, 4, 0, Vec::new());
    let before = state_with(stock(0.0, 0.0, 0.0, 500.0), bare(), BTreeMap::new());
    let cruiser = TechId::new("cruiserDoctrine");
    assert!(!development::prerequisites_met(
        alpha_of(&before),
        &cruiser,
        &small()
    ));

    let t1 = resolve(before, &[research("cruiserDoctrine", 0)]);
    assert!(
        !alpha_of(&t1).tech_progress.contains_key(&cruiser),
        "gated research does not start"
    );
    assert!(
        (alpha_of(&t1).stockpiles.tech - 500.0).abs() < 1e-9,
        "nothing escrowed"
    );

    let ok = state_with(
        stock(0.0, 0.0, 0.0, 500.0),
        bare(),
        unlocked(&["corvetteDoctrine"]),
    );
    assert!(development::prerequisites_met(
        alpha_of(&ok),
        &cruiser,
        &small()
    ));
    let ok_t1 = resolve(ok, &[research("cruiserDoctrine", 0)]);
    assert_eq!(
        alpha_of(&ok_t1).tech_progress[&cruiser].status,
        TechStatus::Researching
    );
    assert!(
        (alpha_of(&ok_t1).stockpiles.tech - 420.0).abs() < 1e-9,
        "cost 80 escrowed"
    );
}

fn terraformer(slot: i32) -> Building {
    Building::new(slot, BuildingType::Terraformer, BuildingStatus::Active, 0)
}

#[test]
fn terraform_advances_biome_one_step_after_configured_step_time() {
    let toxic = Planet::new(p1(), Biome::Toxic, 4, 0, vec![terraformer(0)]);
    let before = state_with(stock(1000.0, 100.0, 0.0, 100.0), toxic, BTreeMap::new());

    let t1 = resolve(before, &[terraform(0)]);
    assert_eq!(planet_of(&t1).biome, Biome::Toxic);
    assert_eq!(
        building_of(&t1).progress,
        2,
        "the order marks the step started (1) and its tick counts (2)"
    );

    let t5 = resolve_n(t1, 4, &[]);
    assert_eq!(
        planet_of(&t5).biome,
        Biome::Toxic,
        "still TOXIC after 5 of 6 ticks"
    );
    assert_eq!(building_of(&t5).progress, 6);

    let t6 = resolve(t5, &[]);
    assert_eq!(
        planet_of(&t6).biome,
        Biome::Arid,
        "one rung toward habitable after 6 ticks"
    );
    assert_eq!(building_of(&t6).progress, 0, "progress resets after a step");
}

#[test]
fn terraform_stops_when_biome_reaches_habitable_end() {
    let oceanic = Planet::new(p1(), Biome::Oceanic, 4, 0, vec![terraformer(0)]);
    let before = state_with(stock(1000.0, 0.0, 0.0, 0.0), oceanic, BTreeMap::new());
    let t = resolve_n(before, 5, &[terraform(0)]);
    assert_eq!(
        building_of(&t).progress,
        0,
        "no step available, no progress"
    );
    assert_eq!(planet_of(&t).biome, Biome::Oceanic);
}

#[test]
fn development_resolution_is_deterministic_across_runs() {
    let planet = Planet::new(p1(), Biome::Volcanic, 6, 2, vec![terraformer(1)]);
    let before = state_with(
        stock(1000.0, 1000.0, 0.0, 1000.0),
        planet,
        unlocked(&["improvedExtraction"]),
    );
    let batch = [
        build(BuildingType::Mine, 0),
        research("terraformingI", 1),
        terraform(2),
    ];
    let a = sha256_hex(&resolve(before.clone(), &batch));
    let b = sha256_hex(&resolve(before, &batch));
    assert_eq!(a, b);
}

#[test]
fn gating_tech_names_the_tech_that_unlocks_a_capability() {
    assert_eq!(
        development::gating_tech("corvette", &small()),
        Some(TechId::new("corvetteDoctrine"))
    );
    assert_eq!(development::gating_tech("noSuchCapability", &small()), None);
}
