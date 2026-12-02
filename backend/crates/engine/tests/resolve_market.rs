//! The order book: price-time priority per hub and resource, clearing at the
//! resting order's price, with both sides clamped to what they hold.

use std::collections::BTreeMap;

use stellar_engine::action::Action;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SubmittedAction};
use stellar_engine::state::{
    ActiveSystem, Coords, Faction, FactionId, GameState, GameStatus, MarketOrder, MarketOrderId,
    MarketSide, OrderStatus, PhysicalResource, ResourceBundle, SystemId,
};
use stellar_engine::testkit::resolve::{alpha, beta, profile};

fn hub1() -> SystemId {
    SystemId::new("hub1")
}
fn hub2() -> SystemId {
    SystemId::new("hub2")
}

fn faction(id: FactionId, stock: ResourceBundle) -> Faction {
    let name = format!("F-{id}");
    Faction::new(id, name, 0.0, stock, BTreeMap::new())
}

const fn stock(energy: f64, minerals: f64) -> ResourceBundle {
    ResourceBundle::new(energy, minerals, 0.0, 0.0, 0.0)
}

fn open(
    id: &str,
    hub: SystemId,
    who: FactionId,
    side: MarketSide,
    qty: f64,
    price: f64,
    tick: i64,
) -> MarketOrder {
    MarketOrder {
        id: MarketOrderId::new(id),
        hub_system: hub,
        faction: who,
        side,
        resource: PhysicalResource::Minerals,
        quantity: qty,
        price,
        placed_tick: tick,
        expires_tick: 1_000,
        addressee: None,
        status: OrderStatus::Open,
    }
}

fn sell(id: &str, hub: SystemId, qty: f64, price: f64, tick: i64) -> MarketOrder {
    open(id, hub, alpha(), MarketSide::Sell, qty, price, tick)
}

fn buy(id: &str, hub: SystemId, qty: f64, price: f64, tick: i64) -> MarketOrder {
    open(id, hub, beta(), MarketSide::Buy, qty, price, tick)
}

fn hub(id: SystemId, name: &str, at: i64) -> ActiveSystem {
    ActiveSystem {
        id,
        name: name.to_owned(),
        coords: Coords::new(at, at),
        owner: None,
        planets: Vec::new(),
        population: 0,
        loyalty: 1.0,
    }
}

/// Alpha (the seller) and beta (the buyer) with the given holdings, at tick 5.
fn state(
    alpha_stock: ResourceBundle,
    beta_stock: ResourceBundle,
    orders: Vec<MarketOrder>,
) -> GameState {
    let mut s = GameState::new(7, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha(), alpha_stock))
        .with_faction(faction(beta(), beta_stock))
        .with_system(hub(hub1(), "hub-1", 0))
        .with_system(hub(hub2(), "hub-2", 1));
    for o in orders {
        s.put_market_order(o);
    }
    s
}

/// The usual pair: a seller with 10 minerals, a buyer with 100 energy.
fn usual(orders: Vec<MarketOrder>) -> GameState {
    state(stock(0.0, 10.0), stock(100.0, 0.0), orders)
}

fn resolve_market(before: GameState) -> GameState {
    let seed = before.game_seed;
    Resolver::resolve(before, &[], &profile(), seed, &LaneNetwork::empty())
}

fn order<'a>(s: &'a GameState, id: &str) -> &'a MarketOrder {
    &s.market_orders[&MarketOrderId::new(id)]
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

fn energy(s: &GameState, f: &FactionId) -> f64 {
    s.factions[f].stockpiles.energy
}
fn minerals(s: &GameState, f: &FactionId) -> f64 {
    s.factions[f].stockpiles.minerals
}

#[test]
fn crossing_orders_fill_fully_and_clear_at_resting_maker_price() {
    let after = resolve_market(usual(vec![
        sell("s", hub1(), 10.0, 2.0, 1),
        buy("b", hub1(), 10.0, 3.0, 2),
    ]));
    assert_eq!(order(&after, "s").status, OrderStatus::Filled);
    assert_eq!(order(&after, "b").status, OrderStatus::Filled);
    close(energy(&after, &alpha()), 20.0);
    close(minerals(&after, &alpha()), 0.0);
    close(energy(&after, &beta()), 80.0);
    close(minerals(&after, &beta()), 10.0);
}

#[test]
fn clears_at_resting_buy_price_when_buy_is_the_maker() {
    let after = resolve_market(usual(vec![
        buy("b", hub1(), 10.0, 3.0, 1),
        sell("s", hub1(), 10.0, 2.0, 2),
    ]));
    close(energy(&after, &alpha()), 30.0);
    close(energy(&after, &beta()), 70.0);
}

#[test]
fn non_crossing_orders_rest_untouched() {
    let after = resolve_market(usual(vec![
        sell("s", hub1(), 10.0, 5.0, 1),
        buy("b", hub1(), 10.0, 3.0, 2),
    ]));
    assert_eq!(order(&after, "s").status, OrderStatus::Open);
    assert_eq!(order(&after, "b").status, OrderStatus::Open);
    close(minerals(&after, &alpha()), 10.0);
    close(energy(&after, &beta()), 100.0);
}

#[test]
fn partial_fill_leaves_maker_remainder_resting() {
    let after = resolve_market(usual(vec![
        sell("s", hub1(), 10.0, 2.0, 1),
        buy("b", hub1(), 4.0, 3.0, 2),
    ]));
    assert_eq!(order(&after, "s").status, OrderStatus::PartiallyFilled);
    close(order(&after, "s").quantity, 6.0);
    assert_eq!(order(&after, "b").status, OrderStatus::Filled);
    close(energy(&after, &alpha()), 8.0);
    close(minerals(&after, &beta()), 4.0);
}

#[test]
fn prices_differ_per_hub_from_their_own_books() {
    let before = state(
        stock(0.0, 20.0),
        stock(200.0, 0.0),
        vec![
            sell("s1", hub1(), 5.0, 2.0, 1),
            buy("b1", hub1(), 5.0, 4.0, 2),
            sell("s2", hub2(), 5.0, 7.0, 1),
            buy("b2", hub2(), 5.0, 9.0, 2),
        ],
    );
    let after = resolve_market(before);
    assert_eq!(order(&after, "s1").status, OrderStatus::Filled);
    assert_eq!(order(&after, "s2").status, OrderStatus::Filled);
    close(energy(&after, &alpha()), 45.0);
    close(energy(&after, &beta()), 155.0);
}

#[test]
fn escrow_clamps_sell_to_goods_held_no_negative_stockpile() {
    let before = state(
        stock(0.0, 3.0),
        stock(100.0, 0.0),
        vec![
            sell("s", hub1(), 10.0, 2.0, 1),
            buy("b", hub1(), 10.0, 3.0, 2),
        ],
    );
    let after = resolve_market(before);
    close(minerals(&after, &alpha()), 0.0);
    close(energy(&after, &alpha()), 6.0);
    close(minerals(&after, &beta()), 3.0);
    close(energy(&after, &beta()), 94.0);
}

#[test]
fn escrow_clamps_buy_to_currency_held() {
    let before = state(
        stock(0.0, 10.0),
        stock(8.0, 0.0),
        vec![
            sell("s", hub1(), 10.0, 2.0, 1),
            buy("b", hub1(), 10.0, 3.0, 2),
        ],
    );
    let after = resolve_market(before);
    close(minerals(&after, &beta()), 4.0);
    close(energy(&after, &beta()), 0.0);
}

#[test]
fn time_priority_fills_the_earlier_sell_first_at_same_price() {
    let after = resolve_market(usual(vec![
        sell("sEarly", hub1(), 5.0, 2.0, 1),
        sell("sLate", hub1(), 5.0, 2.0, 3),
        buy("b", hub1(), 5.0, 3.0, 2),
    ]));
    assert_eq!(order(&after, "sEarly").status, OrderStatus::Filled);
    assert_eq!(order(&after, "sLate").status, OrderStatus::Open);
}

#[test]
fn matching_is_insensitive_to_book_insertion_order() {
    let s = sell("s", hub1(), 10.0, 2.0, 1);
    let b = buy("b", hub1(), 10.0, 3.0, 2);
    let forward = resolve_market(usual(vec![s.clone(), b.clone()]));
    let reverse = resolve_market(usual(vec![b, s]));
    assert_eq!(sha256_hex(&forward), sha256_hex(&reverse));
}

#[test]
fn matching_is_deterministic_across_runs() {
    let orders = vec![
        sell("s", hub1(), 10.0, 2.0, 1),
        buy("b", hub1(), 7.0, 3.0, 2),
    ];
    let first = resolve_market(usual(orders.clone()));
    let second = resolve_market(usual(orders.into_iter().rev().collect()));
    assert_eq!(sha256_hex(&first), sha256_hex(&second));
}

#[test]
fn expired_order_does_not_match() {
    let mut expired = sell("s", hub1(), 10.0, 2.0, 1);
    expired.expires_tick = 4;
    let after = resolve_market(usual(vec![expired, buy("b", hub1(), 10.0, 3.0, 2)]));
    assert!(
        !after.market_orders.contains_key(&MarketOrderId::new("s")),
        "an order already expired when the tick began is dropped from the book"
    );
    assert_eq!(
        order(&after, "b").status,
        OrderStatus::Open,
        "and it never matched"
    );
    close(order(&after, "b").quantity, 10.0);
}

#[test]
fn directed_offer_is_not_matched_on_the_open_book() {
    let mut directed = sell("s", hub1(), 10.0, 2.0, 1);
    directed.addressee = Some(beta());
    let after = resolve_market(usual(vec![directed, buy("b", hub1(), 10.0, 3.0, 2)]));
    assert_eq!(order(&after, "s").status, OrderStatus::Open);
    assert_eq!(order(&after, "b").status, OrderStatus::Open);
}

#[test]
fn influence_cannot_be_traded() {
    // The tradable set is closed: the four physical resources, never influence.
    let tradable = |r: PhysicalResource| match r {
        PhysicalResource::Energy
        | PhysicalResource::Minerals
        | PhysicalResource::Food
        | PhysicalResource::Tech => true,
    };
    assert!(tradable(PhysicalResource::Energy));
}

#[test]
fn empty_book_is_a_no_op() {
    let before = GameState::new(7, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(
            alpha(),
            ResourceBundle::new(10.0, 10.0, 10.0, 10.0, 0.0),
        ))
        .with_system(hub(hub1(), "hub-1", 0))
        .with_system(hub(hub2(), "hub-2", 1));
    let after = resolve_market(before.clone());
    assert_eq!(sha256_hex(&after), sha256_hex(&before));
}

#[test]
fn unrelated_propose_trade_action_does_not_disturb_the_book() {
    let before = usual(vec![
        sell("s", hub1(), 10.0, 2.0, 1),
        buy("b", hub1(), 10.0, 3.0, 2),
    ]);
    let actions = vec![SubmittedAction::new(
        alpha(),
        Action::ProposeTrade {
            to: beta(),
            give: ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 0.0),
            receive: ResourceBundle::ZERO,
            expires_in: None,
        },
        0,
    )];
    let after = Resolver::resolve(before, &actions, &profile(), 7, &LaneNetwork::empty());
    assert_eq!(order(&after, "s").status, OrderStatus::Filled);
    assert_eq!(order(&after, "b").status, OrderStatus::Filled);
}
