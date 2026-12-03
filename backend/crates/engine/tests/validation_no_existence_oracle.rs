//! A rejection must not tell "that exists but is not yours" apart from "there is
//! no such thing" for state the actor cannot see (security review, finding 7).
//!
//! Fleets, directed offers between two other factions and treaty proposals
//! between two other factions are hidden by the fog-of-war filter. If the
//! validator answered a guessed id differently depending on whether it names a
//! rival's object, the single re-prompt would be an existence oracle. Each test
//! validates the same action twice — once naming a rival's real object, once
//! naming nothing — and requires the two verdicts to be identical: same reason
//! code, same message (up to the id the agent itself supplied).

mod common;

use common::*;
use stellar_engine::action::Action;
use stellar_engine::map::LaneNetwork;
use stellar_engine::state::{
    FactionId, FleetId, GameState, MarketOrderId, ResourceBundle, TradeOffer, TreatyId, TreatyType,
};
use stellar_engine::testkit::validation::*;
use stellar_engine::validation::validator::{validate, validate_without_network};
use stellar_engine::validation::{RejectionReason, ValidationResult};

const GHOST: &str = "ghost";

fn gamma() -> FactionId {
    FactionId::new("gamma")
}

/// `(reason, message with the id blanked)` of a rejection.
fn verdict(result: &ValidationResult, id: &str) -> (RejectionReason, String) {
    let rejection = result
        .rejection()
        .unwrap_or_else(|| panic!("expected a rejection for '{id}'"));
    (rejection.code, rejection.message.replace(id, "<id>"))
}

/// `action(real)` — naming a rival's object — and `action("ghost")` get the same
/// verdict from `alpha`'s seat, with reason `expected`.
fn assert_indistinguishable(
    state: &GameState,
    lanes: Option<&LaneNetwork>,
    real: &str,
    expected: RejectionReason,
    action: impl Fn(&str) -> Action,
) {
    let run = |id: &str| {
        let action = action(id);
        let result = match lanes {
            Some(lanes) => validate(state, &alpha(), &action, &profile(), lanes),
            None => validate_without_network(state, &alpha(), &action, &profile()),
        };
        verdict(&result, id)
    };
    let (rival, ghost) = (run(real), run(GHOST));
    assert_eq!(
        rival, ghost,
        "a rival's object and a missing one must be indistinguishable"
    );
    assert_eq!(rival.0, expected);
    for word in ["exist", "unknown", "belongs", "another faction"] {
        assert!(
            !rival.1.contains(word),
            "the message hints at existence or ownership: {}",
            rival.1
        );
    }
}

#[test]
fn a_rivals_fleet_and_a_missing_fleet_get_the_same_answer_from_every_rule() {
    let state = base_state_at_war(alpha(), beta());
    let rival = fleet_b();
    let rival = rival.as_str();
    let fleet = |id: &str| FleetId::new(id);
    type Rule = Box<dyn Fn(&str) -> Action>;
    let rules: [(&str, Rule); 6] = [
        (
            "MoveFleet",
            Box::new(move |id| move_fleet(fleet(id), vec![sys_neutral()], sys_neutral())),
        ),
        // The planet is in the rival's system: the fleet is checked before anything
        // about the target is said.
        (
            "Colonize",
            Box::new(move |id| colonize(planet_b(), fleet(id))),
        ),
        (
            "Attack",
            Box::new(move |id| attack_system(fleet(id), sys_b())),
        ),
        (
            "Blockade system",
            Box::new(move |id| blockade_system(fleet(id), sys_b())),
        ),
        (
            "Blockade route",
            Box::new(move |id| blockade_route(fleet(id), route_b())),
        ),
        ("Raid", Box::new(move |id| raid(fleet(id), route_b()))),
    ];
    for (name, action) in rules {
        eprintln!("{name}");
        assert_indistinguishable(&state, None, rival, RejectionReason::NotOwned, action);
    }
}

#[test]
fn an_offer_between_two_rivals_and_a_missing_offer_get_the_same_answer() {
    // A directed market order and a barter offer, both from beta to gamma.
    let order = offer_to(MarketOrderId::new("order-bg"), beta(), gamma(), 1000);
    let mut state = base_state_with_offer(order);
    let barter = TradeOffer {
        id: MarketOrderId::new("offer:beta:gamma:4:0"),
        from: beta(),
        to: gamma(),
        give: ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 0.0),
        receive: ResourceBundle::new(0.0, 1.0, 0.0, 0.0, 0.0),
        placed_tick: 4,
        expires_tick: 1000,
    };
    state.trade_offers.insert(barter.id.clone(), barter);

    for real in ["order-bg", "offer:beta:gamma:4:0"] {
        for action in [accept_trade, decline_trade, withdraw_trade] {
            assert_indistinguishable(&state, None, real, RejectionReason::NotOwned, |id| {
                action(MarketOrderId::new(id))
            });
        }
    }
    // An offer addressed to alpha is alpha's to answer but not to withdraw — and
    // withdrawing it reads exactly like withdrawing nothing.
    assert_indistinguishable(
        &base_state(),
        None,
        offer_1().as_str(),
        RejectionReason::NotOwned,
        |id| withdraw_trade(MarketOrderId::new(id)),
    );
}

#[test]
fn a_treaty_between_two_rivals_and_a_missing_treaty_get_the_same_answer() {
    for (treaty, verbs) in [
        (
            proposed_treaty(TreatyType::Alliance, beta(), gamma()),
            vec![
                accept_treaty as fn(TreatyId) -> Action,
                decline_treaty,
                break_treaty,
            ],
        ),
        (
            active_treaty(TreatyType::Alliance, beta(), gamma()),
            vec![
                accept_treaty as fn(TreatyId) -> Action,
                decline_treaty,
                break_treaty,
            ],
        ),
    ] {
        let real = treaty.id.clone();
        let state = base_state().with_treaty(treaty);
        for verb in verbs {
            assert_indistinguishable(
                &state,
                None,
                real.as_str(),
                RejectionReason::NotOwned,
                |id| verb(TreatyId::new(id)),
            );
        }
    }
}

/// `sys_a — sys_neutral` only: beta's fleet at `sys_b` is out of alpha's reach.
fn lanes_without_contact() -> LaneNetwork {
    LaneNetwork::builder()
        .add_lane(sys_a(), sys_neutral(), 1)
        .expect("valid lane")
        .build()
}

#[test]
fn a_rival_fleet_out_of_reach_is_as_unknown_as_one_that_does_not_exist() {
    let lanes = lanes_without_contact();
    // Whatever the diplomatic situation, an out-of-reach target says nothing about
    // itself: not its owner, not a treaty, not the missing war.
    let at_peace = base_state();
    let at_war = base_state_at_war(alpha(), beta());
    let allied = base_state().with_treaty(active_treaty(TreatyType::Alliance, alpha(), beta()));
    let mut answers = Vec::new();
    for state in [&at_peace, &at_war, &allied] {
        let rival = fleet_b();
        assert_indistinguishable(
            state,
            Some(&lanes),
            rival.as_str(),
            RejectionReason::TargetUnknown,
            |id| attack_fleet(fleet_a(), FleetId::new(id)),
        );
        let result = validate(
            state,
            &alpha(),
            &attack_fleet(fleet_a(), fleet_b()),
            &profile(),
            &lanes,
        );
        let (_, message) = verdict(&result, fleet_b().as_str());
        assert!(
            !message.contains(beta().as_str()),
            "the owner leaked: {message}"
        );
        answers.push(message);
    }
    answers.dedup();
    assert_eq!(answers.len(), 1, "one answer whatever the diplomacy");
}

#[test]
fn a_rival_fleet_within_reach_still_gets_the_diplomatic_reason() {
    let lanes = LaneNetwork::builder()
        .add_lane(sys_a(), sys_b(), 1)
        .expect("valid lane")
        .build();
    let strike = attack_fleet(fleet_a(), fleet_b());
    assert_rejected(
        &validate(&base_state(), &alpha(), &strike, &profile(), &lanes),
        RejectionReason::NotAtWar,
    );
    assert_valid(&validate(
        &base_state_at_war(alpha(), beta()),
        &alpha(),
        &strike,
        &profile(),
        &lanes,
    ));
    // The actor's own fleets are no secret, in reach or not.
    let own = base_state().with_fleet(fleet_at(FleetId::new("fleet-a2"), alpha(), sys_neutral()));
    assert_rejected(
        &validate(
            &own,
            &alpha(),
            &attack_fleet(fleet_a(), FleetId::new("fleet-a2")),
            &profile(),
            &lanes_without_contact(),
        ),
        RejectionReason::SelfTarget,
    );
}
