//! The mechanics added after the Java-parity port, each pinned to its rule in
//! `docs/game-design`: shipyards, directed trade and book orders, trade
//! routes, paid terraforming, victory hold timers, colony costs and growth,
//! capture strength, the treaty-break cap, sabotage repair, seeded attrition
//! rounding and nomad elimination.
//!
//! Every test runs the whole tick through [`Resolver::resolve_audited`] on the
//! shipped `small-default` profile (a knob is changed only where the test says
//! so), so the numbers asserted here are the shipped ones.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]

use std::collections::BTreeMap;

use stellar_engine::action::{Action, AttackTarget, BlockadeTarget, EspionageOperation};
use stellar_engine::config::{BalanceProfile, VictoryKind};
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{PublicEvent, Resolver, SubmittedAction};
use stellar_engine::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId, Fleet,
    FleetId, FleetStance, GameState, GameStatus, MarketOrderId, MarketSide, PhysicalResource,
    Planet, PlanetId, ResourceBundle, RouteKind, RouteStatus, Ship, ShipBuildId, SystemId, Treaty,
    TreatyId, TreatyStatus, TreatyType, VictoryHold,
};
use stellar_engine::validation::validator::validate;
use stellar_engine::validation::{RejectionReason, ValidationResult};

const SEED: i64 = 0x5EED_CAFE;

fn a() -> FactionId {
    FactionId::new("alpha")
}
fn b() -> FactionId {
    FactionId::new("beta")
}
fn c() -> FactionId {
    FactionId::new("gamma")
}
fn sys(name: &str) -> SystemId {
    SystemId::new(name)
}
fn planet_id(system: &str) -> PlanetId {
    PlanetId::new(format!("{system}-p"))
}
/// The shipped profile, minus the per-system subsistence yield and the storage
/// cap (pinned in their own tests below), so each test's stockpile arithmetic
/// shows only the rule it is about.
fn small() -> BalanceProfile {
    stellar_engine::testkit::without_subsistence(BalanceProfile::small_default())
}
fn stock(e: f64, m: f64, f: f64, t: f64) -> ResourceBundle {
    ResourceBundle::new(e, m, f, t, 0.0)
}
fn rich() -> ResourceBundle {
    stock(1000.0, 1000.0, 1000.0, 1000.0)
}
fn active(slot: i32, kind: BuildingType) -> Building {
    Building::new(slot, kind, BuildingStatus::Active, 0)
}

fn faction(id: FactionId, stockpiles: ResourceBundle) -> Faction {
    let name = format!("F-{id}");
    Faction::new(id, name, 0.0, stockpiles, BTreeMap::new())
}

/// A one-planet system; the planet is `{name}-p`, terran, 6 slots.
fn system(name: &str, owner: Option<FactionId>, buildings: Vec<Building>) -> ActiveSystem {
    system_with(name, owner, Biome::Terran, 0, buildings)
}

fn system_with(
    name: &str,
    owner: Option<FactionId>,
    biome: Biome,
    population: i64,
    buildings: Vec<Building>,
) -> ActiveSystem {
    ActiveSystem {
        id: sys(name),
        name: name.to_owned(),
        coords: Coords::new(0, 0),
        owner,
        planets: vec![Planet::new(
            planet_id(name),
            biome,
            6,
            population,
            buildings,
        )],
        population,
        loyalty: 1.0,
    }
}

fn fleet(id: &str, owner: FactionId, at: &str, ships: Vec<Ship>) -> Fleet {
    Fleet::stationed(
        FleetId::new(id),
        owner,
        sys(at),
        FleetStance::Balanced,
        ships,
    )
}

fn treaty(id: &str, kind: TreatyType, x: FactionId, y: FactionId, expires: i64) -> Treaty {
    Treaty {
        id: TreatyId::new(id),
        treaty_type: kind,
        parties: vec![x, y],
        terms: BTreeMap::new(),
        signed_tick: 0,
        expires_tick: expires,
        status: TreatyStatus::Active,
    }
}

fn world() -> GameState {
    GameState::new(SEED, 10, GameStatus::Running, "small-default", 1)
}

fn by(actor: FactionId, action: Action) -> SubmittedAction {
    SubmittedAction::new(actor, action, 0)
}

/// Resolves one tick, checks the ledger conserves resources, advances the tick.
fn tick(
    state: GameState,
    batch: &[SubmittedAction],
    profile: &BalanceProfile,
    lanes: &LaneNetwork,
) -> (GameState, Vec<PublicEvent>) {
    let now = state.tick;
    let before: f64 = state
        .factions
        .values()
        .map(|f| physical(f.stockpiles))
        .sum();
    let audit = Resolver::resolve_audited(state, batch, profile, SEED, lanes);
    let flows = audit.ledger.flows();
    let after = &audit.result.state;
    after.validate_strict().expect("strict invariants");
    let total: f64 = after
        .factions
        .values()
        .map(|f| physical(f.stockpiles))
        .sum();
    let shortfall: f64 = after
        .factions
        .keys()
        .map(|id| physical(audit.ledger.shortfall(id, ResourceBundle::ZERO)))
        .sum();
    // With a zero shortfall (no test here overdraws), the books must balance.
    if shortfall == 0.0 {
        let expected = before + physical(flows.minted()) - physical(flows.burned());
        assert!(
            (total - expected).abs() < 1e-6,
            "conservation: {total} vs {expected}"
        );
    }
    (audit.result.state.with_tick(now + 1), audit.result.events)
}

fn physical(b: ResourceBundle) -> f64 {
    b.energy + b.minerals + b.food + b.tech
}

fn run(
    mut state: GameState,
    ticks: usize,
    profile: &BalanceProfile,
    lanes: &LaneNetwork,
) -> (GameState, Vec<PublicEvent>) {
    let mut events = Vec::new();
    for _ in 0..ticks {
        let (next, mut e) = tick(state, &[], profile, lanes);
        state = next;
        events.append(&mut e);
    }
    (state, events)
}

fn no_lanes() -> LaneNetwork {
    LaneNetwork::empty()
}

fn kinds(events: &[PublicEvent]) -> Vec<&'static str> {
    events.iter().map(PublicEvent::event_type).collect()
}

fn code(result: &ValidationResult) -> Option<RejectionReason> {
    result.code()
}

/// A profile with no economy noise: no upkeep, no victory, no elimination.
fn quiet() -> BalanceProfile {
    let mut p = small();
    p.resources.upkeep.clear();
    p.victory.condition_enabled = false;
    p.victory.elimination_enabled = false;
    p
}

// ===== 1. BuildFleet =====

fn yard_world(stockpiles: ResourceBundle) -> GameState {
    world()
        .with_faction(faction(a(), stockpiles))
        .with_faction(faction(b(), rich()))
        .with_system(system(
            "home",
            Some(a()),
            vec![active(0, BuildingType::Shipyard)],
        ))
        .with_system(system("far", Some(b()), Vec::new()))
}

fn build(spec: &str) -> Action {
    Action::BuildFleet {
        system: sys("home"),
        ship_spec: spec.to_owned(),
    }
}

#[test]
fn a_ship_is_paid_up_front_built_over_its_time_and_founds_a_fleet() {
    let p = quiet();
    let cost = p.shipyard.cost_of("scout");
    let ticks = p.shipyard.build_ticks_of("scout");
    assert_eq!((cost.energy, cost.minerals, ticks), (10.0, 30.0, 2));

    let state = yard_world(stock(100.0, 100.0, 0.0, 0.0));
    assert!(validate(&state, &a(), &build("scout"), &p, &no_lanes()).is_valid());
    let (t1, _) = tick(state, &[by(a(), build("scout"))], &p, &no_lanes());
    let alpha = &t1.factions[&a()];
    assert_eq!(
        (alpha.stockpiles.energy, alpha.stockpiles.minerals),
        (90.0, 70.0)
    );
    let id = ShipBuildId::new("ship:alpha:10:0");
    assert_eq!(
        t1.ship_builds[&id].remaining_ticks, 1,
        "the order's tick counts"
    );
    assert!(t1.fleets.is_empty(), "nothing launched yet");

    let (t2, _) = tick(t1, &[], &p, &no_lanes());
    assert!(t2.ship_builds.is_empty());
    let launched = &t2.fleets[&FleetId::new("fleet:alpha:10:0")];
    assert_eq!(launched.owner, a());
    assert_eq!(launched.location, Some(sys("home")));
    assert_eq!(launched.ships, vec![Ship::new("scout", 1)]);
}

#[test]
fn a_finished_hull_joins_the_lowest_id_fleet_parked_at_the_yard() {
    let p = quiet();
    let state = yard_world(rich())
        .with_fleet(fleet("z-guard", a(), "home", vec![Ship::new("scout", 2)]))
        .with_fleet(fleet(
            "a-guard",
            a(),
            "home",
            vec![Ship::new("freighter", 1)],
        ));
    let (t1, _) = tick(state, &[by(a(), build("scout"))], &p, &no_lanes());
    let (t2, _) = tick(t1, &[], &p, &no_lanes());
    assert_eq!(t2.fleets.len(), 2, "no new fleet");
    assert_eq!(
        t2.fleets[&FleetId::new("a-guard")].ships,
        vec![Ship::new("freighter", 1), Ship::new("scout", 1)]
    );
}

#[test]
fn the_yard_has_limited_berths_and_needs_the_cost_and_the_tech() {
    let p = quiet();
    let state = yard_world(rich());
    let orders: Vec<SubmittedAction> = (0..4)
        .map(|i| SubmittedAction::new(a(), build("scout"), i))
        .collect();
    let (t1, _) = tick(state, &orders, &p, &no_lanes());
    assert_eq!(
        t1.ship_builds.len(),
        usize::try_from(p.shipyard.max_queue_per_system).unwrap()
    );
    assert_eq!(
        code(&validate(&t1, &a(), &build("scout"), &p, &no_lanes())),
        Some(RejectionReason::NoFreeSlot)
    );

    let poor = yard_world(stock(5.0, 5.0, 0.0, 0.0));
    assert_eq!(
        code(&validate(&poor, &a(), &build("scout"), &p, &no_lanes())),
        Some(RejectionReason::InsufficientResources)
    );
    let (unpaid, _) = tick(poor, &[by(a(), build("scout"))], &p, &no_lanes());
    assert!(
        unpaid.ship_builds.is_empty(),
        "unaffordable: nothing queued"
    );

    let locked = yard_world(rich());
    assert_eq!(
        code(&validate(
            &locked,
            &a(),
            &build("corvette"),
            &p,
            &no_lanes()
        )),
        Some(RejectionReason::TechPrereqMissing)
    );
    let (still, _) = tick(locked, &[by(a(), build("corvette"))], &p, &no_lanes());
    assert!(still.ship_builds.is_empty(), "gated: nothing queued");
}

#[test]
fn a_captured_yard_scraps_its_hulls_and_a_sabotaged_one_pauses() {
    let p = quiet();
    let (mut t1, _) = tick(
        yard_world(rich()),
        &[by(a(), build("scout"))],
        &p,
        &no_lanes(),
    );

    let mut sabotaged = t1.clone();
    sabotaged.systems.get_mut(&sys("home")).unwrap().planets[0].buildings[0].status =
        BuildingStatus::Idle;
    let mut no_repair = p.clone();
    no_repair.espionage.sabotage_repair_ticks = 0;
    let (paused, _) = run(sabotaged, 3, &no_repair, &no_lanes());
    assert_eq!(paused.ship_builds.len(), 1, "the hull waits for the yard");
    assert!(paused.fleets.is_empty());

    t1.systems.get_mut(&sys("home")).unwrap().owner = Some(b());
    let (lost, _) = tick(t1, &[], &p, &no_lanes());
    assert!(lost.ship_builds.is_empty(), "scrapped with the yard");
    assert!(lost.fleets.is_empty(), "and never launched");
}

#[test]
fn at_the_fleet_cap_a_finished_hull_waits_in_dock() {
    let mut p = quiet();
    p.shipyard.max_fleets_per_faction = 1;
    let state =
        yard_world(rich()).with_fleet(fleet("away", a(), "far", vec![Ship::new("scout", 1)]));
    assert_eq!(
        code(&validate(&state, &a(), &build("scout"), &p, &no_lanes())),
        Some(RejectionReason::NoFreeSlot)
    );
    // Queued while under the cap, finished while over it.
    let mut under = state.clone();
    under.fleets.clear();
    let (mut t1, _) = tick(under, &[by(a(), build("scout"))], &p, &no_lanes());
    t1.put_fleet(fleet("away", a(), "far", vec![Ship::new("scout", 1)]));
    let (docked, _) = run(t1, 3, &p, &no_lanes());
    assert_eq!(docked.ship_builds.len(), 1);
    assert_eq!(docked.fleets.len(), 1);
    // A fleet parks at the yard: the hull joins it.
    let mut home = docked;
    home.fleets.get_mut(&FleetId::new("away")).unwrap().location = Some(sys("home"));
    let (joined, _) = tick(home, &[], &p, &no_lanes());
    assert!(joined.ship_builds.is_empty());
    assert_eq!(
        joined.fleets[&FleetId::new("away")].ships,
        vec![Ship::new("scout", 2)]
    );
}

// ===== 2. Trade =====

fn trade_world() -> GameState {
    world()
        .with_faction(faction(a(), stock(100.0, 100.0, 0.0, 0.0)))
        .with_faction(faction(b(), stock(100.0, 0.0, 50.0, 0.0)))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system("far", Some(b()), Vec::new()))
}

fn propose(give: ResourceBundle, receive: ResourceBundle, expires_in: Option<i32>) -> Action {
    Action::ProposeTrade {
        to: b(),
        give,
        receive,
        expires_in,
    }
}

fn offer_id() -> MarketOrderId {
    MarketOrderId::new("offer:alpha:beta:10:0")
}

#[test]
fn an_accepted_offer_moves_both_bundles_and_earns_both_sides_standing() {
    let p = quiet();
    let give = stock(0.0, 40.0, 0.0, 0.0);
    let receive = stock(0.0, 0.0, 30.0, 0.0);
    let (t1, e1) = tick(
        trade_world(),
        &[by(a(), propose(give, receive, None))],
        &p,
        &no_lanes(),
    );
    assert!(e1.is_empty(), "an offer is private");
    let offer = &t1.trade_offers[&offer_id()];
    assert_eq!((offer.from.clone(), offer.to.clone()), (a(), b()));
    assert_eq!(
        offer.expires_tick,
        10 + i64::from(p.trade.offer_default_ticks)
    );
    assert_eq!(
        t1.factions[&a()].stockpiles.minerals,
        100.0,
        "nothing reserved"
    );

    let accept = Action::AcceptTrade {
        offer_id: offer_id(),
    };
    assert!(validate(&t1, &b(), &accept, &p, &no_lanes()).is_valid());
    assert_eq!(
        code(&validate(&t1, &a(), &accept, &p, &no_lanes())),
        Some(RejectionReason::NotOwned),
        "only the addressee accepts"
    );
    let (t2, e2) = tick(t1, &[by(b(), accept)], &p, &no_lanes());
    assert!(t2.trade_offers.is_empty());
    let (alpha, beta) = (&t2.factions[&a()], &t2.factions[&b()]);
    assert_eq!(
        (alpha.stockpiles.minerals, alpha.stockpiles.food),
        (60.0, 30.0)
    );
    assert_eq!(
        (beta.stockpiles.minerals, beta.stockpiles.food),
        (40.0, 20.0)
    );
    assert_eq!(alpha.reputation, p.trade.reputation_gain_per_trade);
    assert_eq!(beta.reputation, p.trade.reputation_gain_per_trade);
    assert_eq!(
        e2,
        vec![PublicEvent::TradeCompleted {
            proposer: a(),
            acceptor: b(),
            tick: 11
        }]
    );
}

#[test]
fn an_offer_can_be_declined_withdrawn_or_left_to_expire() {
    let p = quiet();
    let offer = propose(
        stock(0.0, 10.0, 0.0, 0.0),
        stock(0.0, 0.0, 5.0, 0.0),
        Some(2),
    );
    let (open, _) = tick(trade_world(), &[by(a(), offer)], &p, &no_lanes());
    assert_eq!(open.trade_offers[&offer_id()].expires_tick, 12);

    let decline = Action::DeclineTrade {
        offer_id: offer_id(),
    };
    let (declined, _) = tick(open.clone(), &[by(b(), decline)], &p, &no_lanes());
    assert!(declined.trade_offers.is_empty());

    let withdraw = Action::WithdrawTrade {
        offer_id: offer_id(),
    };
    assert_eq!(
        code(&validate(&open, &b(), &withdraw, &p, &no_lanes())),
        Some(RejectionReason::NotOwned)
    );
    let (withdrawn, _) = tick(open.clone(), &[by(a(), withdraw)], &p, &no_lanes());
    assert!(withdrawn.trade_offers.is_empty());

    // Open through tick 12, dropped when tick 13 begins.
    let (t12, _) = run(open, 2, &p, &no_lanes());
    assert_eq!(t12.tick, 13);
    assert_eq!(t12.trade_offers.len(), 1);
    assert_eq!(
        code(&validate(
            &t12,
            &b(),
            &Action::AcceptTrade {
                offer_id: offer_id()
            },
            &p,
            &no_lanes()
        )),
        Some(RejectionReason::OfferExpired)
    );
    let (t13, _) = tick(t12, &[], &p, &no_lanes());
    assert!(t13.trade_offers.is_empty());
}

#[test]
fn an_offer_the_proposer_can_no_longer_back_is_void_and_costs_it_standing() {
    let p = quiet();
    let offer = propose(stock(0.0, 80.0, 0.0, 0.0), stock(0.0, 0.0, 5.0, 0.0), None);
    let (mut open, _) = tick(trade_world(), &[by(a(), offer)], &p, &no_lanes());
    open.factions.get_mut(&a()).unwrap().stockpiles.minerals = 10.0;
    let accept = by(
        b(),
        Action::AcceptTrade {
            offer_id: offer_id(),
        },
    );
    let (after, events) = tick(open, &[accept], &p, &no_lanes());
    assert!(after.trade_offers.is_empty(), "void");
    assert!(events.is_empty());
    assert_eq!(
        after.factions[&a()].reputation,
        -p.trade.reputation_penalty_failed_delivery
    );
    assert_eq!(after.factions[&b()].stockpiles.food, 50.0, "nothing moved");
}

#[test]
fn an_acceptor_who_cannot_pay_changes_nothing_and_the_offer_stays_open() {
    let p = quiet();
    let offer = propose(
        stock(0.0, 10.0, 0.0, 0.0),
        stock(0.0, 0.0, 500.0, 0.0),
        None,
    );
    let (open, _) = tick(trade_world(), &[by(a(), offer)], &p, &no_lanes());
    let accept = Action::AcceptTrade {
        offer_id: offer_id(),
    };
    assert_eq!(
        code(&validate(&open, &b(), &accept, &p, &no_lanes())),
        Some(RejectionReason::InsufficientResources)
    );
    let (after, events) = tick(open, &[by(b(), accept)], &p, &no_lanes());
    assert_eq!(after.trade_offers.len(), 1);
    assert!(events.is_empty());
    assert_eq!(after.factions[&a()].reputation, 0.0);
}

#[test]
fn offers_are_capped_deduplicated_and_never_carry_influence() {
    let p = quiet();
    let state = trade_world();
    let influence = Action::ProposeTrade {
        to: b(),
        give: ResourceBundle::new(0.0, 0.0, 0.0, 0.0, 5.0),
        receive: stock(1.0, 0.0, 0.0, 0.0),
        expires_in: None,
    };
    assert_eq!(
        code(&validate(&state, &a(), &influence, &p, &no_lanes())),
        Some(RejectionReason::Malformed)
    );
    let (none, _) = tick(state.clone(), &[by(a(), influence)], &p, &no_lanes());
    assert!(none.trade_offers.is_empty());

    let same = propose(stock(0.0, 1.0, 0.0, 0.0), stock(1.0, 0.0, 0.0, 0.0), None);
    let twice = [
        SubmittedAction::new(a(), same.clone(), 0),
        SubmittedAction::new(a(), same.clone(), 1),
    ];
    let (one, _) = tick(state.clone(), &twice, &p, &no_lanes());
    assert_eq!(
        one.trade_offers.len(),
        1,
        "an identical open offer is ignored"
    );
    assert_eq!(
        code(&validate(&one, &a(), &same, &p, &no_lanes())),
        Some(RejectionReason::Malformed)
    );

    let many: Vec<SubmittedAction> = (0..20_u32)
        .map(|i| {
            SubmittedAction::new(
                a(),
                propose(
                    stock(0.0, f64::from(i + 1), 0.0, 0.0),
                    stock(1.0, 0.0, 0.0, 0.0),
                    None,
                ),
                i,
            )
        })
        .collect();
    let (capped, _) = tick(state, &many, &p, &no_lanes());
    assert_eq!(
        capped.trade_offers.len(),
        usize::try_from(p.trade.max_open_offers_per_faction).unwrap()
    );
}

fn order(side: MarketSide, quantity: f64, price: f64) -> Action {
    Action::PlaceOrder {
        hub: sys("home"),
        side,
        resource: PhysicalResource::Minerals,
        quantity,
        price,
        expires_in: None,
    }
}

#[test]
fn placed_orders_reach_the_book_and_cross_at_the_resting_price() {
    let p = quiet();
    let mut state =
        trade_world().with_treaty(treaty("pact", TreatyType::TradePact, a(), b(), i64::MAX));
    state.systems.get_mut(&sys("home")).unwrap().planets[0]
        .buildings
        .push(active(0, BuildingType::MarketHub));

    let sell = order(MarketSide::Sell, 20.0, 2.0);
    assert!(validate(&state, &a(), &sell, &p, &no_lanes()).is_valid());
    let (t1, _) = tick(state.clone(), &[by(a(), sell)], &p, &no_lanes());
    let resting = MarketOrderId::new("order:alpha:10:0");
    assert_eq!(t1.market_orders[&resting].quantity, 20.0);
    assert_eq!(
        t1.market_orders[&resting].expires_tick,
        10 + i64::from(p.trade.order_default_ticks)
    );

    // Beta may trade at alpha's hub through the pact; it crosses the ask.
    let buy = order(MarketSide::Buy, 15.0, 3.0);
    assert!(validate(&t1, &b(), &buy, &p, &no_lanes()).is_valid());
    let (t2, _) = tick(t1, &[by(b(), buy)], &p, &no_lanes());
    assert_eq!(t2.market_orders[&resting].quantity, 5.0);
    let (alpha, beta) = (&t2.factions[&a()], &t2.factions[&b()]);
    assert_eq!(alpha.stockpiles.minerals, 85.0);
    assert_eq!(beta.stockpiles.minerals, 15.0);
    assert_eq!(
        alpha.stockpiles.energy, 130.0,
        "15 units at the resting 2.0"
    );
    assert_eq!(beta.stockpiles.energy, 70.0);

    // The owner cancels the remainder.
    let cancel = Action::WithdrawTrade {
        offer_id: resting.clone(),
    };
    assert!(validate(&t2, &a(), &cancel, &p, &no_lanes()).is_valid());
    let (t3, _) = tick(t2, &[by(a(), cancel)], &p, &no_lanes());
    let (t4, _) = tick(t3, &[], &p, &no_lanes());
    assert!(!t4.market_orders.contains_key(&resting));

    // No hub, no pact, the currency itself, or nothing to back it: rejected.
    let mut no_pact = state.clone();
    no_pact.treaties.clear();
    assert_eq!(
        code(&validate(
            &no_pact,
            &b(),
            &order(MarketSide::Buy, 1.0, 1.0),
            &p,
            &no_lanes()
        )),
        Some(RejectionReason::NotOwned)
    );
    let energy = Action::PlaceOrder {
        hub: sys("home"),
        side: MarketSide::Sell,
        resource: PhysicalResource::Energy,
        quantity: 1.0,
        price: 1.0,
        expires_in: None,
    };
    assert_eq!(
        code(&validate(&state, &a(), &energy, &p, &no_lanes())),
        Some(RejectionReason::Malformed)
    );
    assert_eq!(
        code(&validate(
            &state,
            &a(),
            &order(MarketSide::Sell, 5000.0, 1.0),
            &p,
            &no_lanes()
        )),
        Some(RejectionReason::InsufficientResources)
    );
}

// ===== 3. Routes =====

fn lanes() -> LaneNetwork {
    LaneNetwork::builder()
        .add_lane(sys("home"), sys("colony"), 1)
        .unwrap()
        .add_lane(sys("colony"), sys("far"), 1)
        .unwrap()
        .add_lane(sys("far"), sys("deep"), 1)
        .unwrap()
        .build()
}

fn route_world() -> GameState {
    world()
        .with_faction(faction(a(), rich()))
        .with_faction(faction(b(), rich()))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system("colony", Some(a()), Vec::new()))
        .with_system(system("far", Some(b()), Vec::new()))
        .with_system(system("deep", Some(b()), Vec::new()))
}

fn open_route(x: &str, y: &str, volume: f64) -> Action {
    Action::EstablishRoute {
        system_a: sys(x),
        system_b: sys(y),
        kind: RouteKind::Commercial,
        resources: vec![PhysicalResource::Minerals, PhysicalResource::Food],
        volume,
    }
}

#[test]
fn a_route_costs_its_setup_then_yields_every_tick() {
    let p = quiet();
    let action = open_route("home", "colony", 10.0);
    assert!(validate(&route_world(), &a(), &action, &p, &lanes()).is_valid());
    let (t1, e1) = tick(route_world(), &[by(a(), action.clone())], &p, &lanes());
    assert_eq!(kinds(&e1), vec!["RouteEstablished"]);
    let route = t1.routes.values().next().unwrap();
    assert_eq!(route.id.as_str(), "route:alpha:colony:home");
    assert_eq!(route.status, RouteStatus::Active);

    // Setup 10 x (2 E, 6 M); the founding tick already pays out:
    // 10 x 0.5 = 5, split over two resources; upkeep 10 x 0.1 E.
    let s = t1.factions[&a()].stockpiles;
    assert!((s.energy - (1000.0 - 20.0 - 1.0)).abs() < 1e-9);
    assert!((s.minerals - (1000.0 - 60.0 + 2.5)).abs() < 1e-9);
    assert!((s.food - 1002.5).abs() < 1e-9);

    let (t2, _) = tick(t1.clone(), &[], &p, &lanes());
    let s2 = t2.factions[&a()].stockpiles;
    assert!((s2.minerals - s.minerals - 2.5).abs() < 1e-9);
    assert!((s2.energy - s.energy + 1.0).abs() < 1e-9);

    // One route slot without a market hub; the same pair cannot be doubled.
    assert_eq!(
        code(&validate(&t1, &a(), &action, &p, &lanes())),
        Some(RejectionReason::Malformed)
    );
    let mut third = t1.clone();
    third.put_system(system("extra", Some(a()), Vec::new()));
    let lanes3 = LaneNetwork::builder()
        .add_lane(sys("home"), sys("extra"), 1)
        .unwrap()
        .build();
    assert_eq!(
        code(&validate(
            &third,
            &a(),
            &open_route("home", "extra", 1.0),
            &p,
            &lanes3
        )),
        Some(RejectionReason::NoFreeSlot)
    );
}

#[test]
fn a_route_needs_a_lane_and_friendly_ends() {
    let p = quiet();
    let state = route_world();
    assert_eq!(
        code(&validate(
            &state,
            &a(),
            &open_route("home", "far", 5.0),
            &p,
            &lanes()
        )),
        Some(RejectionReason::NotOwned),
        "beta is no trade partner"
    );
    let (none, events) = tick(
        state.clone(),
        &[by(a(), open_route("home", "far", 5.0))],
        &p,
        &lanes(),
    );
    assert!(none.routes.is_empty() && events.is_empty());

    let allied = state.with_treaty(treaty("pact", TreatyType::TradePact, a(), b(), i64::MAX));
    assert_eq!(
        code(&validate(
            &allied,
            &a(),
            &open_route("home", "far", 5.0),
            &p,
            &lanes()
        )),
        Some(RejectionReason::NoPath),
        "home and far are two lanes apart"
    );
    assert!(
        validate(
            &allied,
            &a(),
            &open_route("colony", "far", 5.0),
            &p,
            &lanes()
        )
        .is_valid()
    );

    // The partner earns its share; the route is suspended when the pact ends.
    let (t1, _) = tick(
        allied,
        &[by(a(), open_route("colony", "far", 10.0))],
        &p,
        &lanes(),
    );
    let beta = t1.factions[&b()].stockpiles;
    assert!((beta.minerals - 1001.25).abs() < 1e-9, "half of 2.5");
    let mut ended = t1;
    ended.treaties.clear();
    let (t2, _) = tick(ended, &[], &p, &lanes());
    assert_eq!(
        t2.routes.values().next().unwrap().status,
        RouteStatus::Suspended
    );
    assert_eq!(t2.factions[&b()].stockpiles.minerals, beta.minerals);
    // ... and resumes with a new pact.
    let renewed = t2.with_treaty(treaty("pact2", TreatyType::Alliance, a(), b(), i64::MAX));
    let (t3, _) = tick(renewed, &[], &p, &lanes());
    assert_eq!(
        t3.routes.values().next().unwrap().status,
        RouteStatus::Active
    );
}

#[test]
fn a_blockade_chokes_a_route_while_the_hostile_fleet_stays() {
    let p = quiet();
    let (t1, _) = tick(
        route_world(),
        &[by(a(), open_route("home", "colony", 10.0))],
        &p,
        &lanes(),
    );
    let route_id = t1.routes.keys().next().unwrap().clone();
    let at_war = t1
        .with_fleet(fleet("raiders", b(), "colony", vec![Ship::new("scout", 3)]))
        .with_war(a(), b(), 10)
        .unwrap();
    let blockade = Action::Blockade {
        fleet: FleetId::new("raiders"),
        target: BlockadeTarget::Route {
            route: route_id.clone(),
        },
    };
    let before = at_war.factions[&a()].stockpiles.minerals;
    let (t2, e2) = tick(at_war, &[by(b(), blockade)], &p, &lanes());
    assert_eq!(kinds(&e2), vec!["RouteBlockaded"]);
    assert_eq!(t2.routes[&route_id].status, RouteStatus::Blockaded);
    // 75% choked: a quarter of the 2.5 gets through.
    assert!((t2.factions[&a()].stockpiles.minerals - before - 0.625).abs() < 1e-9);

    // Sustained by presence, with no further order and no further event.
    let (t3, e3) = tick(t2, &[], &p, &lanes());
    assert_eq!(t3.routes[&route_id].status, RouteStatus::Blockaded);
    assert!(e3.is_empty());

    // The fleet leaves strike range: the blockade lifts on its own.
    let mut gone = t3;
    gone.fleets
        .get_mut(&FleetId::new("raiders"))
        .unwrap()
        .location = Some(sys("deep"));
    let (t4, _) = tick(gone, &[], &p, &lanes());
    assert_eq!(t4.routes[&route_id].status, RouteStatus::Active);
}

#[test]
fn a_raid_steals_from_the_owner_and_a_lost_route_is_dropped() {
    let p = quiet();
    let (t1, _) = tick(
        route_world(),
        &[by(a(), open_route("home", "colony", 10.0))],
        &p,
        &lanes(),
    );
    let route_id = t1.routes.keys().next().unwrap().clone();
    let at_war = t1
        .with_fleet(fleet("raiders", b(), "colony", vec![Ship::new("scout", 3)]))
        .with_war(a(), b(), 10)
        .unwrap();
    let raid = Action::Raid {
        fleet: FleetId::new("raiders"),
        route_id: route_id.clone(),
    };
    assert!(validate(&at_war, &b(), &raid, &p, &lanes()).is_valid());
    let beta_before = physical(at_war.factions[&b()].stockpiles);
    let (t2, e2) = tick(at_war, &[by(b(), raid)], &p, &lanes());
    assert_eq!(kinds(&e2), vec!["RouteRaided"]);
    let haul = physical(t2.factions[&b()].stockpiles) - beta_before;
    assert!(haul > 0.0 && haul <= 10.0 * p.market.raid_steal_fraction);

    // Alpha loses both endpoints: the route is gone.
    let mut lost = t2;
    for name in ["home", "colony"] {
        lost.systems.get_mut(&sys(name)).unwrap().owner = Some(b());
    }
    let (t3, _) = tick(lost, &[], &p, &lanes());
    assert!(t3.routes.is_empty());
}

// ===== 4. Terraform =====

#[test]
fn terraforming_is_ordered_paid_timed_and_announced() {
    let p = quiet();
    let step = p.construction.build_times["terraformerStep"];
    let cost = p.construction.terraform_step_cost;
    assert!(cost.energy > 0.0);
    let state = world()
        .with_faction(faction(a(), rich()))
        .with_system(system_with(
            "home",
            Some(a()),
            Biome::Toxic,
            0,
            vec![active(0, BuildingType::Terraformer)],
        ));
    let order = Action::Terraform {
        planet: planet_id("home"),
    };

    // No order, no progress: the terraformer does not run by itself.
    let (idle, _) = run(
        state.clone(),
        usize::try_from(step).unwrap() + 2,
        &p,
        &no_lanes(),
    );
    assert_eq!(idle.systems[&sys("home")].planets[0].biome, Biome::Toxic);

    assert!(validate(&state, &a(), &order, &p, &no_lanes()).is_valid());
    let (t1, _) = tick(state.clone(), &[by(a(), order.clone())], &p, &no_lanes());
    let paid = t1.factions[&a()].stockpiles;
    assert_eq!(paid.energy, 1000.0 - cost.energy);
    assert_eq!(paid.minerals, 1000.0 - cost.minerals);
    assert_eq!(
        code(&validate(&t1, &a(), &order, &p, &no_lanes())),
        Some(RejectionReason::Malformed),
        "one step at a time"
    );
    let (again, _) = tick(t1.clone(), &[by(a(), order.clone())], &p, &no_lanes());
    assert_eq!(
        again.factions[&a()].stockpiles.energy,
        paid.energy,
        "a second order mid-step is not charged"
    );

    let (almost, events) = run(t1, usize::try_from(step).unwrap() - 2, &p, &no_lanes());
    assert_eq!(almost.systems[&sys("home")].planets[0].biome, Biome::Toxic);
    assert!(events.is_empty());
    let (done, events) = tick(almost, &[], &p, &no_lanes());
    assert_eq!(done.systems[&sys("home")].planets[0].biome, Biome::Arid);
    assert_eq!(
        events,
        vec![PublicEvent::PlanetTerraformed {
            faction: a(),
            system: sys("home"),
            tick: 10 + i64::from(step) - 1,
        }]
    );
    // Free for the next rung; an unaffordable step is refused.
    assert!(validate(&done, &a(), &order, &p, &no_lanes()).is_valid());
    let mut poor = done;
    poor.factions.get_mut(&a()).unwrap().stockpiles = ResourceBundle::ZERO;
    assert_eq!(
        code(&validate(&poor, &a(), &order, &p, &no_lanes())),
        Some(RejectionReason::InsufficientResources)
    );
    let (unpaid, _) = run(poor, usize::try_from(step).unwrap() + 1, &p, &no_lanes());
    assert_eq!(unpaid.systems[&sys("home")].planets[0].biome, Biome::Arid);
}

// ===== 5. Victory =====

fn victory_profile(kind: VictoryKind) -> BalanceProfile {
    let mut p = small();
    p.resources.upkeep.clear();
    p.victory.active = kind;
    p
}

fn three_way() -> GameState {
    let mut state = world()
        .with_faction(faction(a(), rich()))
        .with_faction(faction(b(), rich()))
        .with_faction(faction(c(), rich()));
    for (name, owner) in [
        ("a1", a()),
        ("a2", a()),
        ("a3", a()),
        ("b1", b()),
        ("c1", c()),
    ] {
        state.put_system(system(name, Some(owner), Vec::new()));
    }
    state
}

#[test]
fn domination_must_be_held_for_its_hold_ticks() {
    let p = victory_profile(VictoryKind::Domination);
    let hold = i64::from(p.victory.domination.hold_ticks);
    assert!(hold > 0, "the shipped profile has a domination hold");

    // 3 of 5 systems = 60%: the hold starts, nobody wins yet.
    let (t1, e1) = tick(three_way(), &[], &p, &no_lanes());
    assert_eq!(
        e1,
        vec![PublicEvent::VictoryImminent {
            leader: a(),
            tick: 10
        }]
    );
    assert_eq!(t1.status, GameStatus::Running);
    assert_eq!(
        t1.victory_holds[VictoryHold::CONDITION],
        VictoryHold {
            holders: vec![a()],
            since_tick: 10
        }
    );

    // Losing the share resets the hold; regaining it starts a fresh one.
    let mut slipped = t1.clone();
    slipped.systems.get_mut(&sys("a3")).unwrap().owner = Some(b());
    let (t2, _) = tick(slipped, &[], &p, &no_lanes());
    assert!(t2.victory_holds.is_empty());
    let mut regained = t2;
    regained.systems.get_mut(&sys("a3")).unwrap().owner = Some(a());
    let (t3, e3) = tick(regained, &[], &p, &no_lanes());
    assert_eq!(kinds(&e3), vec!["VictoryImminent"]);
    assert_eq!(t3.victory_holds[VictoryHold::CONDITION].since_tick, 12);

    // Held: the win lands exactly `hold` ticks after the hold began.
    let (late, events) = run(t1, usize::try_from(hold).unwrap() - 1, &p, &no_lanes());
    assert!(events.is_empty());
    assert_eq!(late.status, GameStatus::Running);
    let (won, events) = tick(late, &[], &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::VictoryAchieved {
            winner: a(),
            tick: 10 + hold
        }]
    );
    assert_eq!(won.status, GameStatus::Concluded);
    assert!(won.victory_holds.is_empty());
}

#[test]
fn wonder_and_ascension_read_their_hold_timers() {
    let mut p = victory_profile(VictoryKind::Wonder);
    p.victory.wonder.stages = 1;
    p.victory.wonder.hold_ticks = 3;
    let mut state = three_way();
    state.systems.get_mut(&sys("b1")).unwrap().planets[0]
        .buildings
        .push(active(0, BuildingType::Monument));
    let (t3, events) = run(state, 3, &p, &no_lanes());
    assert_eq!(kinds(&events), vec!["VictoryImminent"]);
    assert_eq!(t3.status, GameStatus::Running);
    let (won, events) = tick(t3, &[], &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::VictoryAchieved {
            winner: b(),
            tick: 13
        }]
    );
    assert_eq!(won.status, GameStatus::Concluded);

    let mut asc = victory_profile(VictoryKind::Ascension);
    asc.kardashev.ascension_required_tier = 0;
    asc.kardashev.ascension_hold_ticks = 2;
    let (t2, events) = run(three_way(), 2, &asc, &no_lanes());
    assert_eq!(kinds(&events), vec!["VictoryImminent"]);
    assert_eq!(t2.status, GameStatus::Running);
    let (_, events) = tick(t2, &[], &asc, &no_lanes());
    assert_eq!(kinds(&events), vec!["VictoryAchieved"]);
}

#[test]
fn the_influence_leader_wins_by_holding_the_top_spot() {
    let mut p = victory_profile(VictoryKind::Economic);
    p.influence.decay_rate = 0.0;
    p.influence.per_capital_system = 0.0;
    p.victory.economic.influence_target = 1000.0;
    p.victory.economic.or_top_for_ticks = 4;
    p.victory.economic.or_top_min_share = 0.5;
    let with_influence = |alpha: f64, beta: f64| {
        let mut state = three_way();
        state.factions.get_mut(&a()).unwrap().stockpiles.influence = alpha;
        state.factions.get_mut(&b()).unwrap().stockpiles.influence = beta;
        state
    };

    // Below the minimum share, or tied: no streak.
    let (low, _) = run(with_influence(400.0, 100.0), 6, &p, &no_lanes());
    assert_eq!(low.status, GameStatus::Running);
    assert!(low.victory_holds.is_empty());
    let (tied, _) = run(with_influence(600.0, 600.0), 6, &p, &no_lanes());
    assert_eq!(tied.status, GameStatus::Running);

    // The lead is announced once, on the tick it starts.
    let (t4, events) = run(with_influence(600.0, 550.0), 4, &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::VictoryImminent {
            leader: a(),
            tick: 10
        }]
    );
    assert_eq!(
        t4.victory_holds[VictoryHold::INFLUENCE_TOP].holders,
        vec![a()]
    );
    // A new leader restarts the clock and is announced in turn.
    let mut overtaken = t4.clone();
    overtaken
        .factions
        .get_mut(&b())
        .unwrap()
        .stockpiles
        .influence = 700.0;
    let (t5, events) = tick(overtaken, &[], &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::VictoryImminent {
            leader: b(),
            tick: 14
        }]
    );
    assert_eq!(
        t5.victory_holds[VictoryHold::INFLUENCE_TOP],
        VictoryHold {
            holders: vec![b()],
            since_tick: 14
        }
    );
    let (won, events) = tick(t4, &[], &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::VictoryAchieved {
            winner: a(),
            tick: 14
        }]
    );
    assert_eq!(won.status, GameStatus::Concluded);

    // Reaching the target outright still wins at once.
    let (_, events) = tick(with_influence(1000.0, 0.0), &[], &p, &no_lanes());
    assert_eq!(kinds(&events), vec!["VictoryAchieved"]);
}

#[test]
fn the_last_faction_standing_wins_at_once_under_any_condition() {
    for kind in [
        VictoryKind::Domination,
        VictoryKind::Economic,
        VictoryKind::Diplomatic,
        VictoryKind::Wonder,
        VictoryKind::Ascension,
        VictoryKind::Survival,
    ] {
        let mut p = victory_profile(kind);
        // Out of reach on its own: only the last-standing rule can fire.
        p.victory.domination.system_pct = 1.0;
        p.victory.domination.hold_ticks = 50;
        // Alpha takes beta's only world this tick.
        let state = world()
            .with_faction(faction(a(), rich()))
            .with_faction(faction(b(), rich()))
            .with_system(system("a1", Some(a()), Vec::new()))
            .with_system(system("b1", Some(b()), Vec::new()))
            .with_system(system("free", None, Vec::new()))
            .with_fleet(fleet("force", a(), "b1", vec![Ship::new("corvette", 2)]))
            .with_war(a(), b(), 1)
            .unwrap();
        let (after, events) = tick(state, &[by(a(), assault("force", "b1"))], &p, &no_lanes());
        assert_eq!(
            events[events.len() - 2..],
            [
                PublicEvent::FactionEliminated {
                    faction: b(),
                    tick: 10
                },
                PublicEvent::VictoryAchieved {
                    winner: a(),
                    tick: 10
                },
            ],
            "{kind:?}"
        );
        assert_eq!(after.status, GameStatus::Concluded);
    }
}

// ===== 6. Colonies =====

fn colony_world(stockpiles: ResourceBundle) -> GameState {
    world()
        .with_faction(faction(a(), stockpiles))
        .with_faction(faction(b(), rich()))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system("far", Some(b()), Vec::new()))
        .with_system(system("free", None, Vec::new()))
        .with_fleet(fleet("ark", a(), "free", vec![Ship::new("freighter", 1)]))
}

fn colonise() -> Action {
    Action::Colonize {
        planet: planet_id("free"),
        via_fleet: FleetId::new("ark"),
    }
}

#[test]
fn a_colony_costs_resources_starts_populated_and_grows() {
    let p = quiet();
    let cost = p.colonisation.cost;
    assert!(physical(cost) > 0.0);

    let poor = colony_world(stock(1.0, 1.0, 1.0, 0.0));
    assert_eq!(
        code(&validate(&poor, &a(), &colonise(), &p, &no_lanes())),
        Some(RejectionReason::InsufficientResources)
    );
    let (unfounded, events) = tick(poor, &[by(a(), colonise())], &p, &no_lanes());
    assert_eq!(unfounded.systems[&sys("free")].owner, None);
    assert!(events.is_empty());

    let state = colony_world(rich());
    assert!(validate(&state, &a(), &colonise(), &p, &no_lanes()).is_valid());
    let (t1, events) = tick(state, &[by(a(), colonise())], &p, &no_lanes());
    assert_eq!(kinds(&events), vec!["ColonyFounded"]);
    let colony = &t1.systems[&sys("free")];
    assert_eq!(colony.owner, Some(a()));
    let s = t1.factions[&a()].stockpiles;
    assert_eq!(s.minerals, 1000.0 - cost.minerals);
    assert_eq!(s.food, 1000.0 - cost.food);
    // Founded (step 7) before production (step 9): the settlers already grew.
    let starter = p.colonisation.starter_population;
    assert_eq!(colony.planets[0].population, starter + 1);
    assert_eq!(colony.population, starter + 1);

    let (grown, _) = run(t1, 10, &p, &no_lanes());
    assert_eq!(
        grown.systems[&sys("free")].planets[0].population,
        p.population.base_cap,
        "a fed colony grows to its cap"
    );
}

#[test]
fn an_empty_fed_world_is_no_longer_stuck_at_zero_population() {
    let p = quiet();
    let state = world()
        .with_faction(faction(a(), rich()))
        .with_system(system("home", Some(a()), Vec::new()));
    let (grown, _) = run(state.clone(), 3, &p, &no_lanes());
    assert_eq!(grown.systems[&sys("home")].planets[0].population, 3);

    let mut legacy = p;
    legacy.colonisation.min_growth_per_tick = 0;
    let (stuck, _) = run(state, 3, &legacy, &no_lanes());
    assert_eq!(
        stuck.systems[&sys("home")].planets[0].population,
        0,
        "floor((0 + 1) x 0.25) = 0: the trap the growth floor removes"
    );
}

fn assault(fleet_id: &str, target: &str) -> Action {
    Action::Attack {
        fleet: FleetId::new(fleet_id),
        target: AttackTarget::System {
            system: sys(target),
        },
    }
}

#[test]
fn taking_an_undefended_system_needs_a_combat_capable_force() {
    let p = quiet();
    let min = p.combat.capture_min_attack_power;
    assert_eq!(min, 3.0, "one corvette");
    let with_force = |ships: Vec<Ship>| {
        colony_world(rich())
            .with_fleet(fleet("force", a(), "far", ships))
            .with_war(a(), b(), 1)
            .unwrap()
    };
    for (ships, takes) in [
        (vec![Ship::new("freighter", 5)], false),
        (vec![Ship::new("scout", 1)], false),
        (vec![Ship::new("scout", 5)], false),
        (vec![Ship::new("scout", 6)], true),
        (vec![Ship::new("corvette", 1)], true),
    ] {
        let label = format!("{ships:?}");
        let (after, events) = tick(
            with_force(ships),
            &[by(a(), assault("force", "far"))],
            &p,
            &no_lanes(),
        );
        let owner = after.systems[&sys("far")].owner.clone();
        if takes {
            assert_eq!(owner, Some(a()), "{label}");
            assert!(kinds(&events).contains(&"SystemCaptured"), "{label}");
        } else {
            assert_eq!(owner, Some(b()), "{label}");
            assert!(!kinds(&events).contains(&"SystemCaptured"), "{label}");
            assert!(kinds(&events).contains(&"BattleResolved"), "{label}");
        }
    }
}

// ===== 7. The rest =====

#[test]
fn breaking_an_open_ended_treaty_costs_a_capped_penalty() {
    let p = quiet();
    let cap = f64::from(p.diplomacy.reputation.break_penalty_max_ticks);
    assert!(cap > 0.0);
    let rate = p.diplomacy.reputation.penalty_break_treaty;
    let weight = p.diplomacy.treaty_enforcement["nonAggression"];
    let broken = |expires: i64| {
        let state =
            trade_world().with_treaty(treaty("nap", TreatyType::NonAggression, a(), b(), expires));
        let action = Action::BreakTreaty {
            treaty_id: TreatyId::new("nap"),
        };
        let (after, _) = tick(state, &[by(a(), action)], &p, &no_lanes());
        after.factions[&a()].reputation
    };
    assert_eq!(broken(i64::MAX), -rate * weight * cap, "open-ended: capped");
    assert_eq!(broken(10_000), -rate * weight * cap, "long: capped");
    assert_eq!(broken(14), -rate * weight * 4.0, "4 ticks left: as before");

    let mut uncapped = quiet();
    uncapped.diplomacy.reputation.break_penalty_max_ticks = 0;
    let state = trade_world().with_treaty(treaty("nap", TreatyType::NonAggression, a(), b(), 1010));
    let action = Action::BreakTreaty {
        treaty_id: TreatyId::new("nap"),
    };
    let (after, _) = tick(state, &[by(a(), action)], &uncapped, &no_lanes());
    assert_eq!(after.factions[&a()].reputation, -rate * weight * 1000.0);
}

#[test]
fn a_sabotaged_building_is_repaired_after_the_configured_ticks() {
    let p = quiet();
    let repair = usize::try_from(p.espionage.sabotage_repair_ticks).unwrap();
    assert!(repair > 0);
    let mut idle = Building::new(0, BuildingType::Mine, BuildingStatus::Idle, 0);
    idle.progress = 0;
    let state = world()
        .with_faction(faction(a(), rich()))
        .with_system(system("home", Some(a()), vec![idle]));
    let status = |s: &GameState| s.systems[&sys("home")].planets[0].buildings[0].status;

    let (almost, _) = run(state.clone(), repair - 1, &p, &no_lanes());
    assert_eq!(status(&almost), BuildingStatus::Idle);
    let (fixed, _) = tick(almost, &[], &p, &no_lanes());
    assert_eq!(status(&fixed), BuildingStatus::Active);
    assert_eq!(
        fixed.systems[&sys("home")].planets[0].buildings[0].progress,
        0
    );

    let mut never = p;
    never.espionage.sabotage_repair_ticks = 0;
    let (still, _) = run(state, repair * 3, &never, &no_lanes());
    assert_eq!(status(&still), BuildingStatus::Idle, "0 = permanent");
}

#[test]
fn sabotage_through_the_tick_starts_the_repair_clock() {
    let mut p = quiet();
    p.espionage.success_base.insert("sabotage".to_owned(), 1.0);
    p.espionage
        .detection_base
        .insert("sabotage".to_owned(), 0.0);
    let state = world()
        .with_faction(faction(
            a(),
            ResourceBundle::new(100.0, 100.0, 100.0, 100.0, 100.0),
        ))
        .with_faction(faction(b(), rich()))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system(
            "far",
            Some(b()),
            vec![Building::new(
                0,
                BuildingType::Terraformer,
                BuildingStatus::Active,
                4,
            )],
        ));
    let op = Action::Espionage {
        target: b(),
        operation_type: EspionageOperation::Sabotage,
    };
    let (after, _) = tick(state, &[by(a(), op)], &p, &no_lanes());
    let hit = &after.systems[&sys("far")].planets[0].buildings[0];
    assert_eq!(hit.status, BuildingStatus::Idle);
    assert_eq!(
        hit.progress, 1,
        "reset by the sabotage, then one repair tick"
    );
}

#[test]
fn attrition_wears_small_fleets_at_the_configured_rate_not_one_ship_a_tick() {
    let mut p = small();
    p.victory.condition_enabled = false;
    p.victory.elimination_enabled = false;
    let rate = p.resources.deficit_attrition_rate;
    assert_eq!(rate, 0.1);
    // No stockpile and a fleet to feed: in deficit every tick.
    let starving = |ships: i32| {
        world()
            .with_faction(faction(a(), ResourceBundle::ZERO))
            .with_fleet(fleet("f", a(), "nowhere", vec![Ship::new("scout", ships)]))
    };
    let count = |s: &GameState| {
        s.fleets
            .get(&FleetId::new("f"))
            .map_or(0, |f| f.ships[0].count)
    };

    // Ten ships at 10%: exactly one, no roll (the fractional part is zero).
    let (ten, _) = tick(starving(10), &[], &p, &no_lanes());
    assert_eq!(count(&ten), 9);

    // One ship at 10%: lost with probability 0.1 per tick. Over 200
    // independent seeded ticks the losses sit near 20, nowhere near 200.
    let mut losses = 0;
    for t in 0..200_i64 {
        let state = starving(1).with_tick(1000 + t);
        let audit = Resolver::resolve_audited(state, &[], &p, SEED, &no_lanes());
        if count(&audit.result.state) == 0 {
            losses += 1;
        }
    }
    assert!((8..=36).contains(&losses), "{losses} losses in 200 ticks");

    // Deterministic: the same seed and tick always roll the same.
    let again = |seed: i64| {
        (0..40_i64)
            .map(|t| {
                let state = starving(3).with_tick(t);
                count(
                    &Resolver::resolve_audited(state, &[], &p, seed, &no_lanes())
                        .result
                        .state,
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(again(SEED), again(SEED));
    assert_ne!(again(SEED), again(SEED ^ 0x55), "and depends on the seed");
}

#[test]
fn a_nomad_faction_plays_on_with_ships_and_is_eliminated_without_them() {
    let mut p = small();
    p.resources.upkeep.clear();
    p.victory.domination.system_pct = 1.0;
    // Three factions so that no elimination ends the match by itself.
    let state = world()
        .with_faction(faction(a(), rich()))
        .with_faction(faction(b(), rich()))
        .with_faction(faction(c(), rich()))
        .with_system(system("a1", Some(a()), Vec::new()))
        .with_system(system("c1", Some(c()), Vec::new()))
        .with_system(system("free", None, Vec::new()))
        .with_fleet(fleet("nomads", b(), "free", vec![Ship::new("scout", 2)]));

    // Beta never held a world but has ships: it is still in the game ...
    let (t1, events) = tick(state, &[], &p, &no_lanes());
    assert!(events.is_empty());
    assert_eq!(t1.fleets.len(), 1);

    // ... and can still settle.
    let settle = Action::Colonize {
        planet: planet_id("free"),
        via_fleet: FleetId::new("nomads"),
    };
    let (settled, events) = tick(t1.clone(), &[by(b(), settle)], &p, &no_lanes());
    assert_eq!(kinds(&events), vec!["ColonyFounded"]);
    assert_eq!(settled.systems[&sys("free")].owner, Some(b()));

    // Its last ships starve away this tick: it is eliminated, once.
    let mut harsh = p.clone();
    harsh.resources.deficit_attrition_rate = 1.0;
    harsh.resources.upkeep.insert(
        "scout".to_owned(),
        ResourceBundle::new(0.0, 0.0, 1.0, 0.0, 0.0),
    );
    let mut starving = t1.clone();
    starving.factions.get_mut(&b()).unwrap().stockpiles = ResourceBundle::ZERO;
    let (out, events) = tick(starving, &[], &harsh, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::FactionEliminated {
            faction: b(),
            tick: 11
        }]
    );
    let (_, events) = tick(out, &[], &p, &no_lanes());
    assert!(events.is_empty(), "announced once");

    // A landed faction that loses its last world goes at once, fleets and all.
    let invaded = settled
        .with_fleet(fleet("force", a(), "a1", vec![Ship::new("corvette", 9)]))
        .with_war(a(), b(), 11)
        .unwrap();
    let (gone, events) = tick(
        invaded,
        &[by(a(), assault("force", "free"))],
        &p,
        &no_lanes(),
    );
    assert_eq!(
        kinds(&events),
        vec!["BattleResolved", "SystemCaptured", "FactionEliminated"]
    );
    assert_eq!(gone.systems[&sys("free")].owner, Some(a()));
    assert!(
        gone.fleets.values().all(|f| f.owner != b()),
        "its fleets are disbanded with it"
    );
}

#[test]
fn snapshots_written_before_these_mechanics_still_load_and_hash_the_same() {
    let state = trade_world();
    let json = serde_json::to_value(&state).unwrap();
    for key in ["shipBuilds", "tradeOffers", "victoryHolds"] {
        assert!(json.get(key).is_none(), "{key} is omitted while empty");
    }
    let back: GameState = serde_json::from_value(json).unwrap();
    assert_eq!(back, state);

    // A snapshot that uses them round-trips, and its hash covers them.
    let p = quiet();
    let (with_offer, _) = tick(
        state.clone(),
        &[by(
            a(),
            propose(stock(0.0, 1.0, 0.0, 0.0), stock(1.0, 0.0, 0.0, 0.0), None),
        )],
        &p,
        &no_lanes(),
    );
    let json = serde_json::to_string(&with_offer).unwrap();
    assert!(json.contains("tradeOffers"));
    let back: GameState = serde_json::from_str(&json).unwrap();
    assert_eq!(back, with_offer);
    let hash = stellar_engine::hash::sha256_hex;
    let mut without = with_offer.clone();
    without.trade_offers.clear();
    assert_ne!(hash(&with_offer), hash(&without));
    // (That an untouched snapshot hashes exactly as it did before the
    // fields existed is pinned by the JVM-recorded hashes in
    // `resolver_reference` and `testkit_parity`.)
    let _ = state;
}

// ===== Balance-pass rules: subsistence, storage, colony scaling, militia, ceasefire =====

#[test]
fn every_owned_system_yields_its_subsistence_and_storage_caps_production() {
    let mut p = BalanceProfile::small_default();
    p.resources.upkeep.clear();
    p.victory.condition_enabled = false;
    p.victory.elimination_enabled = false;
    let base = p.colonisation.system_base_yield;
    assert!(base.energy > 0.0 && base.minerals > 0.0 && base.food > 0.0);
    let cap = p.colonisation.storage_per_system;
    assert!(cap > 0.0);

    // Two bare systems: twice the base yield, nothing else.
    let state = world()
        .with_faction(faction(a(), stock(10.0, 10.0, 10.0, 0.0)))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system("second", Some(a()), Vec::new()))
        .with_system(system("free", None, Vec::new()));
    let (t1, _) = tick(state, &[], &p, &no_lanes());
    let s = t1.factions[&a()].stockpiles;
    assert_eq!(s.energy, 10.0 + 2.0 * base.energy);
    assert_eq!(s.minerals, 10.0 + 2.0 * base.minerals);
    assert_eq!(s.tech, 2.0 * base.tech);

    // One system short of its cap by 1: production fills the warehouse and
    // the rest is lost. A stockpile already above the cap is left alone, and
    // Tech is never capped.
    let state = world()
        .with_faction(faction(a(), stock(cap - 1.0, cap + 500.0, 0.0, cap * 3.0)))
        .with_system(system("home", Some(a()), Vec::new()));
    let (t1, _) = tick(state, &[], &p, &no_lanes());
    let s = t1.factions[&a()].stockpiles;
    assert_eq!(s.energy, cap, "filled, not overfilled");
    assert_eq!(
        s.minerals,
        cap + 500.0,
        "trade may exceed the cap; production cannot add"
    );
    assert_eq!(s.food, base.food);
    assert_eq!(s.tech, cap * 3.0 + base.tech);
}

#[test]
fn each_further_colony_costs_more() {
    let p = quiet();
    let growth = p.colonisation.cost_growth_per_system;
    assert!(growth > 0.0);
    let base = p.colonisation.cost;
    assert_eq!(p.colonisation.cost_for(0), base);
    assert_eq!(p.colonisation.cost_for(1), base);
    assert_eq!(
        p.colonisation.cost_for(3).minerals,
        base.minerals * (1.0 + 2.0 * growth)
    );

    // `alpha` owns two systems: its next colony costs (1 + growth) x base.
    let state = colony_world(rich()).with_system(system("second", Some(a()), Vec::new()));
    let expected = base.scale(1.0 + growth);
    assert_eq!(
        stellar_engine::resolve::colony_cost(&state, &a(), &p),
        expected
    );
    let (t1, events) = tick(state, &[by(a(), colonise())], &p, &no_lanes());
    assert_eq!(kinds(&events), vec!["ColonyFounded"]);
    assert_eq!(
        t1.factions[&a()].stockpiles.minerals,
        1000.0 - expected.minerals
    );

    // The validator quotes the same scaled price.
    let short = colony_world(stock(
        expected.energy,
        expected.minerals - 1.0,
        expected.food,
        0.0,
    ))
    .with_system(system("second", Some(a()), Vec::new()));
    assert_eq!(
        code(&validate(&short, &a(), &colonise(), &p, &no_lanes())),
        Some(RejectionReason::InsufficientResources)
    );
}

#[test]
fn a_populated_system_defends_itself_without_a_garrison() {
    let p = quiet();
    let militia = p.combat.militia_defense_per_pop;
    assert!(militia > 0.0);
    let world_with = |population: i64, corvettes: i32| {
        world()
            .with_faction(faction(a(), rich()))
            .with_faction(faction(b(), rich()))
            .with_system(system("home", Some(a()), Vec::new()))
            .with_system(system_with(
                "far",
                Some(b()),
                Biome::Terran,
                population,
                Vec::new(),
            ))
            .with_system(system("rear", Some(b()), Vec::new()))
            .with_fleet(fleet(
                "force",
                a(),
                "far",
                vec![Ship::new("corvette", corvettes)],
            ))
            .with_war(a(), b(), 1)
            .unwrap()
    };
    // 100 heads muster 100 x militia x terrain; the variance band is
    // [0.4, 0.6], so an attacker under 2/3 of that always loses and one over
    // 1.5x always wins.
    let defence = stellar_engine::resolve::combat::militia_defense(100, &p);
    assert_eq!(defence, 100.0 * militia * p.combat.terrain_defense_mod);
    let weak = (defence * 0.6 / 3.0).floor() as i32;
    let strong = (defence * 1.6 / 3.0).ceil() as i32;
    let (lost, events) = tick(
        world_with(100, weak),
        &[by(a(), assault("force", "far"))],
        &p,
        &no_lanes(),
    );
    assert_eq!(
        lost.systems[&sys("far")].owner,
        Some(b()),
        "{weak} corvettes bounce"
    );
    assert!(kinds(&events).contains(&"BattleResolved"));
    assert!(
        lost.fleets[&FleetId::new("force")].ships[0].count < weak,
        "and the repulsed fleet takes the loser's losses"
    );
    let (won, events) = tick(
        world_with(100, strong),
        &[by(a(), assault("force", "far"))],
        &p,
        &no_lanes(),
    );
    assert_eq!(
        won.systems[&sys("far")].owner,
        Some(a()),
        "{strong} corvettes take it"
    );
    assert!(kinds(&events).contains(&"SystemCaptured"));
    // An empty world has no militia: one corvette is enough, as before.
    let (empty, _) = tick(
        world_with(0, 1),
        &[by(a(), assault("force", "far"))],
        &p,
        &no_lanes(),
    );
    assert_eq!(empty.systems[&sys("far")].owner, Some(a()));
}

#[test]
fn a_signed_ceasefire_ends_the_war() {
    let p = quiet();
    let mut pending = treaty("truce", TreatyType::Ceasefire, b(), a(), 500);
    pending.status = TreatyStatus::Proposed;
    let state = world()
        .with_faction(faction(a(), rich()))
        .with_faction(faction(b(), rich()))
        .with_faction(faction(c(), rich()))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system("far", Some(b()), Vec::new()))
        .with_system(system("third", Some(c()), Vec::new()))
        .with_treaty(pending)
        .with_war(a(), b(), 1)
        .unwrap()
        .with_war(a(), c(), 1)
        .unwrap();
    let accept = Action::AcceptTreaty {
        treaty_id: TreatyId::new("truce"),
    };
    let (t1, events) = tick(state, &[by(a(), accept)], &p, &no_lanes());
    assert!(kinds(&events).contains(&"TreatySigned"));
    assert!(!t1.at_war(&a(), &b()), "the signatories are at peace");
    assert!(t1.at_war(&a(), &c()), "other wars go on");
    // And while it stands, the validator forbids attacking the partner.
    let t1 = t1.with_fleet(fleet("force", a(), "far", vec![Ship::new("corvette", 3)]));
    assert!(!validate(&t1, &a(), &assault("force", "far"), &p, &no_lanes()).is_valid());
}

// ===== 9. Honoured treaties, white peace, raid escorts, trade size, alternate victory =====

fn two_homes() -> GameState {
    world()
        .with_faction(faction(a(), rich()))
        .with_faction(faction(b(), rich()))
        .with_faction(faction(c(), rich()))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system("far", Some(b()), Vec::new()))
        .with_system(system("third", Some(c()), Vec::new()))
}

#[test]
fn a_treaty_kept_to_its_expiry_earns_its_signatories_standing() {
    let p = quiet();
    let gain = p.diplomacy.reputation.gain_honour_treaty;
    assert!(gain > 0.0);
    let mut unanswered = treaty("ask", TreatyType::TradePact, a(), c(), 10);
    unanswered.status = TreatyStatus::Proposed;
    let state = two_homes()
        .with_treaty(treaty("pact", TreatyType::NonAggression, a(), b(), 10))
        .with_treaty(treaty("long", TreatyType::NonAggression, b(), c(), 500))
        .with_treaty(unanswered);
    // Tick 10 is the last tick the pact binds; it lapses on tick 11.
    let (t1, _) = tick(state, &[], &p, &no_lanes());
    assert_eq!(t1.factions[&a()].reputation, 0.0);
    let (t2, events) = tick(t1, &[], &p, &no_lanes());
    assert!(events.is_empty(), "an expiry is not announced");
    assert_eq!(
        t2.treaties[&TreatyId::new("pact")].status,
        TreatyStatus::Expired
    );
    assert_eq!(t2.factions[&a()].reputation, gain);
    assert_eq!(t2.factions[&b()].reputation, gain);
    assert_eq!(
        t2.factions[&c()].reputation,
        0.0,
        "a proposal that lapses unanswered honours nothing"
    );
    // Once: the lapsed treaty is swept, not honoured again.
    let (t3, _) = tick(t2, &[], &p, &no_lanes());
    assert_eq!(t3.factions[&a()].reputation, gain);

    // A broken treaty earns nothing when its term would have ended.
    let broken = two_homes().with_treaty(treaty("pact", TreatyType::NonAggression, a(), b(), 11));
    let breaking = Action::BreakTreaty {
        treaty_id: TreatyId::new("pact"),
    };
    let (b1, _) = tick(broken, &[by(a(), breaking)], &p, &no_lanes());
    let after_break = (b1.factions[&a()].reputation, b1.factions[&b()].reputation);
    let (b3, _) = run(b1, 3, &p, &no_lanes());
    assert_eq!(
        (b3.factions[&a()].reputation, b3.factions[&b()].reputation),
        after_break
    );
}

#[test]
fn a_war_nobody_fights_ends_in_a_white_peace() {
    let mut p = quiet();
    p.war.white_peace_quiet_ticks = 5;
    p.war.white_peace_ceasefire_ticks = 3;
    let state = two_homes()
        .with_war(a(), b(), 8)
        .unwrap()
        .with_war(a(), c(), 10)
        .unwrap();
    // Declared on tick 8: quiet through tick 12, peace on tick 13.
    let (t12, events) = run(state, 3, &p, &no_lanes());
    assert!(events.is_empty());
    assert!(t12.at_war(&a(), &b()));
    let (t13, events) = tick(t12, &[], &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::TreatySigned {
            signatories: vec![a(), b()],
            tick: 13
        }]
    );
    assert!(!t13.at_war(&a(), &b()));
    assert!(t13.at_war(&a(), &c()), "a younger war goes on");
    let truce = &t13.treaties[&TreatyId::new("treaty:alpha:beta:ceasefire:13:peace")];
    assert_eq!(
        (truce.treaty_type, truce.status, truce.expires_tick),
        (TreatyType::Ceasefire, TreatyStatus::Active, 16)
    );
    let declare = Action::DeclareWar { target: b() };
    assert!(
        !validate(&t13, &a(), &declare, &p, &no_lanes()).is_valid(),
        "the ceasefire binds"
    );
    // The ceasefire runs out, honoured: both gain standing, and war is legal again.
    let (t18, _) = run(t13, 4, &p, &no_lanes());
    assert_eq!(
        t18.factions[&b()].reputation,
        p.diplomacy.reputation.gain_honour_treaty
    );
    assert!(validate(&t18, &a(), &declare, &p, &no_lanes()).is_valid());

    // Off by default (0): the war stands.
    p.war.white_peace_quiet_ticks = 0;
    let forever = two_homes().with_war(a(), b(), 0).unwrap();
    let (later, events) = run(forever, 12, &p, &no_lanes());
    assert!(later.at_war(&a(), &b()) && events.is_empty() && later.marks.is_empty());
}

#[test]
fn a_battle_restarts_the_white_peace_clock() {
    let mut p = quiet();
    p.war.white_peace_quiet_ticks = 5;
    p.war.white_peace_ceasefire_ticks = 3;
    // Beta's home is populous: its militia beats the assault off and the war
    // goes on.
    let state = world()
        .with_faction(faction(a(), rich()))
        .with_faction(faction(b(), rich()))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system_with(
            "far",
            Some(b()),
            Biome::Terran,
            400,
            Vec::new(),
        ))
        .with_fleet(fleet("force", a(), "far", vec![Ship::new("corvette", 40)]))
        .with_war(a(), b(), 8)
        .unwrap();
    let (t12, _) = run(state, 2, &p, &no_lanes());
    let (t13, events) = tick(t12, &[by(a(), assault("force", "far"))], &p, &no_lanes());
    assert!(kinds(&events).contains(&"BattleResolved"));
    assert_eq!(t13.marks["war:alpha|beta"], 12);
    // Peace would have come on tick 13; the battle moved it to tick 17.
    let (t17, events) = run(t13, 4, &p, &no_lanes());
    assert!(t17.at_war(&a(), &b()) && events.is_empty());
    let (t18, events) = tick(t17, &[], &p, &no_lanes());
    assert_eq!(kinds(&events), vec!["TreatySigned"]);
    assert!(!t18.at_war(&a(), &b()));
    assert!(t18.marks.is_empty(), "the mark goes with the war");
}

#[test]
fn a_raided_route_is_escorted_for_the_cooldown() {
    let mut p = quiet();
    p.routes.raid_cooldown_ticks = 3;
    let (t1, _) = tick(
        route_world(),
        &[by(a(), open_route("home", "colony", 10.0))],
        &p,
        &lanes(),
    );
    let route_id = t1.routes.keys().next().unwrap().clone();
    let at_war = t1
        .with_fleet(fleet("raiders", b(), "colony", vec![Ship::new("scout", 3)]))
        .with_war(a(), b(), 10)
        .unwrap();
    let raid = || {
        by(
            b(),
            Action::Raid {
                fleet: FleetId::new("raiders"),
                route_id: route_id.clone(),
            },
        )
    };
    // Tick 11 lands; ticks 12 and 13 find the route escorted; tick 14 lands.
    let mut state = at_war;
    let mut landed = Vec::new();
    for _ in 0..4 {
        let (next, events) = tick(state, &[raid()], &p, &lanes());
        landed.push(kinds(&events).contains(&"RouteRaided"));
        state = next;
    }
    assert_eq!(landed, vec![true, false, false, true]);
    // The mark lapses with the cooldown.
    let (rested, _) = run(state, 3, &p, &lanes());
    assert!(rested.marks.keys().all(|key| !key.starts_with("raid:")));
}

#[test]
fn standing_from_a_trade_follows_its_size() {
    let mut p = quiet();
    p.trade.reputation_full_value = 40.0;
    let settle = |give: f64, receive: f64| {
        let (t1, _) = tick(
            trade_world(),
            &[by(
                a(),
                propose(
                    stock(0.0, give, 0.0, 0.0),
                    stock(0.0, 0.0, receive, 0.0),
                    None,
                ),
            )],
            &p,
            &no_lanes(),
        );
        let accept = Action::AcceptTrade {
            offer_id: offer_id(),
        };
        let (t2, events) = tick(t1, &[by(b(), accept)], &p, &no_lanes());
        assert_eq!(kinds(&events), vec!["TradeCompleted"]);
        (t2.factions[&a()].reputation, t2.factions[&b()].reputation)
    };
    let full = p.trade.reputation_gain_per_trade;
    assert_eq!(settle(40.0, 50.0), (full, full));
    // The smaller leg counts: a token for a fortune earns a token's standing.
    assert_eq!(settle(1.0, 50.0), (full / 40.0, full / 40.0));
    assert_eq!(settle(20.0, 10.0), (full / 4.0, full / 4.0));
}

#[test]
fn the_alternate_condition_also_wins() {
    let mut p = victory_profile(VictoryKind::Domination);
    p.victory.alternate = Some(VictoryKind::Economic);
    p.victory.domination.system_pct = 0.9;
    p.influence.decay_rate = 0.0;
    p.influence.per_capital_system = 0.0;
    p.victory.economic.influence_target = 1000.0;
    p.victory.economic.or_top_for_ticks = 4;
    p.victory.economic.or_top_min_share = 0.5;
    let with_influence = |alpha: f64, beta: f64| {
        let mut state = three_way();
        state.factions.get_mut(&a()).unwrap().stockpiles.influence = alpha;
        state.factions.get_mut(&b()).unwrap().stockpiles.influence = beta;
        state
    };
    // Nobody dominates, but beta reaches the Influence target.
    let (won, events) = tick(with_influence(0.0, 1000.0), &[], &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::VictoryAchieved {
            winner: b(),
            tick: 10
        }]
    );
    assert_eq!(won.status, GameStatus::Concluded);
    // ... or leads on Influence for the lead's hold.
    let (t4, _) = run(with_influence(100.0, 600.0), 4, &p, &no_lanes());
    assert_eq!(t4.status, GameStatus::Running);
    let (_, events) = tick(t4, &[], &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::VictoryAchieved {
            winner: b(),
            tick: 14
        }]
    );
    // Without the alternate, Influence decides nothing.
    p.victory.alternate = None;
    let (idle, events) = run(with_influence(0.0, 5000.0), 6, &p, &no_lanes());
    assert!(events.is_empty() && idle.status == GameStatus::Running);

    // An alternate with a hold keeps its own timer and announces itself.
    let mut q = victory_profile(VictoryKind::Economic);
    q.victory.alternate = Some(VictoryKind::Domination);
    q.victory.domination.system_pct = 0.6;
    q.victory.domination.hold_ticks = 2;
    let (t1, events) = tick(three_way(), &[], &q, &no_lanes());
    assert_eq!(kinds(&events), vec!["VictoryImminent"]);
    assert_eq!(t1.victory_holds[VictoryHold::ALTERNATE].holders, vec![a()]);
    let (_, events) = run(t1, 2, &q, &no_lanes());
    assert_eq!(kinds(&events), vec!["VictoryAchieved"]);
}

#[test]
fn the_new_knobs_are_range_checked() {
    let load = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut json: serde_json::Value =
            serde_json::from_str(stellar_engine::config::SMALL_DEFAULT_JSON).unwrap();
        edit(&mut json);
        serde_json::from_value::<BalanceProfile>(json)
    };
    assert!(load(&|_| {}).is_ok());
    assert!(load(&|j| j["victory"]["alternate"] = "DOMINATION".into()).is_err());
    assert!(load(&|j| j["war"]["whitePeaceQuietTicks"] = (-1).into()).is_err());
    assert!(load(&|j| j["routes"]["raidCooldownTicks"] = (-1).into()).is_err());
    assert!(load(&|j| j["trade"]["reputationFullValue"] = (-1.0).into()).is_err());
    // Absent: the rules are off, as before they existed.
    let bare = load(&|j| {
        j.as_object_mut().unwrap().remove("war");
        j["victory"].as_object_mut().unwrap().remove("alternate");
        j["routes"]
            .as_object_mut()
            .unwrap()
            .remove("raidCooldownTicks");
        j["trade"]
            .as_object_mut()
            .unwrap()
            .remove("reputationFullValue");
    })
    .unwrap();
    assert_eq!(bare.victory.alternate, None);
    assert_eq!(bare.war.white_peace_quiet_ticks, 0);
    assert_eq!(bare.routes.raid_cooldown_ticks, 0);
    assert_eq!(bare.trade.reputation_full_value, 0.0);
}

// ===== 10. Peace treaties end wars, war exhaustion, the last stand =====

#[test]
fn every_treaty_that_forbids_hostility_ends_the_war_when_signed() {
    let p = quiet();
    for kind in [
        TreatyType::Ceasefire,
        TreatyType::NonAggression,
        TreatyType::Alliance,
    ] {
        assert!(kind.forbids_hostility());
        let mut pending = treaty("pact", kind, b(), a(), 500);
        pending.status = TreatyStatus::Proposed;
        let state = two_homes()
            .with_treaty(pending)
            .with_war(a(), b(), 1)
            .unwrap()
            .with_war(a(), c(), 1)
            .unwrap();
        let accept = Action::AcceptTreaty {
            treaty_id: TreatyId::new("pact"),
        };
        let (t1, events) = tick(state, &[by(a(), accept)], &p, &no_lanes());
        assert!(kinds(&events).contains(&"TreatySigned"), "{kind:?}");
        assert!(
            !t1.at_war(&a(), &b()),
            "{kind:?}: the signatories are at peace"
        );
        assert!(t1.at_war(&a(), &c()), "{kind:?}: other wars go on");
        assert!(
            !validate(
                &t1,
                &a(),
                &Action::DeclareWar { target: b() },
                &p,
                &no_lanes()
            )
            .is_valid(),
            "{kind:?}: and the pact binds"
        );
    }
    // A treaty that does not forbid hostility leaves the war alone.
    assert!(!TreatyType::TradePact.forbids_hostility());
    let mut pending = treaty("pact", TreatyType::TradePact, b(), a(), 500);
    pending.status = TreatyStatus::Proposed;
    let state = two_homes()
        .with_treaty(pending)
        .with_war(a(), b(), 1)
        .unwrap();
    let accept = Action::AcceptTreaty {
        treaty_id: TreatyId::new("pact"),
    };
    let (t1, _) = tick(state, &[by(a(), accept)], &p, &no_lanes());
    assert!(t1.at_war(&a(), &b()));
}

/// `alpha`'s corvettes at `beta`'s populous colony `far`; `beta` also holds
/// `rear`, so `far` is not a last stand.
fn siege(corvettes: i32) -> GameState {
    world()
        .with_faction(faction(a(), rich()))
        .with_faction(faction(b(), rich()))
        .with_system(system("home", Some(a()), Vec::new()))
        .with_system(system_with(
            "far",
            Some(b()),
            Biome::Terran,
            100,
            Vec::new(),
        ))
        .with_system(system("rear", Some(b()), Vec::new()))
        .with_fleet(fleet(
            "force",
            a(),
            "far",
            vec![Ship::new("corvette", corvettes)],
        ))
        .with_war(a(), b(), 1)
        .unwrap()
}

#[test]
fn a_war_that_has_cost_enough_ships_ends_in_a_white_peace() {
    let mut p = quiet();
    p.war.white_peace_quiet_ticks = 0;
    p.war.white_peace_ceasefire_ticks = 3;
    p.combat.war_exhaustion_per_loss = 2.0;
    p.war.exhaustion_peace_threshold = 2;
    // A hopeless assault: the militia beats it off and the attacker loses hulls.
    let (t1, events) = tick(
        siege(4),
        &[by(a(), assault("force", "far"))],
        &p,
        &no_lanes(),
    );
    assert!(kinds(&events).contains(&"BattleResolved"));
    let lost = 4 - i64::from(
        t1.fleets
            .get(&FleetId::new("force"))
            .map_or(0, |f| f.ships[0].count),
    );
    assert!(lost >= 1, "the repulsed fleet lost ships");
    assert_eq!(t1.marks["exhaustion:alpha|beta"], lost);
    assert!(t1.at_war(&a(), &b()), "peace is made in the diplomacy step");
    let t1_tick = t1.tick;
    // lost x 2.0 >= 2: the next diplomacy step ends the war with a ceasefire.
    let (t2, events) = tick(t1, &[], &p, &no_lanes());
    assert_eq!(
        events,
        vec![PublicEvent::TreatySigned {
            signatories: vec![a(), b()],
            tick: t1_tick
        }]
    );
    assert!(!t2.at_war(&a(), &b()));
    assert!(
        t2.marks.keys().all(|k| !k.starts_with("exhaustion:")),
        "the tally of a finished war is dropped"
    );

    // Off (threshold 0): losses are not even counted.
    p.war.exhaustion_peace_threshold = 0;
    let (t1, _) = tick(
        siege(4),
        &[by(a(), assault("force", "far"))],
        &p,
        &no_lanes(),
    );
    assert!(t1.marks.keys().all(|k| !k.starts_with("exhaustion:")));
    let (t2, _) = tick(t1, &[], &p, &no_lanes());
    assert!(t2.at_war(&a(), &b()));
}

#[test]
fn a_factions_last_system_musters_a_stronger_militia() {
    use stellar_engine::resolve::combat::militia_strength;
    let mut p = quiet();
    p.combat.last_stand_militia_mod = 3.0;
    let two = siege(1);
    assert_eq!(militia_strength(&two, &two.systems[&sys("far")], &p), 100);
    let mut one = siege(1);
    one.systems.remove(&sys("rear"));
    assert_eq!(militia_strength(&one, &one.systems[&sys("far")], &p), 300);
    // A neutral system has no last stand.
    let mut free = one.clone();
    free.systems.get_mut(&sys("far")).unwrap().owner = None;
    assert_eq!(militia_strength(&free, &free.systems[&sys("far")], &p), 100);

    // A force that takes the colony while its owner has another system
    // bounces off the same colony when it is the last one.
    let defence = stellar_engine::resolve::combat::militia_defense(100, &p);
    let strong = (defence * 1.6 / 3.0).ceil() as i32;
    let order = [by(a(), assault("force", "far"))];
    let (fell, _) = tick(siege(strong), &order, &p, &no_lanes());
    assert_eq!(fell.systems[&sys("far")].owner, Some(a()));
    let mut cornered = siege(strong);
    cornered.systems.remove(&sys("rear"));
    let (held, events) = tick(cornered, &order, &p, &no_lanes());
    assert_eq!(held.systems[&sys("far")].owner, Some(b()));
    assert!(kinds(&events).contains(&"BattleResolved"));
}

#[test]
fn the_balance_residue_keys_are_validated_and_default_to_off() {
    let load = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut json: serde_json::Value =
            serde_json::from_str(stellar_engine::config::SMALL_DEFAULT_JSON).unwrap();
        edit(&mut json);
        serde_json::from_value::<BalanceProfile>(json)
            .ok()
            .and_then(|p| BalanceProfile::from_json(&serde_json::to_string(&p).unwrap()).ok())
    };
    assert!(load(&|_| {}).is_some());
    assert!(load(&|j| j["victory"]["domination"]["seatDiscount"] = (1.0).into()).is_none());
    assert!(load(&|j| j["victory"]["domination"]["minSystemPct"] = (0.99).into()).is_none());
    assert!(load(&|j| j["combat"]["lastStandMilitiaMod"] = (0.5).into()).is_none());
    assert!(load(&|j| j["war"]["exhaustionPeaceThreshold"] = (-1).into()).is_none());
    let bare = load(&|j| {
        let domination = j["victory"]["domination"].as_object_mut().unwrap();
        domination.remove("seatDiscount");
        domination.remove("minSystemPct");
        j["combat"]
            .as_object_mut()
            .unwrap()
            .remove("lastStandMilitiaMod");
        j["war"]
            .as_object_mut()
            .unwrap()
            .remove("exhaustionPeaceThreshold");
    })
    .unwrap();
    assert_eq!(bare.victory.domination.seat_discount, 0.0);
    assert_eq!(
        bare.victory.domination.share_for(8),
        bare.victory.domination.system_pct
    );
    assert_eq!(bare.combat.last_stand_militia_mod, 1.0);
    assert_eq!(bare.war.exhaustion_peace_threshold, 0);
}
