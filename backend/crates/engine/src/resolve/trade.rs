//! Directed trade offers and order placement (the action half of the market
//! step; book matching is [`super::market`]).
//!
//! # Directed offers
//!
//! `ProposeTrade` records a [`TradeOffer`]; nothing is reserved. `AcceptTrade`
//! settles it atomically through the ledger — both legs, or neither:
//!
//! * the proposer can no longer deliver `give` → the offer is void and the
//!   proposer loses `trade.reputationPenaltyFailedDelivery`;
//! * the acceptor cannot pay `receive` → nothing happens, the offer stays open;
//! * otherwise both bundles move, the offer closes, both sides gain
//!   `trade.reputationGainPerTrade` (never above `trade.reputationGainCap`)
//!   and [`PublicEvent::TradeCompleted`] is emitted.
//!
//! `DeclineTrade` (addressee) and `WithdrawTrade` (proposer) close the offer.
//! An offer past its `expiresTick` is dropped at the start of the next tick.
//!
//! # Book orders
//!
//! `PlaceOrder` puts an anonymous limit order on a market hub's book; the
//! matching pass that follows in the same step may fill it at once.
//! `WithdrawTrade` also cancels one of the actor's own book orders.

use crate::config::BalanceProfile;
use crate::state::{
    ActiveSystem, BuildingStatus, BuildingType, FactionId, GameState, MarketOrder, MarketOrderId,
    MarketSide, OrderStatus, PhysicalResource, ResourceBundle, SystemId, TradeOffer, TreatyStatus,
    TreatyType,
};

use super::event::PublicEvent;
use super::jmath;
use super::ledger::SpendLedger;
use super::market::currency_of;

/// Drops every directed offer that had expired when the tick began.
pub fn prune_expired(state: &mut GameState) {
    let tick = state.tick;
    state
        .trade_offers
        .retain(|_, offer| !offer.is_expired(tick));
}

fn is_goods(b: ResourceBundle) -> bool {
    [b.energy, b.minerals, b.food, b.tech]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
        && b.influence == 0.0
}

/// The lifetime, in ticks, of an offer or order asked to last `expires_in`.
#[must_use]
pub fn lifetime(expires_in: Option<i32>, default_ticks: i32, max_ticks: i32) -> i64 {
    i64::from(
        expires_in
            .unwrap_or(default_ticks)
            .clamp(1, max_ticks.max(1)),
    )
}

/// Open offers `faction` has made.
#[must_use]
pub fn open_offers_of(state: &GameState, faction: &FactionId) -> usize {
    state
        .trade_offers
        .values()
        .filter(|o| o.from == *faction)
        .count()
}

/// Live book orders `faction` has placed.
#[must_use]
pub fn open_orders_of(state: &GameState, faction: &FactionId) -> usize {
    state
        .market_orders
        .values()
        .filter(|o| o.faction == *faction && !o.is_directed() && o.is_live())
        .count()
}

/// True iff `actor` may trade on the book of `hub`: the system has an active
/// market hub and belongs to the actor or to a faction it has an active trade
/// pact or alliance with.
#[must_use]
pub fn can_trade_at(state: &GameState, actor: &FactionId, hub: &ActiveSystem) -> bool {
    let has_hub = hub.planets.iter().any(|p| {
        p.buildings.iter().any(|b| {
            b.building_type == BuildingType::MarketHub && b.status == BuildingStatus::Active
        })
    });
    has_hub
        && hub
            .owner
            .as_ref()
            .is_some_and(|owner| owner == actor || trade_partners(state, actor, owner))
}

/// True iff `a` and `b` share an active trade pact or alliance.
#[must_use]
pub fn trade_partners(state: &GameState, a: &FactionId, b: &FactionId) -> bool {
    state.treaties.values().any(|t| {
        t.status == TreatyStatus::Active
            && matches!(t.treaty_type, TreatyType::TradePact | TreatyType::Alliance)
            && t.involves(a)
            && t.involves(b)
    })
}

/// Records a directed offer `offer:{actor}:{to}:{tick}:{order}`.
///
/// A no-op when either party is unknown, the parties are the same, a bundle
/// is not a real amount of physical resources (Influence cannot be traded),
/// both bundles are empty, the actor already has
/// `trade.maxOpenOffersPerFaction` offers open, or an identical open offer
/// (same addressee, same bundles) exists.
#[allow(
    clippy::too_many_arguments,
    reason = "one offer plus the shared step context"
)]
pub fn propose(
    state: &mut GameState,
    actor: &FactionId,
    to: &FactionId,
    give: ResourceBundle,
    receive: ResourceBundle,
    expires_in: Option<i32>,
    submission_order: u32,
    tick: i64,
    profile: &BalanceProfile,
) {
    let cfg = &profile.trade;
    if actor == to || !state.factions.contains_key(actor) || !state.factions.contains_key(to) {
        return;
    }
    if !is_goods(give)
        || !is_goods(receive)
        || (jmath::is_zero_bundle(give) && jmath::is_zero_bundle(receive))
    {
        return;
    }
    let cap = usize::try_from(cfg.max_open_offers_per_faction).unwrap_or(0);
    if open_offers_of(state, actor) >= cap {
        return;
    }
    let duplicate = state.trade_offers.values().any(|o| {
        o.from == *actor
            && o.to == *to
            && jmath::bundle_eq(o.give, give)
            && jmath::bundle_eq(o.receive, receive)
    });
    if duplicate {
        return;
    }
    let Ok(id) = MarketOrderId::try_new(format!("offer:{actor}:{to}:{tick}:{submission_order}"))
    else {
        return;
    };
    if state.trade_offers.contains_key(&id) || state.market_orders.contains_key(&id) {
        return;
    }
    let expires_tick = tick.saturating_add(lifetime(
        expires_in,
        cfg.offer_default_ticks,
        cfg.offer_max_ticks,
    ));
    state.trade_offers.insert(
        id.clone(),
        TradeOffer {
            id,
            from: actor.clone(),
            to: to.clone(),
            give,
            receive,
            placed_tick: tick,
            expires_tick,
        },
    );
}

/// Settles the offer `offer_id` for its addressee `actor` (see the
/// [module docs](self)). Falls back to a legacy directed market order.
pub fn accept(
    state: &mut GameState,
    actor: &FactionId,
    offer_id: &MarketOrderId,
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
    events: &mut Vec<PublicEvent>,
) {
    let Some(offer) = state.trade_offers.get(offer_id).cloned() else {
        accept_directed_order(state, actor, offer_id, tick, profile, ledger);
        return;
    };
    if offer.to != *actor || offer.is_expired(tick) {
        return;
    }
    let (Some(proposer), Some(acceptor)) =
        (state.factions.get(&offer.from), state.factions.get(actor))
    else {
        state.trade_offers.remove(offer_id);
        return;
    };
    let cfg = &profile.trade;
    if !ledger
        .available(&offer.from, proposer.stockpiles)
        .can_afford(offer.give)
    {
        state.trade_offers.remove(offer_id);
        adjust_reputation(
            state,
            &offer.from,
            -cfg.reputation_penalty_failed_delivery,
            f64::INFINITY,
        );
        return;
    }
    if !ledger
        .available(actor, acceptor.stockpiles)
        .can_afford(offer.receive)
    {
        return;
    }
    if !jmath::is_zero_bundle(offer.give) {
        ledger.record_transfer(&offer.from, actor, offer.give);
    }
    if !jmath::is_zero_bundle(offer.receive) {
        ledger.record_transfer(actor, &offer.from, offer.receive);
    }
    state.trade_offers.remove(offer_id);
    // Only an exchange earns standing; a one-sided gift is a tribute.
    if !jmath::is_zero_bundle(offer.give) && !jmath::is_zero_bundle(offer.receive) {
        // Standing follows the size of the deal: a trade whose smaller leg
        // is under `reputationFullValue` earns in proportion, so reputation
        // cannot be farmed with token exchanges.
        let size = jmath::min(physical_total(offer.give), physical_total(offer.receive));
        let share = if cfg.reputation_full_value > 0.0 {
            jmath::min(1.0, size / cfg.reputation_full_value)
        } else {
            1.0
        };
        let (gain, cap) = (
            cfg.reputation_gain_per_trade * share,
            cfg.reputation_gain_cap,
        );
        adjust_reputation(state, &offer.from, gain, cap);
        adjust_reputation(state, actor, gain, cap);
    }
    events.push(PublicEvent::TradeCompleted {
        proposer: offer.from,
        acceptor: actor.clone(),
        tick,
    });
}

/// A directed *market order* (one unit price for one resource) accepted by its
/// addressee: the whole quantity trades at the order's price, both legs or
/// neither, and the order is `FILLED`.
fn accept_directed_order(
    state: &mut GameState,
    actor: &FactionId,
    order_id: &MarketOrderId,
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
) {
    let Some(order) = state.market_orders.get(order_id).cloned() else {
        return;
    };
    if order.addressee.as_ref() != Some(actor) || !order.is_live() || order.is_expired(tick) {
        return;
    }
    let goods = bundle_of(order.resource, order.quantity);
    let funds = bundle_of(currency_of(profile), order.quantity * order.price);
    if !is_goods(goods) || !is_goods(funds) {
        return;
    }
    let (seller, buyer) = match order.side {
        MarketSide::Sell => (&order.faction, actor),
        MarketSide::Buy => (actor, &order.faction),
    };
    let (Some(s), Some(b)) = (state.factions.get(seller), state.factions.get(buyer)) else {
        return;
    };
    if seller == buyer
        || !ledger.available(seller, s.stockpiles).can_afford(goods)
        || !ledger.available(buyer, b.stockpiles).can_afford(funds)
    {
        return;
    }
    ledger.record_transfer(seller, buyer, goods);
    ledger.record_transfer(buyer, seller, funds);
    state
        .market_orders
        .insert(order_id.clone(), order.with_fill(0.0, OrderStatus::Filled));
}

/// Closes the offer `offer_id` on behalf of its addressee `actor`.
pub fn decline(state: &mut GameState, actor: &FactionId, offer_id: &MarketOrderId) {
    if state
        .trade_offers
        .get(offer_id)
        .is_some_and(|o| o.to == *actor)
    {
        state.trade_offers.remove(offer_id);
        return;
    }
    if let Some(order) = state.market_orders.get_mut(offer_id)
        && order.addressee.as_ref() == Some(actor)
        && order.is_live()
    {
        order.status = OrderStatus::Cancelled;
    }
}

/// Withdraws the actor's own offer, or cancels its own live market order.
pub fn withdraw(state: &mut GameState, actor: &FactionId, offer_id: &MarketOrderId) {
    if state
        .trade_offers
        .get(offer_id)
        .is_some_and(|o| o.from == *actor)
    {
        state.trade_offers.remove(offer_id);
        return;
    }
    if let Some(order) = state.market_orders.get_mut(offer_id)
        && order.faction == *actor
        && order.is_live()
    {
        order.status = OrderStatus::Cancelled;
    }
}

/// Books the limit order `order:{actor}:{tick}:{order}` at `hub`.
///
/// A no-op unless the actor may trade there ([`can_trade_at`]), the resource
/// is not the market currency, quantity is a real amount `> 0`, price a real
/// amount `>= 0`, and the actor has fewer than
/// `trade.maxOpenOrdersPerFaction` live orders. Nothing is reserved: a match
/// is clamped to what both sides hold when it happens.
#[allow(
    clippy::too_many_arguments,
    reason = "one order plus the shared step context"
)]
pub fn place_order(
    state: &mut GameState,
    actor: &FactionId,
    hub: &SystemId,
    side: MarketSide,
    resource: PhysicalResource,
    quantity: f64,
    price: f64,
    expires_in: Option<i32>,
    submission_order: u32,
    tick: i64,
    profile: &BalanceProfile,
) {
    let cfg = &profile.trade;
    if !state.factions.contains_key(actor)
        || !state
            .systems
            .get(hub)
            .is_some_and(|system| can_trade_at(state, actor, system))
    {
        return;
    }
    if resource == currency_of(profile)
        || !quantity.is_finite()
        || quantity <= 0.0
        || !price.is_finite()
        || price < 0.0
        || !(quantity * price).is_finite()
    {
        return;
    }
    let cap = usize::try_from(cfg.max_open_orders_per_faction).unwrap_or(0);
    if open_orders_of(state, actor) >= cap {
        return;
    }
    let Ok(id) = MarketOrderId::try_new(format!("order:{actor}:{tick}:{submission_order}")) else {
        return;
    };
    if state.market_orders.contains_key(&id) || state.trade_offers.contains_key(&id) {
        return;
    }
    let expires_tick = tick.saturating_add(lifetime(
        expires_in,
        cfg.order_default_ticks,
        cfg.offer_max_ticks,
    ));
    state.market_orders.insert(
        id.clone(),
        MarketOrder {
            id,
            hub_system: hub.clone(),
            faction: actor.clone(),
            side,
            resource,
            quantity,
            price,
            placed_tick: tick,
            expires_tick,
            addressee: None,
            status: OrderStatus::Open,
        },
    );
}

/// The physical units a bundle carries (Influence is not tradeable).
fn physical_total(bundle: ResourceBundle) -> f64 {
    bundle.energy + bundle.minerals + bundle.food + bundle.tech
}

fn adjust_reputation(state: &mut GameState, id: &FactionId, delta: f64, cap: f64) {
    if delta == 0.0 {
        return;
    }
    if let Some(faction) = state.factions.get_mut(id) {
        if delta > 0.0 {
            if faction.reputation < cap {
                faction.reputation = jmath::min(cap, faction.reputation + delta);
            }
        } else {
            faction.reputation += delta;
        }
    }
}

const fn bundle_of(resource: PhysicalResource, amount: f64) -> ResourceBundle {
    match resource {
        PhysicalResource::Energy => ResourceBundle::new(amount, 0.0, 0.0, 0.0, 0.0),
        PhysicalResource::Minerals => ResourceBundle::new(0.0, amount, 0.0, 0.0, 0.0),
        PhysicalResource::Food => ResourceBundle::new(0.0, 0.0, amount, 0.0, 0.0),
        PhysicalResource::Tech => ResourceBundle::new(0.0, 0.0, 0.0, amount, 0.0),
    }
}
