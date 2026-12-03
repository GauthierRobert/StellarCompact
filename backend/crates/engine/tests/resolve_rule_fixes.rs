//! The resolver's rule fixes since the JVM engine (see
//! `docs/game-design/11-rust-port-rule-fixes.md`): each test pins a behaviour
//! the JVM-parity resolver got wrong — an exploit, a repeated milestone, a
//! resource created from nothing, or state that grew without bound.

use std::collections::BTreeMap;

use stellar_engine::action::{Action, EspionageOperation};
use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{PublicEvent, ResolveAudit, Resolver, SubmittedAction};
use stellar_engine::state::{
    ActiveSystem, Biome, BuildingType, Coords, Faction, FactionId, Fleet, FleetId, FleetStance,
    GameState, GameStatus, MarketOrder, MarketOrderId, MarketSide, OrderStatus, PhysicalResource,
    Planet, PlanetId, ResourceBundle, Ship, SystemId, Treaty, TreatyId, TreatyStatus, TreatyType,
};
use stellar_engine::testkit::replay;
use stellar_engine::validation::RejectionReason;
use stellar_engine::validation::validator::validate_without_network;

const SEED: i64 = 99;

fn alpha() -> FactionId {
    FactionId::new("alpha")
}
fn beta() -> FactionId {
    FactionId::new("beta")
}
fn gamma() -> FactionId {
    FactionId::new("gamma")
}
fn sys(id: &str) -> SystemId {
    SystemId::new(id)
}
fn small() -> BalanceProfile {
    BalanceProfile::small_default()
}
const fn energy(amount: f64) -> ResourceBundle {
    ResourceBundle::new(amount, 0.0, 0.0, 0.0, 0.0)
}

fn faction(id: FactionId, stock: ResourceBundle) -> Faction {
    let name = format!("F-{id}");
    Faction::new(id, name, 0.0, stock, BTreeMap::new())
}

fn system(id: &str, owner: Option<FactionId>, planets: Vec<Planet>) -> ActiveSystem {
    ActiveSystem {
        id: sys(id),
        name: format!("name-{id}"),
        coords: Coords::new(0, 0),
        owner,
        planets,
        population: 0,
        loyalty: 1.0,
    }
}

fn planet(id: &str, slots: i32, population: i64) -> Planet {
    Planet::new(
        PlanetId::new(id),
        Biome::Terran,
        slots,
        population,
        Vec::new(),
    )
}

fn fleet(id: &str, owner: FactionId, at: &str, spec: &str, count: i32) -> Fleet {
    Fleet::stationed(
        FleetId::new(id),
        owner,
        sys(at),
        FleetStance::Defensive,
        vec![Ship::new(spec, count)],
    )
}

/// Three factions with the given Energy and nothing else, at tick 5.
fn world(a: f64, b: f64, c: f64) -> GameState {
    GameState::new(SEED, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha(), energy(a)))
        .with_faction(faction(beta(), energy(b)))
        .with_faction(faction(gamma(), energy(c)))
}

fn sa(actor: FactionId, action: Action, order: u32) -> SubmittedAction {
    SubmittedAction::new(actor, action, order)
}

fn audit(state: GameState, batch: &[SubmittedAction], profile: &BalanceProfile) -> ResolveAudit {
    Resolver::resolve_audited(state, batch, profile, SEED, &LaneNetwork::empty())
}

fn total_energy(state: &GameState) -> f64 {
    state.factions.values().map(|f| f.stockpiles.energy).sum()
}

fn count<F: Fn(&PublicEvent) -> bool>(events: &[PublicEvent], pred: F) -> usize {
    events.iter().filter(|e| pred(e)).count()
}

// ===== 6. Deficit attrition does not strand a fleet =====

/// A broke faction's fleet is mid-lane. Attrition thins it; it must still be
/// under way afterwards and arrive on schedule. (The JVM cleared the ETA and
/// left the fleet stuck between systems for ever.)
#[test]
fn attrition_preserves_a_moving_fleets_eta_and_it_still_arrives() {
    let profile = small();
    let lanes = LaneNetwork::builder()
        .add_lane(sys("a"), sys("b"), 3)
        .expect("lane")
        .build();
    let moving = fleet("f", alpha(), "a", "corvette", 10).with_travel(
        Some(sys("a")),
        Some(vec![sys("b")]),
        Some(3),
    );
    let mut state = world(0.0, 0.0, 0.0)
        .with_system(system("a", None, Vec::new()))
        .with_system(system("b", None, Vec::new()))
        .with_fleet(moving);

    let after = Resolver::resolve(state.clone(), &[], &profile, SEED, &lanes);
    let f = &after.fleets[&FleetId::new("f")];
    assert!(f.ships[0].count < 10, "the unpaid fleet was attrited");
    assert_eq!(f.eta_ticks, Some(2), "and is still under way");
    assert_eq!(f.enroute_path, Some(vec![sys("b")]));

    for _ in 0..3 {
        let tick = state.tick;
        state = Resolver::resolve(state, &[], &profile, SEED, &lanes).with_tick(tick + 1);
    }
    let f = &state.fleets[&FleetId::new("f")];
    assert_eq!(f.location, Some(sys("b")), "it arrived");
    assert!(!f.en_route());
}

// ===== 7. Milestone events are emitted once =====

#[test]
fn faction_eliminated_is_emitted_once_on_the_tick_of_elimination() {
    let run = replay::golden_run(replay::SEED);
    let eliminations: Vec<(usize, &PublicEvent)> = run
        .per_tick_events
        .iter()
        .enumerate()
        .flat_map(|(i, events)| events.iter().map(move |e| (i, e)))
        .filter(|(_, e)| matches!(e, PublicEvent::FactionEliminated { .. }))
        .collect();
    assert_eq!(
        eliminations.len(),
        1,
        "beta is eliminated once, not once per tick: {eliminations:?}"
    );
    let (tick_index, event) = eliminations[0];
    assert!(
        matches!(event, PublicEvent::FactionEliminated { faction, .. } if *faction == replay::beta())
    );
    // The tick before, beta still held a system; from this tick on it does not.
    assert!(tick_index > 0);
}

/// A faction that holds nothing when the tick begins was eliminated earlier
/// (or never played): the tick does not announce it again.
#[test]
fn a_faction_already_out_is_not_announced_again() {
    let profile = small();
    let state = world(10.0, 10.0, 10.0).with_system(system("a", Some(alpha()), Vec::new()));
    let events = audit(state, &[], &profile).result.events;
    assert_eq!(
        count(&events, |e| matches!(
            e,
            PublicEvent::FactionEliminated { .. }
        )),
        0
    );
}

/// Elimination is terminal (docs 07 §3: the Sovereign becomes a spectator). The
/// fleets of a faction that has just lost its last system are disbanded with
/// it, so it can neither colonise nor conquer its way back in and be
/// "eliminated" a second time.
#[test]
fn an_eliminated_faction_loses_its_fleets_and_cannot_come_back() {
    use std::collections::BTreeSet;
    use stellar_engine::resolve::victory;

    let profile = small();
    // Beta holds nothing any more, but still has a colony fleet on a neutral.
    let mut state = colony_world();
    assert!(state.fleets.contains_key(&FleetId::new("fb")));
    let mut events = Vec::new();
    victory::evaluate_since(&mut state, &profile, &mut events, &BTreeSet::new());
    assert_eq!(
        count(&events, |e| matches!(
            e,
            PublicEvent::FactionEliminated { faction, .. } if *faction == beta()
        )),
        1
    );
    assert!(
        !state.fleets.values().any(|f| f.owner == beta()),
        "the eliminated faction's fleets are disbanded"
    );
    assert!(
        state.fleets.contains_key(&FleetId::new("fa")),
        "a faction still in the game keeps its fleets"
    );

    // From the next tick on it has nothing to colonise with: no way back.
    let next = state.with_tick(6);
    let verdict = validate_without_network(&next, &beta(), &colonize("fb"), &profile);
    assert!(!verdict.is_valid());
    let after = audit(next, &[sa(beta(), colonize("fb"), 0)], &profile).result;
    assert_eq!(after.state.systems[&sys("frontier")].owner, None);
    assert_eq!(
        count(&after.events, |e| matches!(
            e,
            PublicEvent::FactionEliminated { .. } | PublicEvent::ColonyFounded { .. }
        )),
        0
    );
}

/// A faction that was already out when the tick began (or has never held a
/// system: a nomad start) is not touched: only the transition disbands.
#[test]
fn a_faction_that_never_held_a_system_keeps_its_fleets() {
    let profile = small();
    let after = audit(colony_world(), &[], &profile).result;
    assert!(after.state.fleets.contains_key(&FleetId::new("fb")));
}

fn colony_world() -> GameState {
    let rich = ResourceBundle::new(1000.0, 1000.0, 1000.0, 1000.0, 0.0);
    GameState::new(SEED, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha(), rich))
        .with_faction(faction(beta(), rich))
        .with_faction(faction(gamma(), rich))
        .with_system(system("home", Some(alpha()), vec![planet("p-home", 2, 10)]))
        .with_system(system("frontier", None, vec![planet("p-new", 2, 0)]))
        .with_fleet(fleet("fa", alpha(), "frontier", "freighter", 1))
        .with_fleet(fleet("fb", beta(), "frontier", "freighter", 1))
}

fn colonize(fleet: &str) -> Action {
    Action::Colonize {
        planet: PlanetId::new("p-new"),
        via_fleet: FleetId::new(fleet),
    }
}

/// Colonising transfers the system, announces it once, and cannot be repeated:
/// the JVM announced `ColonyFounded` for the same system every tick the action
/// was re-submitted, and never changed its owner.
#[test]
fn colony_founded_once_and_the_system_changes_hands() {
    let profile = small();
    let first = audit(colony_world(), &[sa(alpha(), colonize("fa"), 0)], &profile).result;
    assert_eq!(first.state.systems[&sys("frontier")].owner, Some(alpha()));
    assert!(first.state.factions[&alpha()].has_explored(&sys("frontier")));
    assert_eq!(
        count(&first.events, |e| matches!(
            e,
            PublicEvent::ColonyFounded { .. }
        )),
        1
    );

    // Asking again: the validator refuses, and the resolver would not re-found.
    let next = first.state.with_tick(6);
    let verdict = validate_without_network(&next, &alpha(), &colonize("fa"), &profile);
    assert_eq!(verdict.code(), Some(RejectionReason::Malformed));
    let again = audit(next, &[sa(alpha(), colonize("fa"), 0)], &profile).result;
    assert_eq!(
        count(&again.events, |e| matches!(
            e,
            PublicEvent::ColonyFounded { .. }
        )),
        0
    );
}

/// Two factions colonise the same system in one tick: the lower faction id
/// resolves first and wins; there is one colony and one announcement.
#[test]
fn a_colonisation_race_has_one_winner() {
    let profile = small();
    let batch = [
        sa(beta(), colonize("fb"), 0),
        sa(alpha(), colonize("fa"), 0),
    ];
    let result = audit(colony_world(), &batch, &profile).result;
    assert_eq!(result.state.systems[&sys("frontier")].owner, Some(alpha()));
    let founded: Vec<_> = result
        .events
        .iter()
        .filter(|e| matches!(e, PublicEvent::ColonyFounded { .. }))
        .collect();
    assert_eq!(founded.len(), 1);
    assert!(
        matches!(founded[0], PublicEvent::ColonyFounded { coloniser, .. } if *coloniser == alpha())
    );
}

/// Nobody can colonise with a fleet that is not theirs, or an owned system.
#[test]
fn colonising_needs_ones_own_fleet_and_an_unowned_system() {
    let profile = small();
    let stolen = audit(colony_world(), &[sa(alpha(), colonize("fb"), 0)], &profile).result;
    assert_eq!(stolen.state.systems[&sys("frontier")].owner, None);
    assert!(stolen.events.is_empty());

    let mut owned = colony_world();
    owned.systems.get_mut(&sys("frontier")).unwrap().owner = Some(gamma());
    let result = audit(owned, &[sa(alpha(), colonize("fa"), 0)], &profile).result;
    assert_eq!(result.state.systems[&sys("frontier")].owner, Some(gamma()));
}

#[test]
fn an_alliance_between_the_same_pair_is_formed_once() {
    let profile = small();
    let proposal = |id: &str| Treaty {
        id: TreatyId::new(id),
        treaty_type: TreatyType::Alliance,
        parties: vec![alpha(), beta()],
        terms: BTreeMap::new(),
        signed_tick: 0,
        expires_tick: i64::MAX,
        status: TreatyStatus::Proposed,
    };
    let state = world(10.0, 10.0, 10.0)
        .with_system(system("a", Some(alpha()), Vec::new()))
        .with_system(system("b", Some(beta()), Vec::new()))
        .with_system(system("c", Some(gamma()), Vec::new()))
        .with_system(system("n1", None, Vec::new()))
        .with_system(system("n2", None, Vec::new()))
        .with_treaty(proposal("t1"))
        .with_treaty(proposal("t2"));
    let accept = |id: &str, order| {
        sa(
            beta(),
            Action::AcceptTreaty {
                treaty_id: TreatyId::new(id),
            },
            order,
        )
    };
    let result = audit(state, &[accept("t1", 0), accept("t2", 1)], &profile).result;
    assert_eq!(
        count(&result.events, |e| matches!(
            e,
            PublicEvent::AllianceFormed { .. }
        )),
        1
    );
    assert_eq!(
        result.state.treaties[&TreatyId::new("t1")].status,
        TreatyStatus::Active
    );
    assert_eq!(
        result.state.treaties[&TreatyId::new("t2")].status,
        TreatyStatus::Expired
    );
}

// ===== 8. Resources move only through the ledger, and are conserved =====

/// The mark gives away everything in the diplomatic step; a successful
/// STEAL_INTEL in the next step finds nothing left. (The JVM took the loot
/// straight from the stockpile *and* let the tribute settle: Energy from
/// nowhere.)
#[test]
fn stolen_loot_cannot_also_be_spent() {
    let mut profile = small();
    for odds in profile.espionage.success_base.values_mut() {
        *odds = 1.0;
    }
    for odds in profile.espionage.detection_base.values_mut() {
        *odds = 0.0;
    }
    profile.espionage.cost.clear();
    let state = world(0.0, 100.0, 0.0);
    let before = total_energy(&state);
    let batch = [
        sa(
            beta(),
            Action::Tribute {
                to: gamma(),
                resources: energy(100.0),
            },
            0,
        ),
        sa(
            alpha(),
            Action::Espionage {
                target: beta(),
                operation_type: EspionageOperation::StealIntel,
            },
            0,
        ),
    ];
    let done = audit(state, &batch, &profile);
    let after = &done.result.state;
    assert_eq!(after.factions[&gamma()].stockpiles.energy, 100.0);
    assert_eq!(after.factions[&alpha()].stockpiles.energy, 0.0);
    assert_eq!(after.factions[&beta()].stockpiles.energy, 0.0);
    assert_eq!(total_energy(after), before);
    assert_eq!(done.ledger.flows().minted().energy, 0.0);
}

#[test]
fn stolen_loot_moves_through_the_ledger() {
    let mut profile = small();
    for odds in profile.espionage.success_base.values_mut() {
        *odds = 1.0;
    }
    profile.espionage.cost.clear();
    let state = world(0.0, 100.0, 0.0);
    let op = sa(
        alpha(),
        Action::Espionage {
            target: beta(),
            operation_type: EspionageOperation::StealIntel,
        },
        0,
    );
    let done = audit(state, &[op], &profile);
    let fraction = profile.espionage.steal_resource_fraction;
    assert!(fraction > 0.0);
    assert_eq!(done.ledger.flows().transferred.energy, 100.0 * fraction);
    assert_eq!(done.ledger.credited_to(&alpha()).energy, 100.0 * fraction);
    assert_eq!(done.ledger.accrued(&beta()).energy, 100.0 * fraction);
    assert_eq!(total_energy(&done.result.state), 100.0);
}

/// Each tribute passes validation alone; together they are twice what alpha
/// has. Only the first happens. (The JVM credited both and floored alpha at
/// zero.)
#[test]
fn the_same_resources_cannot_be_given_twice() {
    let profile = small();
    let give = |to: FactionId, order| {
        sa(
            alpha(),
            Action::Tribute {
                to,
                resources: energy(100.0),
            },
            order,
        )
    };
    let state = world(100.0, 0.0, 0.0);
    for action in [give(beta(), 0), give(gamma(), 1)] {
        assert!(
            validate_without_network(&state, &action.actor, &action.action, &profile).is_valid()
        );
    }
    let after = audit(state, &[give(beta(), 0), give(gamma(), 1)], &profile)
        .result
        .state;
    assert_eq!(after.factions[&beta()].stockpiles.energy, 100.0);
    assert_eq!(after.factions[&gamma()].stockpiles.energy, 0.0);
    assert_eq!(total_energy(&after), 100.0);
}

/// An amount that is not an amount moves nothing, even unvalidated.
#[test]
fn an_impossible_tribute_moves_nothing() {
    let profile = small();
    for bad in [-50.0, f64::NAN, f64::INFINITY] {
        let state = world(100.0, 100.0, 0.0);
        let batch = [sa(
            alpha(),
            Action::Tribute {
                to: beta(),
                resources: energy(bad),
            },
            0,
        )];
        let after = audit(state, &batch, &profile).result.state;
        assert_eq!(after.factions[&alpha()].stockpiles.energy, 100.0, "{bad}");
        assert_eq!(after.factions[&beta()].stockpiles.energy, 100.0, "{bad}");
    }
}

/// Two builds, each affordable alone, together cost more than the faction has:
/// the second does not start. (The JVM started both and paid for one.)
#[test]
fn a_build_the_tick_can_no_longer_pay_for_does_not_start() {
    let profile = small();
    let cost = profile.construction.costs["mine"];
    let state = GameState::new(SEED, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha(), cost.scale(1.5)))
        .with_system(system("home", Some(alpha()), vec![planet("p", 3, 10)]));
    let build = |slot, order| {
        sa(
            alpha(),
            Action::Build {
                planet: PlanetId::new("p"),
                slot,
                building_type: BuildingType::Mine,
            },
            order,
        )
    };
    let done = audit(state, &[build(0, 0), build(1, 1)], &profile);
    let buildings = &done.result.state.systems[&sys("home")].planets[0].buildings;
    assert_eq!(buildings.len(), 1, "only the build that could be paid for");
    assert_eq!(buildings[0].slot_index, 0);
    assert_eq!(done.ledger.accrued(&alpha()).minerals, cost.minerals);
}

// ===== 9. Market: a buyer first seen at price zero keeps its funds =====

fn order(
    id: &str,
    who: FactionId,
    side: MarketSide,
    qty: f64,
    price: f64,
    placed: i64,
) -> MarketOrder {
    MarketOrder {
        id: MarketOrderId::new(id),
        hub_system: sys("hub"),
        faction: who,
        side,
        resource: PhysicalResource::Minerals,
        quantity: qty,
        price,
        placed_tick: placed,
        expires_tick: 1000,
        addressee: None,
        status: OrderStatus::Open,
    }
}

fn market_world(orders: Vec<MarketOrder>) -> GameState {
    let mut state = GameState::new(SEED, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(
            alpha(),
            ResourceBundle::new(0.0, 10.0, 0.0, 0.0, 0.0),
        ))
        .with_faction(faction(beta(), energy(100.0)))
        .with_system(system("hub", None, Vec::new()));
    for o in orders {
        state.put_market_order(o);
    }
    state
}

/// The buyer's first fill is a give-away (price 0), so its funds are never
/// read before they are "spent". The JVM then started its budget from zero and
/// refused the second, paid fill although the buyer held 100 Energy.
#[test]
fn a_buyer_whose_first_fill_is_free_can_still_pay_for_the_next() {
    let profile = small();
    let state = market_world(vec![
        order("s-free", alpha(), MarketSide::Sell, 5.0, 0.0, 1),
        order("s-paid", alpha(), MarketSide::Sell, 5.0, 2.0, 1),
        order("b", beta(), MarketSide::Buy, 10.0, 3.0, 2),
    ]);
    let after = audit(state, &[], &profile).result.state;
    assert_eq!(
        after.market_orders[&MarketOrderId::new("b")].status,
        OrderStatus::Filled
    );
    assert_eq!(after.factions[&beta()].stockpiles.minerals, 10.0);
    assert_eq!(after.factions[&beta()].stockpiles.energy, 90.0);
    assert_eq!(after.factions[&alpha()].stockpiles.energy, 10.0);
}

/// What an earlier step of the tick already committed is not available to the
/// market: the buyer cannot pay a tribute and buy with the same Energy.
#[test]
fn the_market_budget_is_what_the_tick_has_not_already_spent() {
    let profile = small();
    let state = market_world(vec![
        order("s", alpha(), MarketSide::Sell, 10.0, 2.0, 1),
        order("b", beta(), MarketSide::Buy, 10.0, 2.0, 2),
    ]);
    let before = total_energy(&state);
    let tribute = sa(
        beta(),
        Action::Tribute {
            to: alpha(),
            resources: energy(90.0),
        },
        0,
    );
    let after = audit(state, &[tribute], &profile).result.state;
    // 10 Energy left buys 5 minerals at 2.
    assert_eq!(after.factions[&beta()].stockpiles.minerals, 5.0);
    assert_eq!(after.factions[&beta()].stockpiles.energy, 0.0);
    assert_eq!(total_energy(&after), before);
}

#[test]
fn an_order_with_a_non_finite_price_or_quantity_never_trades() {
    let profile = small();
    for (qty, price) in [
        (f64::INFINITY, 1.0),
        (f64::NAN, 1.0),
        (5.0, f64::NAN),
        (5.0, f64::INFINITY),
    ] {
        let state = market_world(vec![
            order("s", alpha(), MarketSide::Sell, 10.0, 1.0, 1),
            order("b", beta(), MarketSide::Buy, qty, price, 2),
        ]);
        let after = audit(state, &[], &profile).result.state;
        assert_eq!(after.factions[&beta()].stockpiles.energy, 100.0);
        assert_eq!(after.factions[&alpha()].stockpiles.minerals, 10.0);
        after.factions.values().for_each(|f| {
            assert!(f.stockpiles.energy.is_finite() && f.stockpiles.minerals.is_finite());
        });
    }
}

// ===== 12. Victory: an eliminated faction does not win on points =====

#[test]
fn the_hard_limit_leader_is_taken_among_the_factions_still_in_the_game() {
    let mut profile = small();
    profile.victory.active = stellar_engine::config::VictoryKind::Wonder;
    let limit = i64::from(profile.victory.hard_tick_limit);
    // Beta is fabulously rich and holds nothing; alpha holds the one system.
    let state = GameState::new(SEED, limit, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha(), energy(1.0)))
        .with_faction(faction(
            beta(),
            ResourceBundle::new(1e6, 1e6, 1e6, 1e6, 0.0),
        ))
        .with_system(system("a", Some(alpha()), Vec::new()));
    let result = audit(state, &[], &profile).result;
    let winners: Vec<_> = result
        .events
        .iter()
        .filter_map(|e| match e {
            PublicEvent::VictoryAchieved { winner, .. } => Some(winner.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(winners, vec![alpha()]);
    assert_eq!(result.state.status, GameStatus::Concluded);

    // A concluded match is not evaluated again: the victory is announced once.
    let again = audit(result.state.with_tick(limit + 1), &[], &profile).result;
    assert_eq!(
        count(&again.events, |e| matches!(
            e,
            PublicEvent::VictoryAchieved { .. }
        )),
        0
    );
}

// ===== 13. Bounded state =====

#[test]
fn closed_and_expired_orders_are_dropped_at_the_start_of_the_next_tick() {
    let profile = small();
    let mut filled = order("filled", alpha(), MarketSide::Sell, 0.0, 1.0, 1);
    filled.status = OrderStatus::Filled;
    let mut cancelled = order("cancelled", alpha(), MarketSide::Sell, 1.0, 1.0, 1);
    cancelled.status = OrderStatus::Cancelled;
    let mut expired = order("expired", alpha(), MarketSide::Sell, 1.0, 1.0, 1);
    expired.expires_tick = 4;
    let mut last_tick = order("last-tick", alpha(), MarketSide::Sell, 1.0, 50.0, 1);
    last_tick.expires_tick = 5;
    let state = market_world(vec![filled, cancelled, expired, last_tick]);
    let after = audit(state, &[], &profile).result.state;
    let left: Vec<&str> = after
        .market_orders
        .keys()
        .map(MarketOrderId::as_str)
        .collect();
    assert_eq!(
        left,
        ["last-tick"],
        "live through its expiry tick, gone after"
    );
    let later = audit(after.with_tick(6), &[], &profile).result.state;
    assert!(later.market_orders.is_empty());
}

#[test]
fn ended_treaties_are_swept_and_overdue_ones_expire() {
    let profile = small();
    let treaty = |id: &str, status, expires| Treaty {
        id: TreatyId::new(id),
        treaty_type: TreatyType::TradePact,
        parties: vec![alpha(), beta()],
        terms: BTreeMap::new(),
        signed_tick: 0,
        expires_tick: expires,
        status,
    };
    let state = world(10.0, 10.0, 10.0)
        .with_treaty(treaty("broken", TreatyStatus::Broken, 100))
        .with_treaty(treaty("declined", TreatyStatus::Expired, 100))
        .with_treaty(treaty("overdue", TreatyStatus::Active, 4))
        .with_treaty(treaty("last-tick", TreatyStatus::Active, 5))
        .with_treaty(treaty("running", TreatyStatus::Active, 100));
    let after = audit(state, &[], &profile).result.state;
    let status = |id: &str| after.treaties.get(&TreatyId::new(id)).map(|t| t.status);
    assert_eq!(status("broken"), None);
    assert_eq!(status("declined"), None);
    assert_eq!(status("overdue"), Some(TreatyStatus::Expired));
    assert_eq!(status("last-tick"), Some(TreatyStatus::Active));
    assert_eq!(status("running"), Some(TreatyStatus::Active));
}

#[test]
fn a_fleet_with_no_ships_left_is_removed() {
    let profile = small();
    // Rich enough to pay the living fleet's upkeep: no attrition this tick.
    let rich = ResourceBundle::new(1000.0, 1000.0, 1000.0, 1000.0, 0.0);
    let state = GameState::new(SEED, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha(), rich))
        .with_system(system("a", None, Vec::new()))
        .with_fleet(fleet("dead", alpha(), "a", "corvette", 0))
        .with_fleet(fleet("alive", alpha(), "a", "corvette", 1));
    let after = audit(state, &[], &profile).result.state;
    let left: Vec<&str> = after.fleets.keys().map(FleetId::as_str).collect();
    assert_eq!(left, ["alive"]);
    assert_eq!(after.validate_strict(), Ok(()));
}

/// One proposal per pair and type, however often it is re-sent.
#[test]
fn repeated_proposals_do_not_pile_up() {
    let profile = small();
    let propose = |from: FactionId, to: FactionId, order| {
        sa(
            from,
            Action::ProposeTreaty {
                to,
                treaty_type: TreatyType::TradePact,
                terms: BTreeMap::new(),
                duration: None,
            },
            order,
        )
    };
    let mut state = world(10.0, 10.0, 10.0);
    for _ in 0..5 {
        let tick = state.tick;
        let batch = [
            propose(alpha(), beta(), 0),
            propose(alpha(), beta(), 1),
            propose(beta(), alpha(), 0),
        ];
        state = audit(state, &batch, &profile)
            .result
            .state
            .with_tick(tick + 1);
    }
    assert_eq!(state.treaties.len(), 1);
}

// ===== Espionage details =====

/// Unrest takes the population from the planets too; otherwise the next
/// population pass recomputes the system total from untouched planets and the
/// loss evaporates.
#[test]
fn unrest_takes_population_from_the_planets() {
    let mut profile = small();
    for odds in profile.espionage.success_base.values_mut() {
        *odds = 1.0;
    }
    profile.espionage.cost.clear();
    profile.espionage.unrest_population_loss = 7;
    let mut target = system(
        "b",
        Some(beta()),
        vec![planet("p1", 1, 5), planet("p2", 1, 5)],
    );
    target.population = 10;
    let mut state = world(0.0, 0.0, 0.0).with_system(target);
    let slice = [sa(
        alpha(),
        Action::Espionage {
            target: beta(),
            operation_type: EspionageOperation::InciteUnrest,
        },
        0,
    )];
    let mut ledger = stellar_engine::resolve::SpendLedger::new();
    stellar_engine::resolve::espionage::resolve(&mut state, &slice, SEED, 5, &profile, &mut ledger);
    let hit = &state.systems[&sys("b")];
    assert_eq!(hit.population, 3);
    let planets: Vec<i64> = hit.planets.iter().map(|p| p.population).collect();
    assert_eq!(planets, [0, 3]);
}

/// An operation the spy cannot pay for does not run (the JVM ran it and
/// floored the spy's stockpile at zero: free espionage for the broke).
#[test]
fn an_espionage_operation_that_cannot_be_paid_for_does_not_run() {
    let mut profile = small();
    for odds in profile.espionage.success_base.values_mut() {
        *odds = 1.0;
    }
    let state = world(0.0, 100.0, 0.0);
    let op = sa(
        alpha(),
        Action::Espionage {
            target: beta(),
            operation_type: EspionageOperation::Scout,
        },
        0,
    );
    let after = audit(state, &[op], &profile).result.state;
    assert!(!after.factions[&beta()].revealed_intel.contains(&alpha()));
}

// ===== 13. Kinetic actions need the fleet in range (docs 03 §C) =====

/// `home` — `mid` — `far` in a line; alpha's fleet at `home`, beta owns `mid`
/// and `far`, and the two are at war.
fn front() -> (GameState, LaneNetwork) {
    let rich = ResourceBundle::new(1000.0, 1000.0, 1000.0, 1000.0, 0.0);
    let state = GameState::new(SEED, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha(), rich))
        .with_faction(faction(beta(), rich))
        .with_system(system("home", Some(alpha()), vec![planet("p-home", 2, 10)]))
        .with_system(system("mid", Some(beta()), vec![planet("p-mid", 2, 10)]))
        .with_system(system("far", Some(beta()), vec![planet("p-far", 2, 10)]))
        .with_fleet(fleet("fa", alpha(), "home", "corvette", 5))
        .with_war(alpha(), beta(), 0)
        .unwrap();
    let network = LaneNetwork::builder()
        .add_lane(sys("home"), sys("mid"), 2)
        .unwrap()
        .add_lane(sys("mid"), sys("far"), 2)
        .unwrap()
        .build();
    (state, network)
}

fn assault(system: &str) -> Action {
    Action::Attack {
        fleet: FleetId::new("fa"),
        target: stellar_engine::action::AttackTarget::System {
            system: sys(system),
        },
    }
}

/// The JVM let a parked fleet assault — and capture — any system on the map
/// without moving: two bots swapped a pair of undefended systems every tick
/// from five lanes away. A strike needs the fleet at the target or one lane
/// hop from it.
#[test]
fn an_assault_needs_the_fleet_within_one_lane_hop() {
    use stellar_engine::validation::validator::validate;
    let profile = small();
    let (state, network) = front();

    // One hop away: in range.
    assert!(validate(&state, &alpha(), &assault("mid"), &profile, &network).is_valid());
    let near = Resolver::resolve_audited(
        state.clone(),
        &[sa(alpha(), assault("mid"), 0)],
        &profile,
        SEED,
        &network,
    )
    .result;
    assert_eq!(near.state.systems[&sys("mid")].owner, Some(alpha()));

    // Two hops away: rejected, and the resolver would not fight it either.
    let verdict = validate(&state, &alpha(), &assault("far"), &profile, &network);
    assert_eq!(verdict.code(), Some(RejectionReason::NotAdjacent));
    let distant = Resolver::resolve_audited(
        state.clone(),
        &[sa(alpha(), assault("far"), 0)],
        &profile,
        SEED,
        &network,
    )
    .result;
    assert_eq!(distant.state.systems[&sys("far")].owner, Some(beta()));
    assert_eq!(
        count(&distant.events, |e| matches!(
            e,
            PublicEvent::BattleResolved { .. } | PublicEvent::SystemCaptured { .. }
        )),
        0
    );

    // Without a lane graph range is not modelled (as for MoveFleet paths).
    assert!(validate_without_network(&state, &alpha(), &assault("far"), &profile).is_valid());
}

/// A fleet under way is on a lane, not in range of anything.
#[test]
fn a_fleet_in_transit_cannot_strike() {
    use stellar_engine::validation::validator::validate;
    let profile = small();
    let (state, network) = front();
    let launched = Resolver::resolve_audited(
        state,
        &[sa(
            alpha(),
            Action::MoveFleet {
                fleet: FleetId::new("fa"),
                path: vec![sys("mid")],
                destination: sys("mid"),
            },
            0,
        )],
        &profile,
        SEED,
        &network,
    )
    .result
    .state
    .with_tick(6);
    assert!(launched.fleets[&FleetId::new("fa")].en_route());
    let verdict = validate(&launched, &alpha(), &assault("mid"), &profile, &network);
    assert_eq!(verdict.code(), Some(RejectionReason::NotAdjacent));
}

/// Blockades and raids are "positioned on the route/system" too.
#[test]
fn a_blockade_or_raid_needs_the_fleet_in_range() {
    use stellar_engine::action::BlockadeTarget;
    use stellar_engine::validation::validator::validate;
    let profile = small();
    let (state, network) = front();
    let blockade = |system: &str| Action::Blockade {
        fleet: FleetId::new("fa"),
        target: BlockadeTarget::System {
            system: sys(system),
        },
    };
    assert!(validate(&state, &alpha(), &blockade("mid"), &profile, &network).is_valid());
    assert_eq!(
        validate(&state, &alpha(), &blockade("far"), &profile, &network).code(),
        Some(RejectionReason::NotAdjacent)
    );
    let before = sha(&state);
    let after = Resolver::resolve_audited(
        state.clone(),
        &[sa(alpha(), blockade("far"), 0)],
        &profile,
        SEED,
        &network,
    )
    .result
    .state;
    let quiet = Resolver::resolve_audited(state, &[], &profile, SEED, &network)
        .result
        .state;
    assert_ne!(before, sha(&after), "the tick still runs");
    assert_eq!(
        sha(&after),
        sha(&quiet),
        "an out-of-range blockade does nothing"
    );
}

fn sha(state: &GameState) -> String {
    stellar_engine::hash::sha256_hex(state)
}
