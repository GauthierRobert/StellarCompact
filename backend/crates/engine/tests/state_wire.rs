//! The state snapshot's JSON wire form and canonical hash, checked against
//! vectors recorded from the original JVM engine.

use serde_json::{Value, json};
use stellar_engine::hash::{canonical, sha256_hex};
use stellar_engine::state::{
    ActiveSystem, Faction, FactionId, Fleet, FleetStance, GameState, MarketOrder, ResourceBundle,
    SystemId, WarState,
};
use stellar_engine::testkit::samples;

/// The sample snapshot as serialised by the JVM engine (Jackson).
const JVM_STATE_JSON: &str = include_str!("data/sample_state.jvm.json");
/// Its canonical text form there.
const JVM_STATE_CANONICAL: &str = include_str!("data/sample_state.canonical.txt");
/// And the SHA-256 of that text.
const JVM_STATE_HASH: &str = "6f4c8c3420e106d492e2789b25a99f3d8194aeb1c6fb562a14eaafd206ad56ac";

fn parse<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(json)
}

#[test]
fn canonical_form_and_hash_match_the_reference() {
    let state = samples::game_state();
    assert_eq!(canonical(&state), JVM_STATE_CANONICAL);
    assert_eq!(sha256_hex(&state), JVM_STATE_HASH);
}

#[test]
fn serialised_json_matches_the_reference() {
    let ours = serde_json::to_value(samples::game_state()).unwrap();
    let theirs: Value = serde_json::from_str(JVM_STATE_JSON).unwrap();
    assert_eq!(ours, theirs);
}

#[test]
fn reference_json_parses_to_the_same_snapshot() {
    let parsed: GameState = parse(JVM_STATE_JSON).unwrap();
    assert_eq!(parsed, samples::game_state());
    assert_eq!(sha256_hex(&parsed), JVM_STATE_HASH);
}

#[test]
fn json_round_trips_and_preserves_the_hash() {
    let original = samples::game_state();
    let json = serde_json::to_string(&original).unwrap();
    let round_tripped: GameState = parse(&json).unwrap();
    assert_eq!(round_tripped, original);
    assert_eq!(sha256_hex(&round_tripped), sha256_hex(&original));
    // Serialisation itself is deterministic (ordered maps).
    assert_eq!(serde_json::to_string(&round_tripped).unwrap(), json);
}

#[test]
fn hash_is_stable_and_independent_of_build_order() {
    let state = samples::game_state();
    assert_eq!(sha256_hex(&state), sha256_hex(&state));
    assert_eq!(sha256_hex(&samples::game_state()), sha256_hex(&state));

    // Rebuild with every collection filled in reverse order.
    let mut rebuilt = GameState::new(
        state.game_seed,
        state.tick,
        state.status,
        state.balance_profile_name.clone(),
        state.balance_profile_version,
    );
    for faction in state.factions.values().rev() {
        rebuilt.put_faction(faction.clone());
    }
    for system in state.systems.values().rev() {
        rebuilt.put_system(system.clone());
    }
    for fleet in state.fleets.values().rev() {
        rebuilt.put_fleet(fleet.clone());
    }
    for treaty in state.treaties.values() {
        rebuilt.put_treaty(treaty.clone());
    }
    for route in state.routes.values() {
        rebuilt.put_route(route.clone());
    }
    for order in state.market_orders.values() {
        rebuilt.put_market_order(order.clone());
    }
    let (a, b) = (FactionId::new("faction-A"), FactionId::new("faction-B"));
    assert_eq!(rebuilt.declare_war(a, b, 3), Ok(true));
    assert_eq!(rebuilt, state);
    assert_eq!(sha256_hex(&rebuilt), JVM_STATE_HASH);
}

#[test]
fn updates_change_only_the_targeted_slice() {
    let original = samples::game_state();
    let ticked = original.clone().with_tick(8);
    assert_eq!(ticked.tick, 8);
    assert_eq!(original.tick, 7);
    assert_ne!(sha256_hex(&ticked), sha256_hex(&original));

    let f_a = FactionId::new("faction-A");
    let current = original.factions[&f_a].clone();
    let stockpiles = current
        .stockpiles
        .plus(ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 0.0));
    let updated = original
        .clone()
        .with_faction(current.with_stockpiles(stockpiles));
    assert_eq!(updated.factions[&f_a].stockpiles.energy, 101.0);
    assert_eq!(original.factions[&f_a].stockpiles.energy, 100.0);
    assert_eq!(updated.factions.len(), original.factions.len());
    assert_eq!(updated.systems, original.systems);
    assert_ne!(sha256_hex(&updated), sha256_hex(&original));
}

#[test]
fn a_single_field_change_moves_the_hash() {
    let original = samples::game_state();
    let mut changed = original.clone();
    if let Some(system) = changed.systems.get_mut(&SystemId::new("sys-home")) {
        system.loyalty = 0.99;
    }
    assert_ne!(sha256_hex(&changed), sha256_hex(&original));
}

#[test]
fn war_start_tick_is_hashed_but_not_part_of_identity() {
    let (a, b) = (FactionId::new("faction-A"), FactionId::new("faction-B"));
    let mut state = samples::game_state();
    assert!(state.at_war(&a, &b));
    assert!(state.at_war(&b, &a));
    // Declaring an existing war again is a no-op that keeps the first start tick.
    assert_eq!(state.declare_war(b.clone(), a.clone(), 99), Ok(false));
    assert_eq!(sha256_hex(&state), JVM_STATE_HASH);
    assert!(state.declare_war(a.clone(), a, 1).is_err());
}

#[test]
fn resource_bundle_arithmetic() {
    let a = ResourceBundle::new(10.0, 10.0, 10.0, 10.0, 10.0);
    let cost = ResourceBundle::new(3.0, 0.0, 12.0, 0.0, 0.0);
    assert!(!a.can_afford(cost), "cannot afford 12 food from 10");
    assert!(a.can_afford(ResourceBundle::new(10.0, 0.0, 0.0, 0.0, 0.0)));
    assert_eq!(a.scale(2.0).energy, 20.0);
    assert_eq!(a.energy, 10.0);
    assert_eq!(
        a.plus(cost),
        ResourceBundle::new(13.0, 10.0, 22.0, 10.0, 10.0)
    );
    assert_eq!(
        a.minus(cost),
        ResourceBundle::new(7.0, 10.0, -2.0, 10.0, 10.0)
    );
}

// ---- what the wire tolerates and what it refuses (as the reference does) ----

#[test]
fn optional_and_additive_fields_may_be_absent() {
    let fleet: Fleet = parse(r#"{"id":"f","owner":"o","stance":"BALANCED","ships":[]}"#).unwrap();
    assert_eq!(fleet.location, None);
    assert_eq!(fleet.enroute_path, None);
    assert_eq!(fleet.eta_ticks, None);
    assert_eq!(fleet.stance, FleetStance::Balanced);

    let faction: Faction =
        parse(r#"{"id":"f","name":"n","stockpiles":{},"techProgress":{}}"#).unwrap();
    assert_eq!(faction.reputation, 0.0);
    assert_eq!(faction.stockpiles, ResourceBundle::ZERO);
    assert!(faction.revealed_intel.is_empty());
    assert!(faction.explored_systems.is_empty());

    let system: ActiveSystem = parse(
        r#"{"id":"s","name":"n","coords":{"x":1,"y":2},"planets":[],"population":1,"loyalty":0.5}"#,
    )
    .unwrap();
    assert_eq!(system.owner, None);

    let state: GameState = parse(
        r#"{"gameSeed":1,"tick":0,"status":"RUNNING","balanceProfileName":"x",
            "balanceProfileVersion":1,"factions":{},"systems":{},"fleets":{},"treaties":{},
            "routes":{},"marketOrders":{}}"#,
    )
    .unwrap();
    assert!(state.wars.is_empty());
}

#[test]
fn required_collections_must_be_present() {
    assert!(parse::<Fleet>(r#"{"id":"f","owner":"o","stance":"BALANCED"}"#).is_err());
    assert!(parse::<Faction>(r#"{"id":"f","name":"n","stockpiles":{}}"#).is_err());
    assert!(
        parse::<GameState>(
            r#"{"gameSeed":1,"tick":0,"status":"RUNNING","balanceProfileName":"x",
                "balanceProfileVersion":1}"#
        )
        .is_err()
    );
}

#[test]
fn unknown_keys_and_invalid_values_are_refused() {
    let mut json: Value = serde_json::from_str(JVM_STATE_JSON).unwrap();
    json["bogus"] = json!(1);
    assert!(serde_json::from_value::<GameState>(json).is_err());

    let mut json: Value = serde_json::from_str(JVM_STATE_JSON).unwrap();
    json["systems"]["sys-home"]["bogus"] = json!(1);
    assert!(serde_json::from_value::<GameState>(json).is_err());

    // A blank id, a lower-case enum constant and a negative ship count.
    for (pointer, bad) in [
        ("/fleets/fleet-1/owner", json!(" ")),
        ("/status", json!("running")),
        ("/fleets/fleet-1/ships/0/count", json!(-1)),
    ] {
        let mut json: Value = serde_json::from_str(JVM_STATE_JSON).unwrap();
        *json.pointer_mut(pointer).unwrap() = bad;
        assert!(
            serde_json::from_value::<GameState>(json).is_err(),
            "{pointer}"
        );
    }
}

#[test]
fn wars_normalise_their_pair_on_the_wire() {
    let war: WarState = parse(r#"{"a":"z","b":"a","sinceTick":3}"#).unwrap();
    assert_eq!(war.a().as_str(), "a");
    assert_eq!(war.b().as_str(), "z");
    assert_eq!(war.since_tick(), 3);
    assert_eq!(
        serde_json::to_string(&war).unwrap(),
        r#"{"a":"a","b":"z","sinceTick":3}"#
    );
    assert!(parse::<WarState>(r#"{"a":"a","b":"a","sinceTick":3}"#).is_err());
}

#[test]
fn market_order_wire_shape() {
    let order: MarketOrder = parse(
        r#"{"id":"o","hubSystem":"s","faction":"f","side":"BUY","resource":"FOOD","quantity":1,
            "price":1,"placedTick":1,"expiresTick":2,"addressee":null,"status":"OPEN"}"#,
    )
    .unwrap();
    assert!(!order.is_directed());
    assert!(order.is_live());
    assert!(!order.is_expired(2));
    assert!(order.is_expired(3));
    let json = serde_json::to_value(&order).unwrap();
    assert_eq!(json["addressee"], Value::Null);
    assert_eq!(json["quantity"], json!(1.0));
}
