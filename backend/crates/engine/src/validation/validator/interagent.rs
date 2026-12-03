//! Rules of the actions addressed to another faction: messages, trades,
//! treaties and tribute.

use std::collections::BTreeMap;

use crate::resolve::market::currency_of;
use crate::resolve::{jmath, trade};
use crate::state::{
    FactionId, MarketOrderId, MarketSide, PhysicalResource, ResourceBundle, SystemId, Treaty,
    TreatyId, TreatyStatus, TreatyType,
};

use super::{
    Ctx, MESSAGE_TEXT_CAP, TREATY_TERMS_CAP, TreatyVerb, amount_problem, counterparty, describe,
    exceeds_utf16_len, is_empty_bundle, reject,
};
use crate::validation::{RejectionReason, ValidationResult};

pub(super) fn send_message(ctx: &Ctx<'_>, to: &FactionId, text: &str) -> ValidationResult {
    if let Err(rejected) = counterparty(
        ctx,
        to,
        "Cannot send a message to yourself.",
        "message recipient",
    ) {
        return rejected;
    }
    if exceeds_utf16_len(text, MESSAGE_TEXT_CAP) {
        return reject(
            RejectionReason::Malformed,
            format!("Message exceeds the length cap of {MESSAGE_TEXT_CAP} characters."),
        );
    }
    ValidationResult::Valid
}

pub(super) fn propose_trade(
    ctx: &Ctx<'_>,
    to: &FactionId,
    give: ResourceBundle,
    receive: ResourceBundle,
    expires_in: Option<i32>,
) -> ValidationResult {
    if let Err(rejected) = counterparty(
        ctx,
        to,
        "Cannot propose a trade to yourself.",
        "trade counterparty",
    ) {
        return rejected;
    }
    if let Some(rejected) = amount_problem(give, "The resources a trade gives")
        .or_else(|| amount_problem(receive, "The resources a trade requests"))
    {
        return rejected;
    }
    if expires_in.is_some_and(|ticks| ticks <= 0) {
        return reject(
            RejectionReason::Malformed,
            "A trade offer's expiresIn must be at least 1 tick.".to_owned(),
        );
    }
    if is_empty_bundle(give) && is_empty_bundle(receive) {
        return reject(
            RejectionReason::Malformed,
            "A trade must offer or request at least one resource.".to_owned(),
        );
    }
    if give.influence != 0.0 || receive.influence != 0.0 {
        return reject(
            RejectionReason::Malformed,
            "Influence cannot be traded; offer Energy, Minerals, Food or Tech.".to_owned(),
        );
    }
    let cap = usize::try_from(ctx.profile.trade.max_open_offers_per_faction).unwrap_or(0);
    if trade::open_offers_of(ctx.state, ctx.actor) >= cap {
        return reject(
            RejectionReason::NoFreeSlot,
            format!(
                "You already have {cap} trade offer(s) open, the most allowed; withdraw one \
                 or wait for an answer."
            ),
        );
    }
    let duplicate = ctx.state.trade_offers.values().any(|o| {
        o.from == *ctx.actor
            && o.to == *to
            && jmath::bundle_eq(o.give, give)
            && jmath::bundle_eq(o.receive, receive)
    });
    if duplicate {
        return reject(
            RejectionReason::Malformed,
            format!("You already have this exact offer open with {to}."),
        );
    }
    if !ctx.faction.stockpiles.can_afford(give) {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "You cannot back this offer; you do not hold {}.",
                describe(give)
            ),
        );
    }
    ValidationResult::Valid
}

/// Accept/Decline of a directed offer: it must exist, be addressed to the actor
/// (an open book order has no addressee and is nobody's to answer), still be
/// open (not filled or cancelled) and not be expired.
pub(super) fn directed_offer(
    ctx: &Ctx<'_>,
    offer_id: &MarketOrderId,
    verb: &str,
) -> ValidationResult {
    if let Some(offer) = ctx.state.trade_offers.get(offer_id) {
        if offer.to != *ctx.actor {
            return reject(
                RejectionReason::NotOwned,
                format!("Trade offer {offer_id} is not addressed to you to {verb}."),
            );
        }
        if offer.is_expired(ctx.state.tick) {
            return expired(ctx, offer_id, offer.expires_tick);
        }
        if verb == "accept" && !ctx.faction.stockpiles.can_afford(offer.receive) {
            return reject(
                RejectionReason::InsufficientResources,
                format!(
                    "You cannot pay for trade offer {offer_id}; it asks {}.",
                    describe(offer.receive)
                ),
            );
        }
        return ValidationResult::Valid;
    }
    let Some(offer) = ctx.state.market_orders.get(offer_id) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Trade offer {offer_id} does not exist."),
        );
    };
    if offer.addressee.as_ref() != Some(ctx.actor) {
        return reject(
            RejectionReason::NotOwned,
            format!("Trade offer {offer_id} is not addressed to you to {verb}."),
        );
    }
    if let Some(closed) = closed_offer(ctx, offer_id, offer) {
        return closed;
    }
    ValidationResult::Valid
}

/// The rejection for an offer that can no longer be answered or withdrawn: its
/// status is terminal (`FILLED`, `CANCELLED`) or its expiry tick has passed.
fn closed_offer(
    ctx: &Ctx<'_>,
    offer_id: &MarketOrderId,
    offer: &crate::state::MarketOrder,
) -> Option<ValidationResult> {
    if !offer.is_live() {
        return Some(reject(
            RejectionReason::OfferExpired,
            format!(
                "Trade offer {offer_id} is no longer open (it is {}).",
                offer.status
            ),
        ));
    }
    if offer.is_expired(ctx.state.tick) {
        return Some(reject(
            RejectionReason::OfferExpired,
            format!(
                "Trade offer {offer_id} expired at tick {} (now tick {}).",
                offer.expires_tick, ctx.state.tick
            ),
        ));
    }
    None
}

/// Withdraw of the actor's own offer or order: it must still be open. A filled,
/// cancelled or expired offer is already closed and cannot be withdrawn again.
fn expired(ctx: &Ctx<'_>, offer_id: &MarketOrderId, expires_tick: i64) -> ValidationResult {
    reject(
        RejectionReason::OfferExpired,
        format!(
            "Trade offer {offer_id} expired at tick {expires_tick} (now tick {}).",
            ctx.state.tick
        ),
    )
}

/// `PlaceOrder`: a limit order on a market hub's book.
pub(super) fn place_order(
    ctx: &Ctx<'_>,
    hub: &SystemId,
    side: MarketSide,
    resource: PhysicalResource,
    quantity: f64,
    price: f64,
    expires_in: Option<i32>,
) -> ValidationResult {
    let Some(system) = ctx.state.systems.get(hub) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Cannot place an order at unknown system {hub}."),
        );
    };
    if !quantity.is_finite() || !price.is_finite() || !(quantity * price).is_finite() {
        return reject(
            RejectionReason::Malformed,
            "An order's quantity and price must be finite numbers.".to_owned(),
        );
    }
    if quantity <= 0.0 || price < 0.0 {
        return reject(
            RejectionReason::Malformed,
            "An order needs a quantity above 0 and a price of at least 0.".to_owned(),
        );
    }
    if expires_in.is_some_and(|ticks| ticks <= 0) {
        return reject(
            RejectionReason::Malformed,
            "An order's expiresIn must be at least 1 tick.".to_owned(),
        );
    }
    let currency = currency_of(ctx.profile);
    if resource == currency {
        return reject(
            RejectionReason::Malformed,
            format!("{resource} is the market currency; orders are priced in it, not for it."),
        );
    }
    if !trade::can_trade_at(ctx.state, ctx.actor, system) {
        return reject(
            RejectionReason::NotOwned,
            format!(
                "You cannot trade at {hub}: it needs an active Market Hub and must be yours \
                 or belong to a faction you have an active trade pact or alliance with."
            ),
        );
    }
    let cap = usize::try_from(ctx.profile.trade.max_open_orders_per_faction).unwrap_or(0);
    if trade::open_orders_of(ctx.state, ctx.actor) >= cap {
        return reject(
            RejectionReason::NoFreeSlot,
            format!("You already have {cap} market order(s) open, the most allowed."),
        );
    }
    let backing = match side {
        MarketSide::Sell => match resource {
            PhysicalResource::Energy => ResourceBundle::new(quantity, 0.0, 0.0, 0.0, 0.0),
            PhysicalResource::Minerals => ResourceBundle::new(0.0, quantity, 0.0, 0.0, 0.0),
            PhysicalResource::Food => ResourceBundle::new(0.0, 0.0, quantity, 0.0, 0.0),
            PhysicalResource::Tech => ResourceBundle::new(0.0, 0.0, 0.0, quantity, 0.0),
        },
        MarketSide::Buy => {
            let funds = quantity * price;
            match currency {
                PhysicalResource::Energy => ResourceBundle::new(funds, 0.0, 0.0, 0.0, 0.0),
                PhysicalResource::Minerals => ResourceBundle::new(0.0, funds, 0.0, 0.0, 0.0),
                PhysicalResource::Food => ResourceBundle::new(0.0, 0.0, funds, 0.0, 0.0),
                PhysicalResource::Tech => ResourceBundle::new(0.0, 0.0, 0.0, funds, 0.0),
            }
        }
    };
    if !ctx.faction.stockpiles.can_afford(backing) {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "You cannot back this order; you do not hold {}.",
                describe(backing)
            ),
        );
    }
    ValidationResult::Valid
}

pub(super) fn withdraw_offer(ctx: &Ctx<'_>, offer_id: &MarketOrderId) -> ValidationResult {
    if let Some(offer) = ctx.state.trade_offers.get(offer_id) {
        if offer.from != *ctx.actor {
            return reject(
                RejectionReason::NotOwned,
                format!("Trade offer {offer_id} was not proposed by you."),
            );
        }
        if offer.is_expired(ctx.state.tick) {
            return expired(ctx, offer_id, offer.expires_tick);
        }
        return ValidationResult::Valid;
    }
    let Some(offer) = ctx.state.market_orders.get(offer_id) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Trade offer {offer_id} does not exist."),
        );
    };
    if offer.faction != *ctx.actor {
        return reject(
            RejectionReason::NotOwned,
            format!("Trade offer {offer_id} was not proposed by you."),
        );
    }
    if let Some(closed) = closed_offer(ctx, offer_id, offer) {
        return closed;
    }
    ValidationResult::Valid
}

/// The first treaty (in id order) of `treaty_type` between exactly `a` and `b`
/// whose status is one of `statuses`.
fn treaty_between<'a>(
    ctx: &'a Ctx<'_>,
    treaty_type: TreatyType,
    a: &FactionId,
    b: &FactionId,
    statuses: &[TreatyStatus],
) -> Option<&'a Treaty> {
    ctx.state.treaties.values().find(|t| {
        t.treaty_type == treaty_type
            && statuses.contains(&t.status)
            && t.parties.len() == 2
            && t.parties.contains(a)
            && t.parties.contains(b)
    })
}

pub(super) fn propose_treaty(
    ctx: &Ctx<'_>,
    to: &FactionId,
    treaty_type: TreatyType,
    terms: &BTreeMap<String, String>,
    duration: Option<i32>,
) -> ValidationResult {
    if let Err(rejected) = counterparty(
        ctx,
        to,
        "Cannot propose a treaty to yourself.",
        "treaty counterparty",
    ) {
        return rejected;
    }
    if duration.is_some_and(|ticks| ticks <= 0) {
        return reject(
            RejectionReason::Malformed,
            "A treaty's duration must be at least 1 tick.".to_owned(),
        );
    }
    let terms_units: usize = terms
        .iter()
        .map(|(k, v)| k.encode_utf16().count() + v.encode_utf16().count())
        .sum();
    if terms.len() > TREATY_TERMS_CAP || terms_units > MESSAGE_TEXT_CAP {
        return reject(
            RejectionReason::Malformed,
            format!(
                "Treaty terms are too large (at most {TREATY_TERMS_CAP} entries and \
                 {MESSAGE_TEXT_CAP} characters in total)."
            ),
        );
    }
    // One treaty of a type per pair: a second would stack its per-treaty
    // benefits (influence, centrality) without limit, and a second pending
    // proposal is just noise in the ledger.
    if let Some(existing) = treaty_between(
        ctx,
        treaty_type,
        ctx.actor,
        to,
        &[TreatyStatus::Active, TreatyStatus::Proposed],
    ) {
        return reject(
            RejectionReason::Malformed,
            format!(
                "A {treaty_type} treaty with {to} already exists ({}, {}).",
                existing.id, existing.status
            ),
        );
    }
    ValidationResult::Valid
}

/// Accept/Decline/Break of a treaty by id: it must exist, the actor must be a
/// party, and it must be in the status the verb needs. Only the *addressee* of
/// a proposal may accept it — the proposer (the first party) cannot sign for
/// the other side.
pub(super) fn treaty_reference(
    ctx: &Ctx<'_>,
    treaty_id: &TreatyId,
    verb: TreatyVerb,
) -> ValidationResult {
    let accepting = matches!(verb, TreatyVerb::Accept);
    let (verb, required) = match verb {
        TreatyVerb::Accept => ("accept", TreatyStatus::Proposed),
        TreatyVerb::Decline => ("decline", TreatyStatus::Proposed),
        TreatyVerb::Break => ("break", TreatyStatus::Active),
    };
    let Some(treaty) = ctx.state.treaties.get(treaty_id) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Treaty {treaty_id} does not exist."),
        );
    };
    if !treaty.parties.contains(ctx.actor) {
        return reject(
            RejectionReason::NotOwned,
            format!("You are not a party to treaty {treaty_id}."),
        );
    }
    if treaty.status != required {
        return reject(
            RejectionReason::Malformed,
            format!(
                "Cannot {verb} treaty {treaty_id}: it is {}, not {required}.",
                treaty.status
            ),
        );
    }
    if accepting {
        if treaty.parties.first() == Some(ctx.actor) {
            return reject(
                RejectionReason::NotOwned,
                format!(
                    "You proposed treaty {treaty_id}; only the faction it was offered to can \
                     accept it."
                ),
            );
        }
        if let Some(existing) = ctx.state.treaties.values().find(|t| {
            t.id != treaty.id
                && t.treaty_type == treaty.treaty_type
                && t.status == TreatyStatus::Active
                && t.parties.len() == treaty.parties.len()
                && t.parties.iter().all(|p| treaty.parties.contains(p))
        }) {
            return reject(
                RejectionReason::Malformed,
                format!(
                    "Cannot accept treaty {treaty_id}: an active {} treaty between the same \
                     parties already exists ({}).",
                    treaty.treaty_type, existing.id
                ),
            );
        }
    }
    ValidationResult::Valid
}

pub(super) fn tribute(
    ctx: &Ctx<'_>,
    to: &FactionId,
    resources: ResourceBundle,
) -> ValidationResult {
    if let Err(rejected) = counterparty(
        ctx,
        to,
        "Cannot pay tribute to yourself.",
        "tribute recipient",
    ) {
        return rejected;
    }
    if let Some(rejected) = amount_problem(resources, "Tribute amounts") {
        return rejected;
    }
    if is_empty_bundle(resources) {
        return reject(
            RejectionReason::Malformed,
            "Tribute must transfer at least one resource.".to_owned(),
        );
    }
    if !ctx.faction.stockpiles.can_afford(resources) {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "Insufficient resources to pay tribute of {}.",
                describe(resources)
            ),
        );
    }
    ValidationResult::Valid
}

/// A demand is an ultimatum: the demander needs nothing, the target decides.
pub(super) fn demand_tribute(
    ctx: &Ctx<'_>,
    from: &FactionId,
    resources: ResourceBundle,
    or_else: Option<&str>,
) -> ValidationResult {
    if let Err(rejected) = counterparty(
        ctx,
        from,
        "Cannot demand tribute from yourself.",
        "tribute target",
    ) {
        return rejected;
    }
    if let Some(rejected) = amount_problem(resources, "Demanded tribute amounts") {
        return rejected;
    }
    if or_else.is_some_and(|text| exceeds_utf16_len(text, MESSAGE_TEXT_CAP)) {
        return reject(
            RejectionReason::Malformed,
            format!("The orElse text exceeds the length cap of {MESSAGE_TEXT_CAP} characters."),
        );
    }
    if is_empty_bundle(resources) {
        return reject(
            RejectionReason::Malformed,
            "A tribute demand must name at least one resource.".to_owned(),
        );
    }
    ValidationResult::Valid
}
