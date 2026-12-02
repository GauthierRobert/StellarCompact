//! Espionage: seeded success and detection rolls, the four operations'
//! effects, counter-intelligence, and the cost paid win or lose.

use std::collections::BTreeMap;

use stellar_engine::action::{Action, EspionageOperation};
use stellar_engine::config::BalanceProfile;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SpendLedger, SubmittedAction, espionage};
use stellar_engine::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId,
    GameState, GameStatus, Planet, PlanetId, ResourceBundle, SystemId, TechId, TechProgress,
    TechStatus,
};
use stellar_engine::testkit::table;

const SEED: i64 = 1234;
const TICK: i64 = 7;

fn spy() -> FactionId {
    FactionId::new("spy")
}
fn mark() -> FactionId {
    FactionId::new("mark")
}
fn sys() -> SystemId {
    SystemId::new("sys-mark")
}
fn small() -> BalanceProfile {
    BalanceProfile::small_default()
}

const fn rich() -> ResourceBundle {
    ResourceBundle::new(1000.0, 1000.0, 1000.0, 1000.0, 1000.0)
}

fn unlocked(id: &str) -> BTreeMap<TechId, TechProgress> {
    let id = TechId::new(id);
    BTreeMap::from([(id.clone(), TechProgress::new(id, TechStatus::Unlocked, 0))])
}

fn rich_mark() -> Faction {
    Faction::new(mark(), "Mark", 0.0, rich(), BTreeMap::new())
}

fn rich_spy() -> Faction {
    Faction::new(spy(), "Spy", 0.0, rich(), BTreeMap::new())
}

fn state_with(spy: Faction, mark: Faction) -> GameState {
    GameState::new(SEED, TICK, GameStatus::Running, "small-default", 1)
        .with_faction(spy)
        .with_faction(mark)
}

/// The spy, the mark, and the mark's one system: a 10-pop arid world with an
/// active mine.
fn base_state(mark_faction: Faction) -> GameState {
    let mine = Building::new(0, BuildingType::Mine, BuildingStatus::Active, 3);
    let planet = Planet::new(PlanetId::new("p-mark-1"), Biome::Arid, 3, 10, vec![mine]);
    state_with(rich_spy(), mark_faction).with_system(ActiveSystem {
        id: sys(),
        name: "Mark Prime".to_owned(),
        coords: Coords::new(1, 1),
        owner: Some(mark()),
        planets: vec![planet],
        population: 10,
        loyalty: 1.0,
    })
}

fn force(v: f64) -> BTreeMap<String, f64> {
    table([
        ("scout", v),
        ("stealIntel", v),
        ("sabotage", v),
        ("inciteUnrest", v),
    ])
}

fn espionage_profile(success: f64, detection: f64) -> BalanceProfile {
    let mut p = small();
    p.espionage.success_base = force(success);
    p.espionage.detection_base = force(detection);
    p.espionage.cost = table([
        ("scout", ResourceBundle::new(0.0, 0.0, 0.0, 5.0, 10.0)),
        ("stealIntel", ResourceBundle::new(0.0, 0.0, 0.0, 15.0, 25.0)),
        ("sabotage", ResourceBundle::new(0.0, 0.0, 0.0, 10.0, 20.0)),
        (
            "inciteUnrest",
            ResourceBundle::new(0.0, 0.0, 0.0, 5.0, 30.0),
        ),
    ]);
    p.espionage.counter_intel_tech = "intelligenceAgency".to_owned();
    p.espionage.counter_intel_success_penalty = 0.5;
    p.espionage.counter_intel_detection_bonus = 0.2;
    p.espionage.steal_resource_fraction = 0.2;
    p.espionage.unrest_population_loss = 2;
    p.espionage.unrest_loyalty_loss = 0.2;
    p
}

fn counter_intel_profile(
    success: f64,
    success_penalty: f64,
    detection: f64,
    detection_bonus: f64,
) -> BalanceProfile {
    let mut p = espionage_profile(0.0, 0.0);
    p.espionage.success_base = table([("scout", success)]);
    p.espionage.detection_base = table([("scout", detection)]);
    p.espionage.cost = BTreeMap::new();
    p.espionage.counter_intel_success_penalty = success_penalty;
    p.espionage.counter_intel_detection_bonus = detection_bonus;
    p
}

fn submit(op: EspionageOperation) -> Vec<SubmittedAction> {
    vec![SubmittedAction::new(
        spy(),
        Action::Espionage {
            target: mark(),
            operation_type: op,
        },
        0,
    )]
}

fn run(
    mut state: GameState,
    profile: &BalanceProfile,
    op: EspionageOperation,
    seed: i64,
    tick: i64,
) -> GameState {
    // The step only records costs and loot; settle them as the resolver would.
    let mut ledger = SpendLedger::new();
    espionage::resolve(&mut state, &submit(op), seed, tick, profile, &mut ledger);
    ledger.settle_into(&mut state);
    state
}

fn run_one(state: GameState, profile: &BalanceProfile, op: EspionageOperation) -> GameState {
    run(state, profile, op, SEED, TICK)
}

#[test]
fn scout_success_reveals_target_intel_to_actor() {
    let next = run_one(
        base_state(rich_mark()),
        &espionage_profile(1.0, 0.0),
        EspionageOperation::Scout,
    );
    assert!(next.factions[&mark()].revealed_intel.contains(&spy()));
    assert_eq!(next.factions[&spy()].reputation, 0.0);
}

#[test]
fn scout_failure_reveals_nothing() {
    let next = run_one(
        base_state(rich_mark()),
        &espionage_profile(0.0, 0.0),
        EspionageOperation::Scout,
    );
    assert!(!next.factions[&mark()].revealed_intel.contains(&spy()));
}

#[test]
fn steal_intel_success_transfers_a_tech() {
    let hydroponics = TechId::new("hydroponics");
    let mark_faction = Faction::new(mark(), "Mark", 0.0, rich(), unlocked("hydroponics"));
    let next = run_one(
        base_state(mark_faction),
        &espionage_profile(1.0, 0.0),
        EspionageOperation::StealIntel,
    );
    assert_eq!(
        next.factions[&spy()]
            .tech_progress
            .get(&hydroponics)
            .map(|p| p.status),
        Some(TechStatus::Unlocked)
    );
    assert_eq!(
        next.factions[&mark()].tech_progress[&hydroponics].status,
        TechStatus::Unlocked
    );
}

#[test]
fn steal_intel_falls_back_to_resources_when_no_tech_to_steal() {
    let profile = espionage_profile(1.0, 0.0);
    let poor_mark = Faction::new(
        mark(),
        "Mark",
        0.0,
        ResourceBundle::new(0.0, 0.0, 0.0, 0.0, 100.0),
        BTreeMap::new(),
    );
    // The spy holds exactly the operation's cost (15 Tech, 25 Influence).
    let cost = profile.espionage.cost["stealIntel"];
    let spy_with_cost = Faction::new(spy(), "Spy", 0.0, cost, BTreeMap::new());
    let next = run_one(
        state_with(spy_with_cost, poor_mark),
        &profile,
        EspionageOperation::StealIntel,
    );
    let fraction = profile.espionage.steal_resource_fraction;
    assert!((next.factions[&mark()].stockpiles.influence - 100.0 * (1.0 - fraction)).abs() < 1e-9);
    assert!((next.factions[&spy()].stockpiles.influence - 100.0 * fraction).abs() < 1e-9);
}

#[test]
fn sabotage_success_idles_an_active_building() {
    let next = run_one(
        base_state(rich_mark()),
        &espionage_profile(1.0, 0.0),
        EspionageOperation::Sabotage,
    );
    let b = &next.systems[&sys()].planets[0].buildings[0];
    assert_eq!(b.status, BuildingStatus::Idle);
    assert_eq!(b.building_type, BuildingType::Mine);
}

#[test]
fn sabotage_failure_leaves_buildings_active() {
    let next = run_one(
        base_state(rich_mark()),
        &espionage_profile(0.0, 0.0),
        EspionageOperation::Sabotage,
    );
    assert_eq!(
        next.systems[&sys()].planets[0].buildings[0].status,
        BuildingStatus::Active
    );
}

#[test]
fn incite_unrest_success_reduces_population_and_loyalty() {
    let profile = espionage_profile(1.0, 0.0);
    let next = run_one(
        base_state(rich_mark()),
        &profile,
        EspionageOperation::InciteUnrest,
    );
    let struck = &next.systems[&sys()];
    assert_eq!(
        struck.population,
        10 - profile.espionage.unrest_population_loss
    );
    assert!((struck.loyalty - (1.0 - profile.espionage.unrest_loyalty_loss)).abs() < 1e-9);
}

#[test]
fn detected_operation_docks_reputation_by_configured_penalty() {
    let profile = espionage_profile(0.0, 1.0);
    let next = run_one(
        base_state(rich_mark()),
        &profile,
        EspionageOperation::Sabotage,
    );
    let penalty = profile.diplomacy.reputation.espionage_detected_penalty;
    assert!((next.factions[&spy()].reputation + penalty).abs() < 1e-9);
}

#[test]
fn undetected_operation_leaves_reputation_untouched() {
    let next = run_one(
        base_state(rich_mark()),
        &espionage_profile(1.0, 0.0),
        EspionageOperation::Scout,
    );
    assert_eq!(next.factions[&spy()].reputation, 0.0);
}

fn guarded_mark() -> Faction {
    Faction::new(mark(), "Mark", 0.0, rich(), unlocked("intelligenceAgency"))
}

#[test]
fn counter_intel_tech_suppresses_success_that_would_otherwise_land() {
    let profile = counter_intel_profile(0.5, 0.5, 0.0, 0.0);
    let mut any_plain_succeeded = false;
    for seed in 0..50 {
        let guarded = run(
            base_state(guarded_mark()),
            &profile,
            EspionageOperation::Scout,
            seed,
            TICK,
        );
        assert!(
            !guarded.factions[&mark()].revealed_intel.contains(&spy()),
            "counter-intel drives effective success to 0 (seed {seed})"
        );
        let plain = run(
            base_state(rich_mark()),
            &profile,
            EspionageOperation::Scout,
            seed,
            TICK,
        );
        any_plain_succeeded |= plain.factions[&mark()].revealed_intel.contains(&spy());
    }
    assert!(
        any_plain_succeeded,
        "at 0.5 odds the unprotected scout lands for some seed"
    );
}

#[test]
fn counter_intel_tech_raises_detection_odds() {
    let profile = counter_intel_profile(1.0, 0.0, 0.0, 1.0);
    let next = run_one(
        base_state(guarded_mark()),
        &profile,
        EspionageOperation::Scout,
    );
    let penalty = profile.diplomacy.reputation.espionage_detected_penalty;
    assert!((next.factions[&spy()].reputation + penalty).abs() < 1e-9);
}

#[test]
fn cost_is_escrowed_win_or_lose() {
    let profile = small();
    let mut ledger = SpendLedger::new();
    let mut state = base_state(rich_mark());
    espionage::resolve(
        &mut state,
        &submit(EspionageOperation::StealIntel),
        SEED,
        TICK,
        &profile,
        &mut ledger,
    );
    let accrued = ledger.accrued(&spy());
    let cost = profile.espionage.cost["stealIntel"];
    assert!((accrued.influence - cost.influence).abs() < 1e-9);
    assert!((accrued.tech - cost.tech).abs() < 1e-9);
}

#[test]
fn end_to_end_through_resolver_settles_the_cost() {
    let profile = small();
    let next = Resolver::resolve(
        base_state(rich_mark()),
        &submit(EspionageOperation::Scout),
        &profile,
        SEED,
        &LaneNetwork::empty(),
    );
    let cost = profile.espionage.cost["scout"];
    let decayed = 1000.0 * (1.0 - profile.influence.decay_rate);
    assert!((next.factions[&spy()].stockpiles.influence - (decayed - cost.influence)).abs() < 1e-6);
}

#[test]
fn same_seed_tick_op_produces_identical_state() {
    let profile = espionage_profile(0.5, 0.5);
    let a = run_one(
        base_state(rich_mark()),
        &profile,
        EspionageOperation::Sabotage,
    );
    let b = run_one(
        base_state(rich_mark()),
        &profile,
        EspionageOperation::Sabotage,
    );
    assert_eq!(sha256_hex(&a), sha256_hex(&b));
}

#[test]
fn tick_participates_in_the_seeded_stream() {
    let profile = espionage_profile(0.5, 0.5);
    let (mut saw_detected, mut saw_undetected) = (false, false);
    for tick in 0..30 {
        let state = state_with(rich_spy(), rich_mark()).with_tick(tick);
        let next = run(state, &profile, EspionageOperation::Scout, SEED, tick);
        if next.factions[&spy()].reputation < 0.0 {
            saw_detected = true;
        } else {
            saw_undetected = true;
        }
    }
    assert!(
        saw_detected && saw_undetected,
        "the detection roll moves with the tick"
    );
}

#[test]
fn self_target_is_a_no_op() {
    let profile = espionage_profile(1.0, 1.0);
    let before = base_state(rich_mark());
    let mut state = before.clone();
    let mut ledger = SpendLedger::new();
    let self_op = vec![SubmittedAction::new(
        spy(),
        Action::Espionage {
            target: spy(),
            operation_type: EspionageOperation::Scout,
        },
        0,
    )];
    espionage::resolve(&mut state, &self_op, SEED, TICK, &profile, &mut ledger);
    assert_eq!(state, before, "a self-targeted op changes nothing");
}
