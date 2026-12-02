//! Rules of the actions addressed to another faction: messages, trades,
//! treaties and tribute.

use crate::state::{FactionId, MarketOrderId, ResourceBundle, TreatyId, TreatyStatus};

use super::{Ctx, MESSAGE_TEXT_CAP, TreatyVerb, counterparty, describe, is_empty_bundle, reject};
use crate::validation::{RejectionReason, ValidationResult};

/// True iff `text` is longer than `cap` UTF-16 code units.
fn exceeds_utf16_len(text: &str, cap: usize) -> bool {
    // A string of n bytes has at most n UTF-16 units: skip the count when short.
    text.len() > cap && text.encode_utf16().count() > cap
}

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
) -> ValidationResult {
    if let Err(rejected) = counterparty(
        ctx,
        to,
        "Cannot propose a trade to yourself.",
        "trade counterparty",
    ) {
        return rejected;
    }
    if is_empty_bundle(give) && is_empty_bundle(receive) {
        return reject(
            RejectionReason::Malformed,
            "A trade must offer or request at least one resource.".to_owned(),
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
/// (an open book order has no addressee and is nobody's to answer) and not be
/// expired.
pub(super) fn directed_offer(
    ctx: &Ctx<'_>,
    offer_id: &MarketOrderId,
    verb: &str,
) -> ValidationResult {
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
    if offer.is_expired(ctx.state.tick) {
        return reject(
            RejectionReason::OfferExpired,
            format!(
                "Trade offer {offer_id} expired at tick {} (now tick {}).",
                offer.expires_tick, ctx.state.tick
            ),
        );
    }
    ValidationResult::Valid
}

/// Withdraw of the actor's own offer or order. No expiry gate: tidying up an
/// expired offer is allowed.
pub(super) fn withdraw_offer(ctx: &Ctx<'_>, offer_id: &MarketOrderId) -> ValidationResult {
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
    ValidationResult::Valid
}

pub(super) fn propose_treaty(ctx: &Ctx<'_>, to: &FactionId) -> ValidationResult {
    match counterparty(
        ctx,
        to,
        "Cannot propose a treaty to yourself.",
        "treaty counterparty",
    ) {
        Ok(()) => ValidationResult::Valid,
        Err(rejected) => rejected,
    }
}

/// Accept/Decline/Break of a treaty by id: it must exist, the actor must be a
/// party, and it must be in the status the verb needs.
pub(super) fn treaty_reference(
    ctx: &Ctx<'_>,
    treaty_id: &TreatyId,
    verb: TreatyVerb,
) -> ValidationResult {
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
) -> ValidationResult {
    if let Err(rejected) = counterparty(
        ctx,
        from,
        "Cannot demand tribute from yourself.",
        "tribute target",
    ) {
        return rejected;
    }
    if is_empty_bundle(resources) {
        return reject(
            RejectionReason::Malformed,
            "A tribute demand must name at least one resource.".to_owned(),
        );
    }
    ValidationResult::Valid
}

#[cfg(test)]
mod tests {
    use super::exceeds_utf16_len;

    #[test]
    fn length_cap_counts_utf16_units() {
        assert!(!exceeds_utf16_len(&"x".repeat(4), 4));
        assert!(exceeds_utf16_len(&"x".repeat(5), 4));
        // U+00E9 is two bytes but one unit; U+1F600 is four bytes and two units.
        assert!(!exceeds_utf16_len(&"\u{e9}".repeat(4), 4));
        assert!(!exceeds_utf16_len(&"\u{1F600}".repeat(2), 4));
        assert!(exceeds_utf16_len(&"\u{1F600}".repeat(3), 4));
    }
}
