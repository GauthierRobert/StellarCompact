//! The action validator: the legality gate between an untrusted Sovereign and
//! the resolver.
//!
//! [`validate`] decides whether one proposed [`Action`] is
//! [`ValidationResult::Valid`] or rejected, against the authoritative
//! [`GameState`], the active [`BalanceProfile`] and the [`LaneNetwork`].
//! Rejected actions never reach the resolver; the rejection message is fed back
//! verbatim to the agent for its single retry.
//!
//! * **Pure.** A side-effect-free function of its arguments: no I/O, no clock,
//!   no randomness, no mutation, no copy of the state.
//! * **Closed.** Dispatch is an exhaustive `match` over [`Action`] with no
//!   wildcard arm, so a new variant does not compile until it has rules.
//!   [`Action::Unknown`] is always rejected with
//!   [`RejectionReason::UnknownAction`].
//! * **Ordered.** Each action's rules run in a fixed order and the first one
//!   that fails decides the [`RejectionReason`] and the message; both are part
//!   of the agent-facing contract.
//! * **Nothing on faith.** Every id an agent names is checked for existence and
//!   ownership. Messages mention only what the actor supplied or may know.
//!
//! # Deterministic picks
//!
//! When several records could answer the same question the pick is by
//! ascending id — never by insertion or hash order — because every collection
//! the validator reads is a `BTreeMap` keyed by id:
//!
//! * two treaties that both forbid hostility: the lowest [`TreatyId`];
//! * two techs that gate the same capability: the lowest tech key;
//! * two systems that (in a malformed state) list the same planet id: the
//!   lowest [`SystemId`].
//!
//! # Numbers are untrusted too
//!
//! Every numeric field an agent can set is checked here, not only by the wire
//! shape: resource amounts must be finite and non-negative, durations and
//! expiries strictly positive, slot indexes non-negative, route volumes finite,
//! and free text bounded (see [`MESSAGE_TEXT_CAP`], [`TREATY_TERMS_CAP`]). An
//! `Action` built in code bypasses deserialisation, so nothing here relies on
//! [`Action::validate_shape`] having run.
//!
//! [`TreatyId`]: crate::state::TreatyId
//! [`SystemId`]: crate::state::SystemId

mod environment;
mod interagent;
mod military;
mod tech;

use crate::action::Action;
use crate::compat::double_to_string;
use crate::config::BalanceProfile;
use crate::map::LaneNetwork;
use crate::state::{Faction, FactionId, Fleet, FleetId, GameState, ResourceBundle};

use super::{RejectionReason, ValidationResult};

/// Longest `SendMessage.text` accepted, in UTF-16 code units. Also bounds
/// `DemandTribute.orElse` and the total size of a treaty's terms.
pub const MESSAGE_TEXT_CAP: usize = 4_000;

/// Most entries a `ProposeTreaty.terms` map may carry.
pub const TREATY_TERMS_CAP: usize = 32;

/// Validates one action proposed by `actor` against the authoritative state.
///
/// With an empty `network` (no lane graph available) the adjacency and
/// reachability rules of `Explore`, `Colonize` and `MoveFleet` degrade to their
/// shape-only checks; everything else, including the war-state gate of the
/// kinetic actions, still applies. See [`validate_without_network`].
pub fn validate(
    state: &GameState,
    actor: &FactionId,
    action: &Action,
    profile: &BalanceProfile,
    network: &LaneNetwork,
) -> ValidationResult {
    let Some(faction) = state.factions.get(actor) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Unknown acting faction '{actor}'."),
        );
    };
    let ctx = Ctx {
        state,
        actor,
        faction,
        profile,
        network,
    };

    // Exhaustive on purpose: no wildcard arm.
    match action {
        Action::Explore { target_system } => environment::explore(&ctx, target_system),
        Action::Colonize { planet, via_fleet } => environment::colonize(&ctx, planet, via_fleet),
        Action::Build {
            planet,
            slot,
            building_type,
        } => environment::build(&ctx, planet, *slot, *building_type),
        Action::Research { tech_id } => environment::research(&ctx, tech_id),
        Action::Terraform { planet } => environment::terraform(&ctx, planet),
        Action::BuildFleet { system, ship_spec } => {
            environment::build_fleet(&ctx, system, ship_spec)
        }
        Action::MoveFleet {
            fleet,
            path,
            destination,
        } => environment::move_fleet(&ctx, fleet, path, destination),
        Action::EstablishRoute {
            system_a,
            system_b,
            kind: _,
            resources,
            volume,
        } => environment::establish_route(&ctx, system_a, system_b, resources, *volume),
        Action::PlaceOrder {
            hub,
            side,
            resource,
            quantity,
            price,
            expires_in,
        } => interagent::place_order(&ctx, hub, *side, *resource, *quantity, *price, *expires_in),
        Action::SendMessage { to, text } => interagent::send_message(&ctx, to, text),
        Action::ProposeTrade {
            to,
            give,
            receive,
            expires_in,
        } => interagent::propose_trade(&ctx, to, *give, *receive, *expires_in),
        Action::AcceptTrade { offer_id } => interagent::directed_offer(&ctx, offer_id, "accept"),
        Action::DeclineTrade { offer_id } => interagent::directed_offer(&ctx, offer_id, "decline"),
        Action::WithdrawTrade { offer_id } => interagent::withdraw_offer(&ctx, offer_id),
        Action::ProposeTreaty {
            to,
            treaty_type,
            terms,
            duration,
        } => interagent::propose_treaty(&ctx, to, *treaty_type, terms, *duration),
        Action::AcceptTreaty { treaty_id } => {
            interagent::treaty_reference(&ctx, treaty_id, TreatyVerb::Accept)
        }
        Action::DeclineTreaty { treaty_id } => {
            interagent::treaty_reference(&ctx, treaty_id, TreatyVerb::Decline)
        }
        Action::BreakTreaty { treaty_id } => {
            interagent::treaty_reference(&ctx, treaty_id, TreatyVerb::Break)
        }
        Action::Tribute { to, resources } => interagent::tribute(&ctx, to, *resources),
        Action::DemandTribute {
            from,
            resources,
            or_else,
        } => interagent::demand_tribute(&ctx, from, *resources, or_else.as_deref()),
        Action::DeclareWar { target } => military::declare_war(&ctx, target),
        Action::Attack { fleet, target } => military::attack(&ctx, fleet, target),
        Action::Blockade { fleet, target } => military::blockade(&ctx, fleet, target),
        Action::Raid { fleet, route_id } => military::raid(&ctx, fleet, route_id),
        Action::Espionage {
            target,
            operation_type,
        } => military::espionage(&ctx, target, *operation_type),
        Action::Hold {} => ValidationResult::Valid,
        Action::Unknown { type_name } => reject(
            RejectionReason::UnknownAction,
            format!(
                "Unrecognised action type '{type_name}'; not in the closed action set. \
                 Treated as Hold."
            ),
        ),
    }
}

/// [`validate`] without a lane graph: adjacency and reachability are not
/// enforced (only the shape of a path is), every other rule is.
pub fn validate_without_network(
    state: &GameState,
    actor: &FactionId,
    action: &Action,
    profile: &BalanceProfile,
) -> ValidationResult {
    validate(state, actor, action, profile, &LaneNetwork::empty())
}

/// Everything a rule may read. `faction` is the actor's own record.
struct Ctx<'a> {
    state: &'a GameState,
    actor: &'a FactionId,
    faction: &'a Faction,
    profile: &'a BalanceProfile,
    network: &'a LaneNetwork,
}

/// The treaty-by-id verbs and the status each one requires.
#[derive(Clone, Copy)]
enum TreatyVerb {
    Accept,
    Decline,
    Break,
}

fn reject(code: RejectionReason, message: String) -> ValidationResult {
    ValidationResult::reject(code, message)
}

/// The fleet `id` if — and only if — it is the actor's own.
///
/// A fleet is hidden state: no rule may tell "that fleet belongs to a rival" apart
/// from "there is no such fleet", so every rule that takes one of the actor's
/// fleets goes through this and answers a miss with [`not_your_fleet`].
fn own_fleet<'a>(ctx: &Ctx<'a>, id: &FleetId) -> Option<&'a Fleet> {
    ctx.state
        .fleets
        .get(id)
        .filter(|fleet| fleet.owner == *ctx.actor)
}

/// The single not-owned-or-unknown rejection for a fleet the actor named as its
/// own (`verb`: "move", "attack with", ...).
fn not_your_fleet(id: &FleetId, verb: &str) -> ValidationResult {
    reject(
        RejectionReason::NotOwned,
        format!("Fleet {id} is not one of your fleets; you can only {verb} a fleet you own."),
    )
}

/// The shared opening of every faction-addressed action: not yourself, and the
/// other faction exists. `to_self` is the full self-target message; `role`
/// names the counterparty in the unknown-faction message.
fn counterparty(
    ctx: &Ctx<'_>,
    other: &FactionId,
    to_self: &str,
    role: &str,
) -> Result<(), ValidationResult> {
    if other == ctx.actor {
        return Err(reject(RejectionReason::SelfTarget, to_self.to_owned()));
    }
    if !ctx.state.factions.contains_key(other) {
        return Err(reject(
            RejectionReason::TargetUnknown,
            format!("Unknown {role} {other}."),
        ));
    }
    Ok(())
}

/// Why `b` cannot be a resource amount, if it cannot: every component must be
/// finite and non-negative. `what` names the bundle in the message.
///
/// Without this a negative amount turns a gift into a theft (`Tribute` of
/// `-5` Energy would *take* 5 from the recipient) and a NaN poisons every
/// stockpile it is added to.
fn amount_problem(b: ResourceBundle, what: &str) -> Option<ValidationResult> {
    let components = [b.energy, b.minerals, b.food, b.tech, b.influence];
    if components.iter().any(|v| !v.is_finite()) {
        return Some(reject(
            RejectionReason::Malformed,
            format!("{what} must be finite numbers."),
        ));
    }
    if components.iter().any(|v| *v < 0.0) {
        return Some(reject(
            RejectionReason::Malformed,
            format!("{what} must not be negative."),
        ));
    }
    None
}

/// True iff `text` is longer than `cap` UTF-16 code units.
fn exceeds_utf16_len(text: &str, cap: usize) -> bool {
    // A string of n bytes has at most n UTF-16 units: skip the count when short.
    text.len() > cap && text.encode_utf16().count() > cap
}

/// True iff every component of the bundle is zero.
fn is_empty_bundle(b: ResourceBundle) -> bool {
    b.energy == 0.0 && b.minerals == 0.0 && b.food == 0.0 && b.tech == 0.0 && b.influence == 0.0
}

/// The non-zero components of a bundle, e.g. `50.0 Minerals, 2.5 Tech`
/// (`nothing` when all are zero).
fn describe(b: ResourceBundle) -> String {
    let mut out = String::new();
    for (name, amount) in [
        ("Energy", b.energy),
        ("Minerals", b.minerals),
        ("Food", b.food),
        ("Tech", b.tech),
        ("Influence", b.influence),
    ] {
        if amount != 0.0 {
            if !out.is_empty() {
                out.push_str(", ");
            }
            out.push_str(&double_to_string(amount));
            out.push(' ');
            out.push_str(name);
        }
    }
    if out.is_empty() {
        out.push_str("nothing");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_lists_non_zero_components_in_order() {
        assert_eq!(describe(ResourceBundle::ZERO), "nothing");
        assert_eq!(
            describe(ResourceBundle::new(0.0, 50.0, 0.0, 0.0, 0.0)),
            "50.0 Minerals"
        );
        assert_eq!(
            describe(ResourceBundle::new(10.5, 0.0, 0.001, 1.0e7, 3.0)),
            "10.5 Energy, 0.001 Food, 1.0E7 Tech, 3.0 Influence"
        );
    }

    #[test]
    fn length_cap_counts_utf16_units() {
        assert!(!exceeds_utf16_len(&"x".repeat(4), 4));
        assert!(exceeds_utf16_len(&"x".repeat(5), 4));
        // U+00E9 is two bytes but one unit; U+1F600 is four bytes and two units.
        assert!(!exceeds_utf16_len(&"\u{e9}".repeat(4), 4));
        assert!(!exceeds_utf16_len(&"\u{1F600}".repeat(2), 4));
        assert!(exceeds_utf16_len(&"\u{1F600}".repeat(3), 4));
    }

    #[test]
    fn amounts_must_be_finite_and_non_negative() {
        assert!(amount_problem(ResourceBundle::ZERO, "x").is_none());
        assert!(amount_problem(ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 2.5), "x").is_none());
        for bad in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.000_1] {
            let verdict = amount_problem(ResourceBundle::new(0.0, 0.0, bad, 0.0, 0.0), "x");
            assert_eq!(
                verdict.and_then(|v| v.code()),
                Some(RejectionReason::Malformed),
                "{bad}"
            );
        }
    }

    #[test]
    fn empty_bundle_is_all_zero() {
        assert!(is_empty_bundle(ResourceBundle::ZERO));
        assert!(!is_empty_bundle(ResourceBundle::new(
            0.0, 0.0, 0.0, 0.0, 0.1
        )));
    }
}
