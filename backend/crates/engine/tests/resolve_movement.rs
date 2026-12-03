//! Movement: lane travel takes the summed lane lengths, the whole journey's
//! energy is charged at launch, and hostile fleets on a contested lane intercept.

use std::collections::BTreeMap;

use stellar_engine::action::Action;
use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{PendingBattle, Resolver, SpendLedger, SubmittedAction, movement};
use stellar_engine::state::{
    ActiveSystem, Coords, Faction, FactionId, Fleet, FleetId, FleetStance, GameState, GameStatus,
    ResourceBundle, Ship, SystemId,
};
use stellar_engine::testkit::resolve::{alpha, beta, profile};

fn a() -> SystemId {
    SystemId::new("A")
}
fn b() -> SystemId {
    SystemId::new("B")
}
fn c() -> SystemId {
    SystemId::new("C")
}
fn mover() -> FleetId {
    FleetId::new("mover")
}
fn guard() -> FleetId {
    FleetId::new("guard")
}

fn lane_graph() -> LaneNetwork {
    LaneNetwork::builder()
        .add_lane(a(), b(), 2)
        .and_then(|g| g.add_lane(b(), c(), 3))
        .expect("lanes")
        .build()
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

fn stationary(id: FleetId, owner: FactionId, at: SystemId) -> Fleet {
    Fleet::stationed(
        id,
        owner,
        at,
        FleetStance::Balanced,
        vec![Ship::new("cruiser", 3)],
    )
}

fn faction(id: FactionId) -> Faction {
    let name = format!("F-{id}");
    Faction::new(
        id,
        name,
        0.0,
        ResourceBundle::new(1000.0, 1000.0, 1000.0, 1000.0, 1000.0),
        BTreeMap::new(),
    )
}

fn scenario(guard_fleet: Option<Fleet>, at_war: bool) -> GameState {
    let mut s = GameState::new(99, 0, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha()))
        .with_faction(faction(beta()))
        .with_system(system(a(), Some(alpha())))
        .with_system(system(b(), None))
        .with_system(system(c(), None))
        .with_fleet(stationary(mover(), alpha(), a()));
    if let Some(g) = guard_fleet {
        s.put_fleet(g);
    }
    if at_war {
        s = s.with_war(alpha(), beta(), 0).expect("war");
    }
    s
}

fn resolve_tick(state: GameState, batch: &[SubmittedAction]) -> GameState {
    let (seed, tick) = (state.game_seed, state.tick);
    Resolver::resolve(state, batch, &profile(), seed, &lane_graph()).with_tick(tick + 1)
}

fn move_to_c() -> Vec<SubmittedAction> {
    vec![SubmittedAction::new(
        alpha(),
        Action::MoveFleet {
            fleet: mover(),
            path: vec![b(), c()],
            destination: c(),
        },
        0,
    )]
}

/// Launches the mover on `path` and runs the sweep, like the movement step.
fn launch_and_advance(
    mut s: GameState,
    path: &[SystemId],
    profile: &BalanceProfile,
) -> Vec<PendingBattle> {
    let graph = lane_graph();
    movement::launch(
        &mut s,
        &alpha(),
        &mover(),
        path,
        &graph,
        profile,
        &mut SpendLedger::new(),
    );
    movement::advance(&mut s, &graph, profile)
}

#[test]
fn travel_arrives_after_summed_lane_ticks_and_is_deterministic() {
    let s1 = resolve_tick(scenario(None, false), &move_to_c());
    let f1 = &s1.fleets[&mover()];
    assert!(f1.en_route(), "fleet en route after launch");
    assert_eq!(
        f1.location,
        Some(a()),
        "location pins the lane origin while en route"
    );
    assert_eq!(
        f1.eta_ticks,
        Some(1),
        "one tick of the 2-tick A-B lane consumed at launch"
    );

    let s2 = resolve_tick(s1.clone(), &[]);
    let f2 = &s2.fleets[&mover()];
    assert_eq!(f2.location, Some(b()), "arrived at B, now flying B->C");
    assert_eq!(f2.eta_ticks, Some(3));

    let s3 = resolve_tick(s2, &[]);
    let s4 = resolve_tick(s3, &[]);
    let s5 = resolve_tick(s4, &[]);
    let f5 = &s5.fleets[&mover()];
    assert!(
        !f5.en_route(),
        "journey complete after the summed 2+3=5 travel ticks"
    );
    assert_eq!(f5.location, Some(c()), "parked at the destination");
    assert_eq!(f5.enroute_path, None);

    let replay = resolve_tick(scenario(None, false), &move_to_c());
    assert_eq!(replay.fleets[&mover()], s1.fleets[&mover()]);
}

#[test]
fn launch_escrows_whole_journey_energy_cost() {
    let s0 = scenario(None, false);
    let before = s0.factions[&alpha()].stockpiles.energy;
    let s1 = resolve_tick(s0, &move_to_c());
    let after = s1.factions[&alpha()].stockpiles.energy;
    assert!(
        (before - after - 2.5).abs() < 1e-9,
        "(2 + 3) lane ticks at 0.5 energy each"
    );
}

#[test]
fn launch_on_empty_network_does_not_move() {
    let s0 = scenario(None, false);
    let energy = s0.factions[&alpha()].stockpiles.energy;
    let s1 = Resolver::resolve(s0, &move_to_c(), &profile(), 99, &LaneNetwork::empty());
    assert!(!s1.fleets[&mover()].en_route());
    assert_eq!(
        s1.factions[&alpha()].stockpiles.energy,
        energy,
        "no energy charged"
    );
}

#[test]
fn interception_triggers_at_contested_lane_when_at_war() {
    let s0 = scenario(Some(stationary(guard(), beta(), b())), true);
    let battles = launch_and_advance(s0, &[b(), c()], &profile());
    assert_eq!(
        battles.len(),
        1,
        "one interception on the contested A-B lane"
    );
    let battle = &battles[0];
    assert_eq!(battle.moving_fleet, mover());
    assert_eq!(battle.moving_owner, alpha());
    assert_eq!(battle.interceptor, guard());
    assert_eq!(battle.interceptor_owner, beta());
    assert_eq!(battle.contested_lane_a, a());
    assert_eq!(battle.contested_lane_b, b());
}

#[test]
fn no_interception_when_at_peace() {
    let s0 = scenario(Some(stationary(guard(), beta(), b())), false);
    assert!(launch_and_advance(s0, &[b(), c()], &profile()).is_empty());
}

#[test]
fn no_interception_when_guard_not_on_the_lane() {
    let s0 = scenario(Some(stationary(guard(), beta(), c())), true);
    assert!(launch_and_advance(s0, &[b()], &profile()).is_empty());
}

#[test]
fn interception_disabled_by_config_suppresses_the_trigger() {
    let mut no_intercept = profile();
    no_intercept.movement.interception_enabled = false;
    let s0 = scenario(Some(stationary(guard(), beta(), b())), true);
    assert!(launch_and_advance(s0, &[b(), c()], &no_intercept).is_empty());
}

#[test]
fn battle_id_is_deterministic_for_same_tick_and_participants() {
    let s0 = scenario(Some(stationary(guard(), beta(), b())), true);
    let id1 = launch_and_advance(s0.clone(), &[b(), c()], &profile())[0].battle_id;
    let id2 = launch_and_advance(s0, &[b(), c()], &profile())[0].battle_id;
    assert_eq!(id1, id2);
}
