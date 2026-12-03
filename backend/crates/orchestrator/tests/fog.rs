//! Fog-of-war: what a faction's `WorldView` may and may not contain.
//!
//! The first block ports the Java `WorldViewBuilderTest`; the rest pins the wire
//! shape and hammers the builder with generated states looking for leaks.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use stellar_engine::action::Message;
use stellar_engine::state::{
    Biome, Building, BuildingStatus, BuildingType, FactionId, Fleet, FleetStance, GameState,
    GameStatus, MarketOrder, MarketOrderId, MarketSide, OrderStatus, PhysicalResource, Planet,
    Route, RouteId, RouteKind, RouteStatus, Ship, ShipBuild, ShipBuildId, SystemId, TechId,
    TechProgress, TechStatus, TradeOffer, Treaty, TreatyId, TreatyStatus, TreatyType, VictoryHold,
};
use stellar_orchestrator::view::{
    Inbox, NeighbourView, SystemAdjacency, ViewError, WorldView, WorldViewBuilder,
};

use common::fixtures::*;

fn alpha_view(state: &GameState, adjacency: &SystemAdjacency) -> WorldView {
    WorldViewBuilder::build(state, adjacency, &alpha(), &[]).expect("alpha is seated")
}

fn fog_view() -> WorldView {
    alpha_view(&fog_scenario(), &fog_adjacency())
}

fn neighbour<'a>(view: &'a WorldView, id: &SystemId) -> &'a NeighbourView {
    view.neighbours
        .iter()
        .find(|n| n.system_id == *id)
        .unwrap_or_else(|| panic!("expected neighbour {id} to be present"))
}

fn all_visible_system_ids(view: &WorldView) -> BTreeSet<SystemId> {
    view.own_systems
        .iter()
        .map(|s| s.id.clone())
        .chain(view.neighbours.iter().map(|n| n.system_id.clone()))
        .collect()
}

// ---------------------------------------------------------------- Java port

#[test]
fn own_systems_and_fleets_and_stockpiles_are_visible_in_full() {
    let view = fog_view();
    assert_eq!(view.self_view.id, alpha());
    assert_eq!(view.self_view.stockpiles.minerals, 100.0);
    let own: Vec<_> = view.own_systems.iter().map(|s| s.id.clone()).collect();
    assert_eq!(own, [sys_own()]);
    assert!(!view.own_systems[0].owned_planets.is_empty());
    let fleets: Vec<_> = view.own_fleets.iter().map(|f| f.id.clone()).collect();
    assert_eq!(fleets, [fleet_own()]);
}

#[test]
fn sensor_adjacent_enemy_system_is_revealed_as_fog_limited_neighbour() {
    let view = fog_view();
    assert_eq!(neighbour(&view, &sys_adj_enemy()).owner, Some(enemy()));
}

#[test]
fn allied_system_is_revealed_via_active_alliance_vision() {
    let view = fog_view();
    assert_eq!(neighbour(&view, &sys_ally()).owner, Some(gamma()));
}

#[test]
fn hidden_enemy_system_is_absent_entirely() {
    assert!(!all_visible_system_ids(&fog_view()).contains(&sys_hidden_enemy()));
}

#[test]
fn hidden_enemy_fleet_out_of_sensor_range_is_absent() {
    let view = fog_view();
    // Even an adjacent enemy fleet is not surfaced: neighbours expose ownership only.
    assert!(view.own_fleets.iter().all(|f| f.id == fleet_own()));
    let text = serde_json::to_string(&view).unwrap();
    assert!(!text.contains(fleet_enemy_hidden().as_str()));
    assert!(!text.contains(fleet_enemy_adj().as_str()));
}

#[test]
fn enemy_economy_internals_are_never_in_the_view() {
    let view = fog_view();
    assert_eq!(view.self_view.id, alpha());
    assert_eq!(view.self_view.stockpiles.energy, 100.0);
    // The reputation ledger is common knowledge.
    assert!(view.reputations.iter().any(|r| r.faction_id == enemy()));
    let text = serde_json::to_string(&view).unwrap();
    for secret in [
        "999",
        "888",
        "777",
        "666",
        "555",
        "warpDrive",
        "planetSecret",
        "12345",
    ] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
}

#[test]
fn revealed_neighbour_carries_no_planet_or_economy_detail() {
    let view = fog_view();
    assert!(
        view.own_systems
            .iter()
            .all(|s| s.id != sys_hidden_enemy() && s.id != sys_adj_enemy())
    );
    let adj = neighbour(&view, &sys_adj_enemy());
    assert!(adj.colonisable_planets.is_empty());
    assert_eq!(adj.reachable_via_fleet, None);
    let text = serde_json::to_string(&view).unwrap();
    assert!(!text.contains("planetAdj") && !text.contains("planetAlly"));
}

#[test]
fn only_offers_addressed_to_me_are_visible() {
    let view = fog_view();
    let offers: Vec<_> = view.pending_offers.iter().map(|o| o.id.clone()).collect();
    assert_eq!(offers, [offer_to_alpha()]);
}

#[test]
fn only_treaties_i_am_a_party_to_are_visible() {
    let view = fog_view();
    assert!(!view.treaties.is_empty());
    assert!(view.treaties.iter().all(|t| t.parties.contains(&alpha())));
    assert!(view.treaties.iter().all(|t| t.id != treaty_third_party()));
}

#[test]
fn proposed_alliance_does_not_grant_vision() {
    let view = alpha_view(&fog_scenario_with_proposed_alliance(), &fog_adjacency());
    assert!(!all_visible_system_ids(&view).contains(&sys_ally()));
}

#[test]
fn without_lane_graph_adjacency_reveals_nothing() {
    let view =
        WorldViewBuilder::build_without_inbox(&fog_scenario(), &SystemAdjacency::none(), &alpha())
            .unwrap();
    let visible = all_visible_system_ids(&view);
    assert!(visible.contains(&sys_own()));
    assert!(
        visible.contains(&sys_ally()),
        "allied vision needs no lanes"
    );
    assert!(
        !visible.contains(&sys_adj_enemy()),
        "default-deny without lanes"
    );
    assert!(!visible.contains(&sys_hidden_enemy()));
}

#[test]
fn build_is_deterministic() {
    let state = fog_scenario();
    let a = alpha_view(&state, &fog_adjacency());
    let b = alpha_view(&state, &fog_adjacency());
    assert_eq!(a, b);
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
}

#[test]
fn none_adjacency_reveals_no_neighbours() {
    assert!(SystemAdjacency::none().neighbours(&sys_own()).is_empty());
    assert!(SystemAdjacency::none().is_empty());
}

// ------------------------------------------------------- additional rules

#[test]
fn an_unseated_observer_gets_an_error_not_a_view() {
    let err = WorldViewBuilder::build(&fog_scenario(), &fog_adjacency(), &fid("nobody"), &[]);
    assert_eq!(err, Err(ViewError::UnknownFaction(fid("nobody"))));
}

#[test]
fn a_broken_alliance_no_longer_grants_vision() {
    for status in [TreatyStatus::Broken, TreatyStatus::Expired] {
        let mut state = fog_scenario();
        let treaty = state.treaties.remove(&treaty_alliance()).unwrap();
        state.put_treaty(treaty.with_status(status));
        let view = alpha_view(&state, &fog_adjacency());
        assert!(
            !all_visible_system_ids(&view).contains(&sys_ally()),
            "{status:?}"
        );
    }
}

#[test]
fn a_non_alliance_treaty_grants_no_vision() {
    let mut state = fog_scenario();
    let mut treaty = state.treaties.remove(&treaty_alliance()).unwrap();
    treaty.treaty_type = TreatyType::NonAggression;
    state.put_treaty(treaty);
    let view = alpha_view(&state, &fog_adjacency());
    assert!(!all_visible_system_ids(&view).contains(&sys_ally()));
    assert_eq!(
        view.treaties.len(),
        1,
        "the treaty itself is still mine to see"
    );
}

#[test]
fn a_fleet_extends_sensor_range_by_one_hop_only() {
    // sysOwn - sysAdjEnemy - mid - far ; a fleet parked at sysAdjEnemy sees mid, not far.
    let state = fog_scenario()
        .with_system(neutral_system(
            sid("mid"),
            vec![empty_planet(pid("midP"), 1)],
        ))
        .with_system(neutral_system(sid("far"), vec![]))
        .with_fleet(fleet_at(flid("probe"), alpha(), sys_adj_enemy()));
    let adjacency = SystemAdjacency::of(BTreeMap::from([
        (sys_own(), vec![sys_adj_enemy()]),
        (sys_adj_enemy(), vec![sys_own(), sid("mid")]),
        (sid("mid"), vec![sys_adj_enemy(), sid("far")]),
        (sid("far"), vec![sid("mid")]),
    ]));
    let view = alpha_view(&state, &adjacency);
    let visible = all_visible_system_ids(&view);
    assert!(visible.contains(&sid("mid")));
    assert!(!visible.contains(&sid("far")));
    // Seen, but no fleet parked there: its planets stay unknown.
    assert!(neighbour(&view, &sid("mid")).colonisable_planets.is_empty());
}

#[test]
fn planets_of_a_neutral_system_are_listed_only_under_an_idle_own_fleet() {
    let state = idle_fleet_parked_at_colonisable_neutral();
    let view = alpha_view(&state, &SystemAdjacency::none());
    let n = neighbour(&view, &sys_neutral());
    assert_eq!(
        n.colonisable_planets,
        [planet_n1(), planet_n2()],
        "sorted by id"
    );
    assert_eq!(n.reachable_via_fleet, Some(fleet_a()));
    assert!(n.is_neutral() && n.is_colonisable());

    // The same fleet in transit through the system exposes nothing.
    let mut moving = state.clone();
    let fleet = moving.fleets.remove(&fleet_a()).unwrap();
    moving.put_fleet(fleet.with_travel(Some(sys_neutral()), Some(vec![sys_a()]), Some(2)));
    let view = alpha_view(&moving, &SystemAdjacency::none());
    let n = neighbour(&view, &sys_neutral());
    assert!(n.colonisable_planets.is_empty());
    assert_eq!(n.reachable_via_fleet, None);

    // Somebody else's fleet parked there is not mine to colonise with.
    let mut foreign = state;
    foreign.put_faction(faction(beta(), rich()));
    foreign.put_fleet(fleet_at(fleet_a(), beta(), sys_neutral()));
    let view = alpha_view(&foreign, &fully_connected(&foreign));
    let n = neighbour(&view, &sys_neutral());
    assert!(n.colonisable_planets.is_empty());
    assert_eq!(n.reachable_via_fleet, None);
}

#[test]
fn an_owned_system_under_my_fleet_never_lists_its_planets() {
    let state = fog_scenario().with_fleet(fleet_at(flid("probe"), alpha(), sys_adj_enemy()));
    let view = alpha_view(&state, &fog_adjacency());
    let n = neighbour(&view, &sys_adj_enemy());
    assert!(n.colonisable_planets.is_empty());
    assert_eq!(n.reachable_via_fleet, None);
    assert!(!n.is_colonisable());
}

#[test]
fn only_unlocked_tech_counts_as_known() {
    let mut state = fog_scenario();
    let me = state.factions.remove(&alpha()).unwrap();
    let tech = |id: &str, status| {
        (
            TechId::new(id),
            TechProgress::new(TechId::new(id), status, 1),
        )
    };
    state.put_faction(me.with_tech_progress(BTreeMap::from([
        tech("zeta", TechStatus::Unlocked),
        tech("beta", TechStatus::Researching),
        tech("alpha", TechStatus::Unlocked),
    ])));
    let view = alpha_view(&state, &fog_adjacency());
    assert_eq!(
        view.self_view.tech_known,
        [TechId::new("alpha"), TechId::new("zeta")]
    );
}

#[test]
fn the_inbox_is_delivered_to_its_recipient_only() {
    let state = fog_scenario();
    let inbox = Inbox::empty()
        .route(&enemy(), &[Message::new(alpha(), "for alpha")], 5)
        .route(&enemy(), &[Message::new(gamma(), "for gamma only")], 5);
    let for_alpha = WorldViewBuilder::build(
        &state,
        &fog_adjacency(),
        &alpha(),
        inbox.for_recipient(&alpha()),
    )
    .unwrap();
    assert_eq!(for_alpha.inbox.len(), 1);
    assert_eq!(for_alpha.inbox[0].from, enemy());
    assert_eq!(for_alpha.inbox[0].text, "for alpha");
    assert_eq!(for_alpha.inbox[0].tick, 5);
    assert!(
        !serde_json::to_string(&for_alpha)
            .unwrap()
            .contains("for gamma only")
    );
}

// --------------------------------------------------------------- wire shape

#[test]
fn the_wire_shape_is_the_jackson_shape_plus_appended_fields() {
    let view = alpha_view(
        &shipyard_with_fleet_parked_at_colonisable_neutral(),
        &SystemAdjacency::none(),
    );
    let expected = json!({
        "tick": 5,
        "self": {
            "id": "alpha", "name": "F-alpha", "reputation": 0.0,
            "stockpiles": {"energy": 1000.0, "minerals": 5000.0, "food": 1000.0,
                           "tech": 1000.0, "influence": 0.0},
            "techKnown": [], "techResearching": []
        },
        "ownSystems": [{
            "id": "sysA", "name": "name-sysA", "owned": true,
            "ownedPlanets": [{"id": "planetA", "slotsTotal": 1, "freeSlots": 0,
                              "firstFreeSlot": -1, "biome": "TERRAN"}],
            "hasShipyard": true, "laneNeighbours": [], "hasActiveShipyard": true,
            "buildings": {"SHIPYARD": 1}
        }],
        "ownFleets": [{
            "id": "fleetA", "location": "sysN", "enRoute": false, "stance": "DEFENSIVE",
            "totalShips": 1, "idle": true, "laneNeighbours": []
        }],
        "neighbours": [{
            "systemId": "sysN", "owner": null, "roughStrength": 0, "lastSeenTick": 5,
            "explored": true, "colonisablePlanets": ["planetN1", "planetN2"],
            "reachableViaFleet": "fleetA", "neutral": true, "colonisable": true
        }],
        "treaties": [],
        "reputations": [{"factionId": "alpha", "reputation": 0.0}],
        "pendingOffers": [],
        "events": [],
        "inbox": [],
        "atWarWith": []
    });
    let actual = serde_json::to_value(&view).unwrap();
    assert_eq!(actual, expected);
    // The fields appended since the JVM recordings come last on the wire, so a
    // positional reader of the old shape is undisturbed.
    let text = serde_json::to_string(&view).unwrap();
    assert!(text.ends_with(r#""inbox":[],"atWarWith":[]}"#), "{text}");
    let top: Vec<&str> = actual
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(top.len(), 11);
    let back: WorldView = serde_json::from_value(actual).unwrap();
    assert_eq!(back, view);
}

#[test]
fn derived_flags_on_the_wire_cannot_be_forged_on_the_way_in() {
    let mut value = serde_json::to_value(fog_view()).unwrap();
    value["ownFleets"][0]["idle"] = json!(false);
    value["neighbours"][0]["colonisable"] = json!(true);
    let parsed: WorldView = serde_json::from_value(value).unwrap();
    assert!(parsed.own_fleets[0].is_idle());
    assert!(!parsed.neighbours[0].is_colonisable());
}

// ------------------------------------------------- generated-state leak hunt

/// SplitMix64: a tiny deterministic generator, so failures reproduce by case number.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap()
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// Everything about one generated world that the leak assertions need.
struct World {
    state: GameState,
    adjacency: SystemAdjacency,
    lanes: BTreeMap<SystemId, Vec<SystemId>>,
    inbox: Inbox,
}

fn fac(i: usize) -> FactionId {
    fid(&format!("fac{i:02}q"))
}

/// Ids are fixed-width with a terminator so none is a substring of another.
fn generate(case: u64) -> World {
    let mut g = Gen(case.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ 0x5EED);
    let factions = 2 + g.below(4);
    let systems = 3 + g.below(10);
    let mut state = GameState::new(
        7,
        1 + (case % 50) as i64,
        GameStatus::Running,
        "small-default",
        1,
    );

    for f in 0..factions {
        // Every stockpile figure is unique to its owner: 9<ff><r>0<case%10>.5
        let amount = |r: usize| 9_000_000.5 + (f * 10_000 + r * 1_000) as f64 + (case % 10) as f64;
        let mut tech = BTreeMap::new();
        for t in 0..g.below(3) {
            let id = TechId::new(format!("tech-of-{}-{t}z", fac(f)));
            let status = if g.chance(60) {
                TechStatus::Unlocked
            } else {
                TechStatus::Researching
            };
            tech.insert(id.clone(), TechProgress::new(id, status, 3));
        }
        let record = stellar_engine::state::Faction::new(
            fac(f),
            format!("name-of-{}", fac(f)),
            (f as f64) / 10.0,
            bundle(amount(1), amount(2), amount(3), amount(4), amount(5)),
            tech,
        );
        state.put_faction(record);
    }

    let sys = |s: usize| sid(&format!("sys{s:02}q"));
    for s in 0..systems {
        let owner = g.chance(65).then(|| fac(g.below(factions)));
        let planets = (0..g.below(4))
            .map(|p| {
                let buildings = if g.chance(40) {
                    vec![Building::new(
                        0,
                        BuildingType::Shipyard,
                        BuildingStatus::Active,
                        0,
                    )]
                } else {
                    Vec::new()
                };
                Planet::new(
                    pid(&format!("planet-{s:02}-{p}q")),
                    Biome::Terran,
                    1 + i32::try_from(g.below(4)).unwrap(),
                    4_400_000 + (s * 10 + p) as i64,
                    buildings,
                )
            })
            .collect();
        let mut record = system(sys(s), (s as i64, 0), owner, planets, 100 + s as i64);
        record.name = format!("name-of-sys{s:02}q");
        state.put_system(record);
    }

    let mut lanes: BTreeMap<SystemId, Vec<SystemId>> = BTreeMap::new();
    for a in 0..systems {
        for b in (a + 1)..systems {
            if g.chance(18) {
                lanes.entry(sys(a)).or_default().push(sys(b));
                lanes.entry(sys(b)).or_default().push(sys(a));
            }
        }
    }

    for n in 0..g.below(systems + 2) {
        let owner = fac(g.below(factions));
        let at = sys(g.below(systems));
        let ships = vec![
            Ship::new(
                format!("hull-of-{owner}-{n:02}z"),
                7_700_000 + i32::try_from(n).unwrap(),
            ),
            Ship::new("corvette", 1 + i32::try_from(g.below(5)).unwrap()),
        ];
        let mut fleet = Fleet::stationed(
            flid(&format!("fleet-{n:02}-of-{owner}")),
            owner,
            at,
            FleetStance::Defensive,
            ships,
        );
        if g.chance(25) {
            let at = fleet.location.clone();
            fleet = fleet.with_travel(at, Some(vec![sys(g.below(systems))]), Some(2));
        }
        state.put_fleet(fleet);
    }

    for n in 0..g.below(5) {
        let a = g.below(factions);
        let b = (a + 1 + g.below(factions - 1)) % factions;
        let kind = if g.chance(60) {
            TreatyType::Alliance
        } else {
            TreatyType::NonAggression
        };
        let status = match g.below(4) {
            0 => TreatyStatus::Proposed,
            1 => TreatyStatus::Broken,
            _ => TreatyStatus::Active,
        };
        state.put_treaty(Treaty {
            id: TreatyId::new(format!("treaty-{n}-{}-{}", fac(a), fac(b))),
            treaty_type: kind,
            parties: vec![fac(a), fac(b)],
            terms: BTreeMap::from([("clause".to_owned(), format!("terms-of-treaty-{n}z"))]),
            signed_tick: 0,
            expires_tick: 500,
            status,
        });
    }

    for n in 0..g.below(6) {
        let from = fac(g.below(factions));
        let to = g.chance(70).then(|| fac(g.below(factions)));
        let label = to
            .as_ref()
            .map_or_else(|| "book".to_owned(), ToString::to_string);
        state.put_market_order(MarketOrder {
            id: MarketOrderId::new(format!("order-{n}-to-{label}")),
            hub_system: sys(g.below(systems)),
            faction: from,
            side: MarketSide::Sell,
            resource: PhysicalResource::Minerals,
            quantity: 6_600_000.0 + n as f64,
            price: 5_500_000.0 + n as f64,
            placed_tick: 0,
            expires_tick: 900,
            addressee: to,
            status: OrderStatus::Open,
        });
    }

    for n in 0..g.below(3) {
        let owner = fac(g.below(factions));
        if n % 2 == 0 {
            // Raided on the previous tick: under escort (no RNG draw).
            let id = RouteId::new(format!("route-{n}-of-{owner}"));
            state
                .marks
                .insert(stellar_engine::state::marks::raid(&id), state.tick - 1);
        }
        state.put_route(Route {
            id: RouteId::new(format!("route-{n}-of-{owner}")),
            owner,
            system_a: sys(g.below(systems)),
            system_b: sys(g.below(systems)),
            kind: RouteKind::Commercial,
            resources: vec![PhysicalResource::Food],
            volume: 3_300_000.0,
            status: RouteStatus::Active,
        });
    }
    if factions > 2 && g.chance(50) {
        state = state.with_war(fac(0), fac(1), 3_210_123).unwrap();
    }
    // The mechanics added since the JVM recordings: shipyard queues, directed
    // offers with both legs, victory holds. All figures are unique plants.
    for n in 0..g.below(4) {
        let owner = fac(g.below(factions));
        let id = ShipBuildId::new(format!("build-{n}-of-{owner}"));
        state.ship_builds.insert(
            id.clone(),
            ShipBuild {
                id,
                owner,
                system: sys(g.below(systems)),
                spec: "dreadnought".to_owned(),
                remaining_ticks: 7,
                queued_tick: 0,
            },
        );
    }
    for n in 0..g.below(5) {
        let from = g.below(factions);
        let to = (from + 1 + g.below(factions - 1)) % factions;
        let id = MarketOrderId::new(format!("deal-{n}-{}-{}", fac(from), fac(to)));
        state.trade_offers.insert(
            id.clone(),
            TradeOffer {
                id,
                from: fac(from),
                to: fac(to),
                give: bundle(1_100_000.0 + n as f64, 0.0, 0.0, 0.0, 0.0),
                receive: bundle(0.0, 2_200_000.0 + n as f64, 0.0, 0.0, 0.0),
                placed_tick: 0,
                expires_tick: 900,
            },
        );
    }
    if g.chance(30) {
        state.victory_holds.insert(
            VictoryHold::CONDITION.to_owned(),
            VictoryHold {
                holders: vec![fac(0)],
                since_tick: 1,
            },
        );
    }

    let mut inbox = Inbox::empty();
    for n in 0..g.below(6) {
        let from = fac(g.below(factions));
        let to = fac(g.below(factions));
        let text = format!("whisper-{n}-for-{to}");
        inbox = inbox.route(&from, &[Message::new(to, text)], state.tick);
    }

    World {
        adjacency: SystemAdjacency::of(lanes.clone()),
        state,
        lanes,
        inbox,
    }
}

/// An independent statement of the visibility rules, written against the raw
/// state rather than the builder's helpers.
fn expected_visible(world: &World, me: &FactionId) -> BTreeSet<SystemId> {
    let state = &world.state;
    let mut anchors: BTreeSet<SystemId> = BTreeSet::new();
    for s in state.systems.values() {
        if s.owner.as_ref() == Some(me) {
            anchors.insert(s.id.clone());
        }
    }
    for f in state.fleets.values() {
        if f.owner == *me {
            anchors.extend(f.location.clone());
        }
    }
    let mut visible = anchors.clone();
    for a in &anchors {
        visible.extend(world.lanes.get(a).into_iter().flatten().cloned());
    }
    for t in state.treaties.values() {
        let active_alliance =
            t.treaty_type == TreatyType::Alliance && t.status == TreatyStatus::Active;
        if active_alliance && t.parties.contains(me) {
            for s in state.systems.values() {
                if s.owner
                    .as_ref()
                    .is_some_and(|o| o != me && t.parties.contains(o))
                {
                    visible.insert(s.id.clone());
                }
            }
        }
    }
    visible.retain(|id| state.systems.contains_key(id));
    visible
}

fn assert_absent(text: &str, needle: &str, what: &str, case: u64, me: &FactionId) {
    assert!(
        !text.contains(needle),
        "case {case}: {what} `{needle}` leaked into {me}'s view:\n{text}"
    );
}

#[test]
fn generated_states_never_leak_another_factions_secrets() {
    let mut views = 0usize;
    let mut neighbours_seen = 0usize;
    let mut hidden_systems = 0usize;
    for case in 0..400u64 {
        let world = generate(case);
        let state = &world.state;
        for me in state.factions.keys() {
            let view =
                WorldViewBuilder::build(state, &world.adjacency, me, world.inbox.for_recipient(me))
                    .unwrap();
            let text = serde_json::to_string(&view).unwrap();
            let value: Value = serde_json::from_str(&text).unwrap();
            views += 1;

            // -- other factions: stockpiles, tech, names.
            for other in state.factions.values().filter(|f| f.id != *me) {
                let s = other.stockpiles;
                for amount in [s.energy, s.minerals, s.food, s.tech, s.influence] {
                    assert_absent(&text, &format!("{amount:?}"), "stockpile", case, me);
                    assert_absent(&text, &format!("{}", amount.trunc()), "stockpile", case, me);
                }
                for tech in other.tech_progress.keys() {
                    assert_absent(&text, tech.as_str(), "tech", case, me);
                }
                assert_absent(&text, &other.name, "faction name", case, me);
            }
            assert_absent(&text, "techProgress", "tech tree", case, me);

            // -- fleets: never anyone else's id, never any composition.
            for fleet in state.fleets.values() {
                if fleet.owner != *me {
                    assert_absent(&text, fleet.id.as_str(), "foreign fleet", case, me);
                }
                for ship in &fleet.ships {
                    if ship.spec != "corvette" {
                        assert_absent(&text, &ship.spec, "ship spec", case, me);
                    }
                }
            }
            assert_absent(&text, "corvette", "ship spec", case, me);
            assert_absent(&text, "\"ships\"", "fleet composition", case, me);

            // -- systems: exactly the ones the rules reveal.
            let visible = expected_visible(&world, me);
            let listed: BTreeSet<SystemId> = all_visible_system_ids(&view);
            assert_eq!(listed, visible, "case {case}: {me} sees the wrong systems");
            for system in state.systems.values() {
                let mine = system.owner.as_ref() == Some(me);
                // What I run or have queued myself names its systems: my own
                // route's endpoints, my own shipyard order's yard, my own book
                // order's hub.
                let named_by_my_own = state
                    .routes
                    .values()
                    .any(|r| r.owner == *me && r.touches(&system.id))
                    || state
                        .ship_builds
                        .values()
                        .any(|b| b.owner == *me && b.system == system.id)
                    || state.market_orders.values().any(|o| {
                        o.faction == *me && o.addressee.is_none() && o.hub_system == system.id
                    });
                if !visible.contains(&system.id) {
                    hidden_systems += 1;
                    // A hidden system may still be where one of my own fleets
                    // is heading from/at — but then it would be an anchor, so
                    // hidden means its id is nowhere at all.
                    if !named_by_my_own {
                        assert_absent(&text, system.id.as_str(), "hidden system", case, me);
                    }
                }
                if !mine {
                    assert_absent(&text, &system.name, "foreign system name", case, me);
                    let parked = state.fleets.values().any(|f| {
                        f.owner == *me
                            && f.location.as_ref() == Some(&system.id)
                            && f.enroute_path.as_ref().is_none_or(Vec::is_empty)
                    });
                    let planets_known = system.owner.is_none() && parked;
                    for planet in &system.planets {
                        if !planets_known {
                            assert_absent(&text, planet.id.as_str(), "foreign planet", case, me);
                        }
                        assert_absent(
                            &text,
                            &planet.population.to_string(),
                            "planet population",
                            case,
                            me,
                        );
                    }
                }
            }
            neighbours_seen += view.neighbours.len();

            // -- neighbours carry exactly the fog-limited keys.
            for n in value["neighbours"].as_array().unwrap() {
                // `surveyed` (the observer's own exploration record) is
                // written only when true.
                let id = n["systemId"].as_str().unwrap();
                let surveyed = state.factions[me]
                    .explored_systems
                    .iter()
                    .any(|s| s.as_str() == id);
                assert_eq!(n.get("surveyed").is_some(), surveyed);
                let keys: BTreeSet<&str> = n
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .filter(|key| *key != "surveyed")
                    .collect();
                assert_eq!(
                    keys,
                    BTreeSet::from([
                        "systemId",
                        "owner",
                        "roughStrength",
                        "lastSeenTick",
                        "explored",
                        "colonisablePlanets",
                        "reachableViaFleet",
                        "neutral",
                        "colonisable",
                    ])
                );
            }

            // -- ledgers: only my treaties, only offers to me; no routes, wars, terms.
            for treaty in state.treaties.values() {
                if !treaty.parties.contains(me) {
                    assert_absent(&text, treaty.id.as_str(), "third-party treaty", case, me);
                }
                for term in treaty.terms.values() {
                    assert_absent(&text, term, "treaty terms", case, me);
                }
            }
            for order in state.market_orders.values() {
                // An offer addressed to me is listed by id; my own book order
                // is listed in full; nothing else of any order is.
                let my_book_order = order.faction == *me && order.addressee.is_none();
                if order.addressee.as_ref() != Some(me) && !my_book_order {
                    assert_absent(&text, order.id.as_str(), "private offer", case, me);
                }
                if !my_book_order {
                    assert_absent(
                        &text,
                        &format!("{}", order.quantity.trunc()),
                        "order size",
                        case,
                        me,
                    );
                    assert_absent(
                        &text,
                        &format!("{}", order.price.trunc()),
                        "order price",
                        case,
                        me,
                    );
                }
            }
            assert_eq!(
                view.orders.len(),
                state
                    .market_orders
                    .values()
                    .filter(|o| o.faction == *me && o.addressee.is_none())
                    .count(),
                "case {case}: {me}'s own book orders"
            );
            // -- routes: mine in full; an enemy's only by id/owner/endpoint and
            // only where one of my parked fleets can strike it; never a volume
            // that is not mine.
            for route in state.routes.values() {
                let mine = route.owner == *me;
                let sighted = state.at_war(me, &route.owner)
                    && state.fleets.values().any(|f| {
                        f.owner == *me
                            && f.enroute_path.as_ref().is_none_or(Vec::is_empty)
                            && f.location.as_ref().is_some_and(|at| {
                                [&route.system_a, &route.system_b].into_iter().any(|end| {
                                    at == end
                                        || world.lanes.get(at).is_some_and(|n| n.contains(end))
                                })
                            })
                    });
                assert_eq!(
                    view.routes.iter().any(|r| r.id == route.id),
                    mine,
                    "case {case}: {me} own route {}",
                    route.id
                );
                assert_eq!(
                    view.sighted_routes.iter().any(|r| r.id == route.id),
                    sighted && !mine,
                    "case {case}: {me} sighted route {}",
                    route.id
                );
                if !mine && !sighted {
                    assert_absent(&text, route.id.as_str(), "route", case, me);
                }
            }
            for sighted in &view.sighted_routes {
                assert!(
                    visible.contains(&sighted.at),
                    "case {case}: sighted at a hidden system"
                );
            }
            if !state.routes.values().any(|r| r.owner == *me) {
                assert_absent(&text, "3300000", "route volume", case, me);
            }
            // -- shipyard queues: only my own.
            for build in state.ship_builds.values() {
                assert_eq!(
                    view.ship_builds.iter().any(|b| b.id == build.id),
                    build.owner == *me,
                    "case {case}: {me} build {}",
                    build.id
                );
                if build.owner != *me {
                    assert_absent(&text, build.id.as_str(), "foreign ship build", case, me);
                }
            }
            if !state.ship_builds.values().any(|b| b.owner == *me) {
                assert_absent(&text, "dreadnought", "foreign hull", case, me);
            }
            // -- directed offers: both legs, only to the two parties.
            for offer in state.trade_offers.values() {
                let party = offer.from == *me || offer.to == *me;
                assert_eq!(
                    view.trade_offers.iter().any(|o| o.id == offer.id),
                    party,
                    "case {case}: {me} offer {}",
                    offer.id
                );
                assert_eq!(
                    view.pending_offers.iter().any(|o| o.id == offer.id),
                    offer.to == *me,
                    "case {case}: {me} pending {}",
                    offer.id
                );
                if !party {
                    assert_absent(&text, offer.id.as_str(), "third-party offer", case, me);
                    for amount in [offer.give.energy, offer.receive.minerals] {
                        assert_absent(&text, &format!("{}", amount.trunc()), "offer leg", case, me);
                    }
                }
            }
            // -- trade hubs: only systems the view already shows.
            for hub in &view.trade_hubs {
                assert!(visible.contains(hub), "case {case}: hub at a hidden system");
            }
            // -- victory holds are public; the price list needs a profile.
            assert_eq!(view.victory_holds.len(), state.victory_holds.len());
            assert!(view.rules.is_none(), "no profile, no price list");
            // The escort flag and a hold's rule need a profile as well.
            assert_absent(&text, "escorted", "raid escort", case, me);
            assert_absent(&text, "requiredTicks", "hold rule", case, me);
            assert_absent(&text, "3210123", "war", case, me);

            // -- inbox: only what was addressed to me.
            for (recipient, messages) in world.inbox.by_recipient() {
                for message in messages {
                    assert_eq!(
                        text.contains(&message.text),
                        recipient == me,
                        "case {case}: message `{}` vs {me}",
                        message.text
                    );
                }
            }
        }
    }
    // The generator must actually exercise both sides of the rules.
    assert!(views > 1000, "{views} views");
    assert!(neighbours_seen > 1000, "{neighbours_seen} neighbours");
    assert!(hidden_systems > 1000, "{hidden_systems} hidden systems");
}

/// The profile-derived parts of a view — the price list, the terraform flags,
/// fleet strength — are functions of the public balance profile and of the
/// observer's own holdings: building with a profile changes nothing else, and
/// nothing another faction keeps secret moves them.
#[test]
fn the_price_list_is_public_configuration_and_the_observers_own_state() {
    let profile = stellar_engine::config::BalanceProfile::small_default();
    let strip = |mut value: Value| {
        let root = value.as_object_mut().unwrap();
        root.remove("rules");
        // The rule a public hold runs under, and the escort a raider would
        // find, are profile-derived too.
        for hold in root
            .get_mut("victoryHolds")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let hold = hold.as_object_mut().unwrap();
            hold.remove("condition");
            hold.remove("requiredTicks");
        }
        for route in root
            .get_mut("sightedRoutes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            route.as_object_mut().unwrap().remove("escorted");
        }
        for fleet in root["ownFleets"].as_array_mut().unwrap() {
            let fleet = fleet.as_object_mut().unwrap();
            fleet.remove("canCapture");
            fleet.remove("strength");
        }
        for system in root["ownSystems"].as_array_mut().unwrap() {
            for planet in system["ownedPlanets"].as_array_mut().unwrap() {
                let planet = planet.as_object_mut().unwrap();
                planet.remove("terraformReady");
                planet.remove("terraformsTo");
            }
        }
        value
    };
    let mut priced = 0usize;
    let mut escorts = 0usize;
    for case in 0..120u64 {
        let world = generate(case);
        for me in world.state.factions.keys() {
            let plain = WorldViewBuilder::build(&world.state, &world.adjacency, me, &[]).unwrap();
            let full = WorldViewBuilder::build_with_profile(
                &world.state,
                &world.adjacency,
                me,
                &[],
                &profile,
            )
            .unwrap();
            // `roughStrength` is the one neighbour field a profile changes:
            // the population, times the public last-stand multiplier while
            // the system is the only one its owner holds (system counts are
            // public: every colony and capture is announced).
            let mut priced_view = strip(serde_json::to_value(&full).unwrap());
            for (seen, bare) in full.neighbours.iter().zip(&plain.neighbours) {
                let system = &world.state.systems[&seen.system_id];
                let last = system.owner.as_ref().is_some_and(|owner| {
                    world
                        .state
                        .systems
                        .values()
                        .filter(|s| s.owner.as_ref() == Some(owner))
                        .count()
                        == 1
                });
                let scale = if last {
                    profile.combat.last_stand_militia_mod
                } else {
                    1.0
                };
                assert_eq!(
                    f64::from(seen.rough_strength),
                    (f64::from(bare.rough_strength) * scale).floor(),
                    "case {case}: {me} strength of {}",
                    seen.system_id
                );
            }
            for (seen, bare) in priced_view["neighbours"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .zip(&plain.neighbours)
            {
                seen["roughStrength"] = bare.rough_strength.into();
            }
            assert_eq!(
                priced_view,
                serde_json::to_value(&plain).unwrap(),
                "case {case}: {me}"
            );
            // The escort flag: only on a route the view already sights, and
            // exactly the route's own raid mark against the public cooldown.
            for sighted in &full.sighted_routes {
                let fresh = world
                    .state
                    .marks
                    .contains_key(&stellar_engine::state::marks::raid(&sighted.id));
                assert_eq!(sighted.escorted, fresh, "case {case}: {me} escort");
                escorts += usize::from(sighted.escorted);
            }
            for hold in &full.victory_holds {
                assert_eq!(hold.condition.as_deref(), Some("DOMINATION"));
                assert_eq!(hold.required_ticks, Some(65));
            }
            let rules = full.rules.clone().expect("a profile gives a price list");
            let alternate = rules.victory_alternate.as_ref().expect("an alternate");
            assert_eq!(alternate.condition, "ECONOMIC");
            assert_eq!(alternate.thresholds["influenceTarget"], 1000.0);
            // The effective share of this table: discounted per seat.
            assert_eq!(
                rules.victory_thresholds["systemPct"],
                profile
                    .victory
                    .domination
                    .share_for(world.state.factions.len())
            );
            assert_eq!(rules.hard_tick_limit, 400);
            assert!(rules.colony_cost.minerals > 0.0);
            priced += 1;

            // Rewrite everything the other factions keep to themselves: the
            // observer's profile-derived view must not move.
            let mut other_world = world.state.clone();
            for faction in other_world.factions.values_mut().filter(|f| f.id != *me) {
                faction.stockpiles = bundle(1.0, 2.0, 3.0, 4.0, 5.0);
                faction.tech_progress.clear();
            }
            other_world.fleets.retain(|_, fleet| fleet.owner == *me);
            other_world
                .ship_builds
                .retain(|_, build| build.owner == *me);
            other_world
                .trade_offers
                .retain(|_, offer| offer.from == *me);
            other_world
                .market_orders
                .retain(|_, order| order.faction == *me);
            for system in other_world
                .systems
                .values_mut()
                .filter(|s| s.owner.as_ref() != Some(me))
            {
                for planet in &mut system.planets {
                    planet.buildings.clear();
                    planet.population = 1;
                }
            }
            let again = WorldViewBuilder::build_with_profile(
                &other_world,
                &world.adjacency,
                me,
                &[],
                &profile,
            )
            .unwrap();
            assert_eq!(again.rules, Some(rules), "case {case}: {me} price list");
            assert_eq!(
                again.own_fleets, full.own_fleets,
                "case {case}: {me} fleets"
            );
            assert_eq!(
                again.own_systems, full.own_systems,
                "case {case}: {me} systems"
            );
        }
    }
    assert!(priced > 300, "{priced} priced views");
    assert!(escorts > 0, "the generator never sighted an escorted route");
}
