//! Interdiction: blockades choke routes, raids steal a seeded share of the
//! cargo through the ledger; and both wired through the validator and the
//! full tick.

use std::collections::BTreeMap;

use stellar_engine::action::{Action, BlockadeTarget};
use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SpendLedger, SubmittedAction, interdiction};
use stellar_engine::rng::{SaltDomain, rng};
use stellar_engine::state::{
    ActiveSystem, Coords, Faction, FactionId, Fleet, FleetId, FleetStance, GameState, GameStatus,
    PhysicalResource, ResourceBundle, Route, RouteId, RouteKind, RouteStatus, Ship, SystemId,
};
use stellar_engine::testkit::resolve;
use stellar_engine::validation::validator::validate_without_network;
use stellar_engine::validation::{RejectionReason, ValidationResult};

const SEED: i64 = 42;
const TICK: i64 = 7;

fn raider() -> FactionId {
    FactionId::new("raider")
}
fn owner() -> FactionId {
    FactionId::new("owner")
}
fn hub() -> SystemId {
    SystemId::new("hub")
}
fn far() -> SystemId {
    SystemId::new("far")
}
fn other() -> SystemId {
    SystemId::new("other")
}
fn strike() -> FleetId {
    FleetId::new("strike")
}
fn r1() -> RouteId {
    RouteId::new("r1")
}
fn r2() -> RouteId {
    RouteId::new("r2")
}

fn faction(id: FactionId, stock: ResourceBundle) -> Faction {
    let name = format!("F-{id}");
    Faction::new(id, name, 0.0, stock, BTreeMap::new())
}

fn system(id: SystemId, owner: Option<FactionId>) -> ActiveSystem {
    ActiveSystem {
        name: format!("name-{id}"),
        id,
        coords: Coords::new(0, 0),
        owner,
        planets: Vec::new(),
        population: 0,
        loyalty: 1.0,
    }
}

fn route(
    id: RouteId,
    a: SystemId,
    b: SystemId,
    volume: f64,
    cargo: Vec<PhysicalResource>,
) -> Route {
    Route {
        id,
        owner: owner(),
        system_a: a,
        system_b: b,
        kind: RouteKind::Commercial,
        resources: cargo,
        volume,
        status: RouteStatus::Active,
    }
}

fn state(
    routes: Vec<Route>,
    owner_stock: ResourceBundle,
    raider_stock: ResourceBundle,
) -> GameState {
    let mut s = GameState::new(SEED, TICK, GameStatus::Running, "small-default", 1)
        .with_faction(faction(owner(), owner_stock))
        .with_faction(faction(raider(), raider_stock))
        .with_system(system(hub(), None))
        .with_system(system(far(), None))
        .with_system(system(other(), None));
    for r in routes {
        s.put_route(r);
    }
    s
}

/// The fixture profile with blockades at 75% throughput and raids stealing 50%.
fn profile() -> BalanceProfile {
    let mut p = resolve::profile();
    p.market.blockade_throughput_factor = 0.75;
    p.market.raid_steal_fraction = 0.5;
    // Routes neither earn nor cost here: these tests isolate interdiction.
    p.routes.yield_per_volume = 0.0;
    p.routes.upkeep_per_volume = ResourceBundle::ZERO;
    p
}

fn submitted(actor: FactionId, action: Action) -> Vec<SubmittedAction> {
    vec![SubmittedAction::new(actor, action, 0)]
}

fn blockade(target: BlockadeTarget) -> Action {
    Action::Blockade {
        fleet: strike(),
        target,
    }
}

fn raid() -> Action {
    Action::Raid {
        fleet: strike(),
        route_id: r1(),
    }
}

fn run(state: &mut GameState, action: Action, tick: i64, profile: &BalanceProfile) -> SpendLedger {
    let mut ledger = SpendLedger::new();
    interdiction::resolve(
        state,
        &submitted(raider(), action),
        SEED,
        tick,
        profile,
        &mut ledger,
        &mut Vec::new(),
    );
    ledger
}

fn minerals_route() -> Route {
    route(r1(), hub(), far(), 100.0, vec![PhysicalResource::Minerals])
}

#[test]
fn blockade_route_flips_it_to_blockaded() {
    let mut s = state(
        vec![minerals_route()],
        ResourceBundle::ZERO,
        ResourceBundle::ZERO,
    );
    run(
        &mut s,
        blockade(BlockadeTarget::Route { route: r1() }),
        TICK,
        &profile(),
    );
    assert_eq!(s.routes[&r1()].status, RouteStatus::Blockaded);
}

#[test]
fn blockade_system_chokes_every_route_touching_that_system() {
    let elsewhere = route(r2(), far(), other(), 100.0, vec![PhysicalResource::Food]);
    let mut s = state(
        vec![minerals_route(), elsewhere],
        ResourceBundle::ZERO,
        ResourceBundle::ZERO,
    );
    run(
        &mut s,
        blockade(BlockadeTarget::System { system: hub() }),
        TICK,
        &profile(),
    );
    assert_eq!(
        s.routes[&r1()].status,
        RouteStatus::Blockaded,
        "touches HUB"
    );
    assert_eq!(
        s.routes[&r2()].status,
        RouteStatus::Active,
        "does not touch HUB"
    );
}

#[test]
fn blockade_of_stale_route_is_safe_no_op() {
    let before = state(Vec::new(), ResourceBundle::ZERO, ResourceBundle::ZERO);
    let mut s = before.clone();
    run(
        &mut s,
        blockade(BlockadeTarget::Route { route: r1() }),
        TICK,
        &profile(),
    );
    assert_eq!(s, before);
}

#[test]
fn raid_steals_a_seeded_cargo_fraction_from_owner_to_raider() {
    let mut s = state(
        vec![minerals_route()],
        ResourceBundle::new(0.0, 1000.0, 0.0, 0.0, 0.0),
        ResourceBundle::ZERO,
    );
    let ledger = run(&mut s, raid(), TICK, &profile());

    let roll = rng(
        SEED,
        TICK,
        SaltDomain::Raid,
        SaltDomain::hash_string(r1().as_str()),
    )
    .next_double();
    let expected = 100.0 * 0.5 * roll;
    assert!(expected > 0.0, "fixture roll should be positive");
    assert!((ledger.accrued(&owner()).minerals - expected).abs() < 1e-9);
    assert!((ledger.credited_to(&raider()).minerals - expected).abs() < 1e-9);
}

#[test]
fn raid_splits_haul_evenly_across_hauled_resources() {
    let r = route(
        r1(),
        hub(),
        far(),
        100.0,
        vec![PhysicalResource::Minerals, PhysicalResource::Energy],
    );
    let mut s = state(
        vec![r],
        ResourceBundle::new(1000.0, 1000.0, 0.0, 0.0, 0.0),
        ResourceBundle::ZERO,
    );
    let ledger = run(&mut s, raid(), TICK, &profile());
    let owed = ledger.accrued(&owner());
    assert!((owed.minerals - owed.energy).abs() < 1e-9);
    assert!(owed.minerals > 0.0);
}

#[test]
fn raid_is_deterministic_for_same_seed_tick_route() {
    let mut s = state(
        vec![minerals_route()],
        ResourceBundle::new(0.0, 1000.0, 0.0, 0.0, 0.0),
        ResourceBundle::ZERO,
    );
    let a = run(&mut s.clone(), raid(), TICK, &profile());
    let b = run(&mut s, raid(), TICK, &profile());
    assert_eq!(
        a.accrued(&owner()).minerals.to_bits(),
        b.accrued(&owner()).minerals.to_bits()
    );
}

#[test]
fn raid_haul_varies_with_tick() {
    let mut s = state(
        vec![minerals_route()],
        ResourceBundle::new(0.0, 1000.0, 0.0, 0.0, 0.0),
        ResourceBundle::ZERO,
    );
    let l1 = run(&mut s.clone(), raid(), 7, &profile());
    let l2 = run(&mut s, raid(), 8, &profile());
    assert_ne!(l1.accrued(&owner()).minerals, l2.accrued(&owner()).minerals);
}

#[test]
fn raid_with_zero_steal_fraction_takes_nothing() {
    let mut s = state(
        vec![minerals_route()],
        ResourceBundle::ZERO,
        ResourceBundle::ZERO,
    );
    let ledger = run(&mut s, raid(), TICK, &resolve::profile());
    assert!(ledger.is_empty(), "no steal -> nothing escrowed");
}

// ===== wired through the validator and the full tick ========================

const WIRING_SEED: i64 = 99;
const WIRING_TICK: i64 = 3;

fn scenario(at_war: bool) -> GameState {
    let s = GameState::new(
        WIRING_SEED,
        WIRING_TICK,
        GameStatus::Running,
        "small-default",
        1,
    )
    .with_faction(faction(
        owner(),
        ResourceBundle::new(0.0, 1000.0, 0.0, 0.0, 0.0),
    ))
    .with_faction(faction(raider(), ResourceBundle::ZERO))
    .with_system(system(hub(), Some(owner())))
    .with_system(system(far(), Some(owner())))
    .with_fleet(Fleet::stationed(
        strike(),
        raider(),
        hub(),
        FleetStance::Balanced,
        vec![Ship::new("cruiser", 2)],
    ))
    .with_route(minerals_route());
    if at_war {
        s.with_war(raider(), owner(), 0).expect("war")
    } else {
        s
    }
}

fn full_tick(state: GameState, batch: &[SubmittedAction]) -> GameState {
    Resolver::resolve(state, batch, &profile(), WIRING_SEED, &LaneNetwork::empty())
}

#[test]
fn war_time_blockade_flips_route_through_the_full_tick() {
    let s = scenario(true);
    let action = blockade(BlockadeTarget::Route { route: r1() });
    assert_eq!(
        validate_without_network(&s, &raider(), &action, &profile()),
        ValidationResult::Valid
    );
    let next = full_tick(s, &submitted(raider(), action));
    assert_eq!(next.routes[&r1()].status, RouteStatus::Blockaded);
}

#[test]
fn war_time_raid_debits_owner_and_credits_raider_after_settlement() {
    let s = scenario(true);
    assert_eq!(
        validate_without_network(&s, &raider(), &raid(), &profile()),
        ValidationResult::Valid
    );
    let next = full_tick(s, &submitted(raider(), raid()));
    let raider_gain = next.factions[&raider()].stockpiles.minerals;
    let owner_loss = 1000.0 - next.factions[&owner()].stockpiles.minerals;
    assert!(raider_gain > 0.0, "raider banked stolen minerals");
    assert!((raider_gain - owner_loss).abs() < 1e-9);
}

#[test]
fn peace_time_raid_is_rejected_and_never_reaches_the_resolver() {
    let s = scenario(false);
    match validate_without_network(&s, &raider(), &raid(), &profile()) {
        ValidationResult::Rejected(r) => assert_eq!(r.code, RejectionReason::NotAtWar),
        ValidationResult::Valid => panic!("a peace-time raid must be rejected"),
    }
    let next = full_tick(s, &[]);
    assert_eq!(next.factions[&owner()].stockpiles.minerals, 1000.0);
    assert_eq!(next.routes[&r1()].status, RouteStatus::Active);
}
