//! The market step: per-hub order-book matching by price-time priority.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::compat::{is_blank, java_str_cmp, java_trim};
use crate::config::BalanceProfile;
use crate::state::{
    FactionId, GameState, MarketOrder, MarketOrderId, MarketSide, OrderStatus, PhysicalResource,
    ResourceBundle, SystemId,
};

use super::jmath;
use super::ledger::SpendLedger;

type Book = BTreeMap<MarketOrderId, MarketOrder>;

/// What each trader can still commit this tick: its stockpile at the start of
/// the step minus everything already matched.
///
/// A trader enters the table the first time it is touched — read or spent —
/// with what it has uncommitted: its stockpile less everything the earlier
/// steps of the tick already escrowed (see [`SpendLedger::available`]).
type Budget = BTreeMap<FactionId, ResourceBundle>;

/// Crosses the resting public order book of every `(hub, resource)` pair, in
/// hub-id then resource-name order.
///
/// Within a book, buys are ranked highest price first and sells lowest price
/// first, ties by placement tick then order id. While the best buy meets the
/// best sell, they trade at the price of whichever order was placed first, for
/// as much as both orders, the seller's goods and the buyer's funds allow.
/// Goods and funds move through the ledger; the orders' remaining quantities
/// and statuses are updated in the book. Directed offers, expired, closed and
/// empty orders do not take part.
pub fn resolve(state: &mut GameState, profile: &BalanceProfile, ledger: &mut SpendLedger) {
    if state.market_orders.is_empty() {
        return;
    }
    let currency = currency_of(profile);
    let tick = state.tick;
    let GameState {
        market_orders: book,
        factions,
        ..
    } = state;
    // Seeded from the ledger as it stands when the step starts: fills recorded
    // below are tracked in the budget itself.
    let mut budget = Budget::new();
    for id in book.values().map(|o| &o.faction) {
        // An order of a faction that does not exist has no budget entry and
        // never trades (goods sent to it would leave the game).
        if !budget.contains_key(id)
            && let Some(faction) = factions.get(id)
        {
            budget.insert(id.clone(), ledger.available(id, faction.stockpiles));
        }
    }
    for (hub, resource) in sorted_book_keys(book, tick) {
        match_one(&hub, resource, book, tick, currency, &mut budget, ledger);
    }
}

fn match_one(
    hub: &SystemId,
    resource: PhysicalResource,
    book: &mut Book,
    tick: i64,
    currency: PhysicalResource,
    budget: &mut Budget,
    ledger: &mut SpendLedger,
) {
    let buys = side(book, hub, resource, MarketSide::Buy, tick);
    let sells = side(book, hub, resource, MarketSide::Sell, tick);
    let mut bi = 0;
    let mut si = 0;
    while bi < buys.len() && si < sells.len() {
        let (Some(buy), Some(sell)) = (book.get(&buys[bi]).cloned(), book.get(&sells[si]).cloned())
        else {
            break;
        };
        if !budget.contains_key(&buy.faction) {
            bi += 1;
            continue;
        }
        if !budget.contains_key(&sell.faction) {
            si += 1;
            continue;
        }
        if buy.price < sell.price {
            break;
        }
        let clear_price = if resting_first(&buy, &sell) {
            buy.price
        } else {
            sell.price
        };
        let wanted = jmath::min(buy.quantity, sell.quantity);
        let trade_qty = clamp_to_budget(
            wanted,
            clear_price,
            &buy.faction,
            &sell.faction,
            resource,
            currency,
            budget,
        );
        if trade_qty <= 0.0 {
            // Nothing can trade between these two: step past whichever side is
            // the binding constraint.
            if available(budget, &buy.faction, currency) < clear_price
                || clear_price == 0.0 && available(budget, &sell.faction, resource) <= 0.0
            {
                bi += 1;
            } else {
                si += 1;
            }
            continue;
        }

        let funds = trade_qty * clear_price;
        ledger.record_transfer(&sell.faction, &buy.faction, bundle_of(resource, trade_qty));
        ledger.record_transfer(&buy.faction, &sell.faction, bundle_of(currency, funds));
        spend(budget, &sell.faction, bundle_of(resource, trade_qty));
        spend(budget, &buy.faction, bundle_of(currency, funds));

        let buy_left = buy.quantity - trade_qty;
        let sell_left = sell.quantity - trade_qty;
        let (buy_id, sell_id) = (buy.id.clone(), sell.id.clone());
        book.insert(buy_id, buy.with_fill(buy_left, fill_status(buy_left)));
        book.insert(sell_id, sell.with_fill(sell_left, fill_status(sell_left)));

        if book.get(&buys[bi]).is_some_and(|o| o.quantity <= 0.0) {
            bi += 1;
        }
        if book.get(&sells[si]).is_some_and(|o| o.quantity <= 0.0) {
            si += 1;
        }
    }
}

fn clamp_to_budget(
    trade_qty: f64,
    clear_price: f64,
    buyer: &FactionId,
    seller: &FactionId,
    resource: PhysicalResource,
    currency: PhysicalResource,
    budget: &Budget,
) -> f64 {
    let seller_goods = available(budget, seller, resource);
    let mut cap = jmath::min(trade_qty, seller_goods);
    if cap <= 0.0 {
        return 0.0;
    }
    if clear_price > 0.0 {
        let buyer_funds = available(budget, buyer, currency);
        cap = jmath::min(cap, buyer_funds / clear_price);
    }
    if cap <= 0.0 { 0.0 } else { cap }
}

fn sorted_book_keys(book: &Book, tick: i64) -> Vec<(SystemId, PhysicalResource)> {
    let mut keys: Vec<(SystemId, PhysicalResource)> = Vec::new();
    for order in book.values() {
        if !participates(order, tick) {
            continue;
        }
        if !keys
            .iter()
            .any(|(hub, resource)| *hub == order.hub_system && *resource == order.resource)
        {
            keys.push((order.hub_system.clone(), order.resource));
        }
    }
    keys.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| java_str_cmp(a.1.name(), b.1.name()))
    });
    keys
}

/// The ids of one side of one book, best order first.
fn side(
    book: &Book,
    hub: &SystemId,
    resource: PhysicalResource,
    wanted: MarketSide,
    tick: i64,
) -> Vec<MarketOrderId> {
    let mut orders: Vec<&MarketOrder> = book
        .values()
        .filter(|o| {
            o.side == wanted
                && participates(o, tick)
                && o.hub_system == *hub
                && o.resource == resource
        })
        .collect();
    orders.sort_by(|a, b| {
        let by_price = match wanted {
            MarketSide::Buy => jmath::double_cmp(b.price, a.price),
            MarketSide::Sell => jmath::double_cmp(a.price, b.price),
        };
        by_price
            .then_with(|| a.placed_tick.cmp(&b.placed_tick))
            .then_with(|| a.id.cmp(&b.id))
    });
    orders.into_iter().map(|o| o.id.clone()).collect()
}

fn participates(order: &MarketOrder, tick: i64) -> bool {
    !order.is_directed()
        && order.is_live()
        && !order.is_expired(tick)
        && order.quantity.is_finite()
        && order.quantity > 0.0
        && order.price.is_finite()
        && order.price >= 0.0
}

/// True iff the buy was resting first (earlier tick, then lower id), in which
/// case the trade clears at the buy's price.
fn resting_first(buy: &MarketOrder, sell: &MarketOrder) -> bool {
    if buy.placed_tick != sell.placed_tick {
        return buy.placed_tick < sell.placed_tick;
    }
    buy.id.cmp(&sell.id) != Ordering::Greater
}

fn available(budget: &Budget, faction: &FactionId, resource: PhysicalResource) -> f64 {
    // Every trader in the book was seeded when the step began.
    component_of(
        budget.get(faction).copied().unwrap_or(ResourceBundle::ZERO),
        resource,
    )
}

fn spend(budget: &mut Budget, faction: &FactionId, spent: ResourceBundle) {
    let remaining = budget.get(faction).copied().unwrap_or(ResourceBundle::ZERO);
    budget.insert(
        faction.clone(),
        jmath::floor_at_zero(remaining.minus(spent)),
    );
}

const fn bundle_of(resource: PhysicalResource, amount: f64) -> ResourceBundle {
    match resource {
        PhysicalResource::Energy => ResourceBundle::new(amount, 0.0, 0.0, 0.0, 0.0),
        PhysicalResource::Minerals => ResourceBundle::new(0.0, amount, 0.0, 0.0, 0.0),
        PhysicalResource::Food => ResourceBundle::new(0.0, 0.0, amount, 0.0, 0.0),
        PhysicalResource::Tech => ResourceBundle::new(0.0, 0.0, 0.0, amount, 0.0),
    }
}

const fn component_of(b: ResourceBundle, resource: PhysicalResource) -> f64 {
    match resource {
        PhysicalResource::Energy => b.energy,
        PhysicalResource::Minerals => b.minerals,
        PhysicalResource::Food => b.food,
        PhysicalResource::Tech => b.tech,
    }
}

/// The settlement currency named by the profile (Energy when blank or unknown).
#[must_use]
pub fn currency_of(profile: &BalanceProfile) -> PhysicalResource {
    let name = &profile.market.currency;
    if is_blank(name) {
        return PhysicalResource::Energy;
    }
    PhysicalResource::from_name(&java_trim(name).to_uppercase()).unwrap_or(PhysicalResource::Energy)
}

fn fill_status(remaining: f64) -> OrderStatus {
    if remaining <= 0.0 {
        OrderStatus::Filled
    } else {
        OrderStatus::PartiallyFilled
    }
}
