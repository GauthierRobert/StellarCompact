//! Per-variant accept and per-rejection-reason tests for the validator, on the
//! hand-authored fixture world (`testkit::validation`): deterministic, no LLM,
//! no randomness. ALPHA acts unless a test says otherwise; no lane network is
//! supplied, so adjacency is not enforced here (see
//! `validation_movement_war_state.rs` for that).
//!
//! Every rejection assertion checks the stable reason code and that the message
//! is non-blank.

mod common;

use std::collections::BTreeMap;

use common::*;
use stellar_engine::action::{Action, EspionageOperation};
use stellar_engine::state::{
    BuildingType, FactionId, FleetId, GameState, MarketOrderId, PlanetId, ResourceBundle, RouteId,
    SystemId, TechProgress, TechStatus, TreatyId, TreatyType,
};
use stellar_engine::testkit::validation::*;
use stellar_engine::validation::validator::validate_without_network;
use stellar_engine::validation::{RejectionReason, ValidationResult};

fn validate_as(state: &GameState, actor: &FactionId, action: Action) -> ValidationResult {
    validate_without_network(state, actor, &action, &profile())
}

fn validate_in(state: &GameState, action: Action) -> ValidationResult {
    validate_as(state, &alpha(), action)
}

fn validate(action: Action) -> ValidationResult {
    validate_in(&base_state(), action)
}

// ===== Meta =====

#[test]
fn hold_is_always_valid() {
    assert_valid(&validate(Action::hold()));
}

#[test]
fn unknown_action_rejected() {
    let r = assert_rejected(
        &validate(Action::unknown("FutureMove")),
        RejectionReason::UnknownAction,
    );
    assert!(
        r.message.contains("FutureMove"),
        "message should echo the unknown type"
    );
}

#[test]
fn unknown_actor_rejected() {
    let r = validate_as(&base_state(), &FactionId::new("ghost"), Action::hold());
    assert_rejected(&r, RejectionReason::TargetUnknown);
}

// ===== Explore =====

/// ALPHA has explored nothing, so a first-time Explore passes.
#[test]
fn explore_first_time_known_system_valid() {
    assert_valid(&validate(explore(sys_neutral())));
}

#[test]
fn explore_unknown_system_rejected() {
    assert_rejected(
        &validate(explore(SystemId::new("nowhere"))),
        RejectionReason::TargetUnknown,
    );
}

/// A redundant Explore of a system already on the actor's map is a wasted slot.
#[test]
fn explore_already_revealed_system_rejected() {
    let state = base_state_with_explored(sys_neutral());
    let r = assert_rejected(
        &validate_in(&state, explore(sys_neutral())),
        RejectionReason::AlreadyRevealed,
    );
    assert!(
        r.message.contains(sys_neutral().as_str()),
        "message should name the already-known system the actor itself supplied"
    );
}

/// The explored set is per system: revealing one does not make another redundant.
#[test]
fn explore_already_revealed_does_not_leak_other_systems() {
    let state = base_state_with_explored(sys_neutral());
    assert_valid(&validate_as(&state, &alpha(), explore(sys_b())));
}

// ===== Colonize =====

/// PLANET_A is in ALPHA-owned SYS_A; colonising within one's own system is legal.
#[test]
fn colonize_neutral_with_own_fleet_valid() {
    let frontier = PlanetId::new("planetN");
    let state = base_state().with_system(neutral_system(
        sys_neutral(),
        vec![planet_with_slots(frontier.clone(), 2, Vec::new())],
    ));
    assert_valid(&validate_in(&state, colonize(frontier, fleet_a())));
}

/// PLANET_A sits in SYS_A, which ALPHA already owns: there is nothing left to
/// colonise, and accepting it would found the same colony every tick.
#[test]
fn colonize_in_own_system_rejected_malformed() {
    assert_rejected(
        &validate(colonize(planet_a(), fleet_a())),
        RejectionReason::Malformed,
    );
}

#[test]
fn colonize_unknown_planet_rejected() {
    assert_rejected(
        &validate(colonize(PlanetId::new("ghostPlanet"), fleet_a())),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn colonize_with_enemy_fleet_rejected_not_owned() {
    assert_rejected(
        &validate(colonize(planet_a(), fleet_b())),
        RejectionReason::NotOwned,
    );
}

/// PLANET_B sits in BETA-owned SYS_B.
#[test]
fn colonize_in_enemy_system_rejected_not_owned() {
    assert_rejected(
        &validate(colonize(planet_b(), fleet_a())),
        RejectionReason::NotOwned,
    );
}

// ===== Build =====

#[test]
fn build_on_owned_planet_with_free_slot_and_resources_valid() {
    assert_valid(&validate(build(planet_a(), 0, BuildingType::Mine)));
}

#[test]
fn build_on_unknown_planet_rejected() {
    assert_rejected(
        &validate(build(PlanetId::new("ghost"), 0, BuildingType::Mine)),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn build_on_enemy_planet_rejected_not_owned() {
    assert_rejected(
        &validate(build(planet_b(), 0, BuildingType::Mine)),
        RejectionReason::NotOwned,
    );
}

/// PLANET_A has 3 slots (0..2); slot 9 is out of range.
#[test]
fn build_slot_out_of_range_rejected_no_free_slot() {
    assert_rejected(
        &validate(build(planet_a(), 9, BuildingType::Mine)),
        RejectionReason::NoFreeSlot,
    );
}

#[test]
fn build_occupied_slot_rejected_no_free_slot() {
    let state = base_state_with(
        Vec::new(),
        rich(),
        BTreeMap::new(),
        vec![active_building(1, BuildingType::Farm)],
    );
    assert_rejected(
        &validate_in(&state, build(planet_a(), 1, BuildingType::Mine)),
        RejectionReason::NoFreeSlot,
    );
}

#[test]
fn build_unaffordable_rejected_insufficient_resources() {
    let state = base_state_with(
        Vec::new(),
        ResourceBundle::ZERO,
        BTreeMap::new(),
        Vec::new(),
    );
    let r = assert_rejected(
        &validate_in(&state, build(planet_a(), 0, BuildingType::Mine)),
        RejectionReason::InsufficientResources,
    );
    assert!(
        r.message.contains("Minerals"),
        "message should name the missing resource"
    );
}

// ===== Research =====

#[test]
fn research_known_affordable_tech_valid() {
    assert_valid(&validate(research("warpDrive")));
}

#[test]
fn research_unknown_tech_rejected() {
    assert_rejected(
        &validate(research("phlogiston")),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn research_already_unlocked_rejected_malformed() {
    let state = base_state_with(
        Vec::new(),
        rich(),
        BTreeMap::from([(
            tech_drive(),
            TechProgress::new(tech_drive(), TechStatus::Unlocked, 5),
        )]),
        Vec::new(),
    );
    assert_rejected(
        &validate_in(&state, research("warpDrive")),
        RejectionReason::Malformed,
    );
}

#[test]
fn research_unaffordable_rejected_insufficient_resources() {
    let state = base_state_with(
        Vec::new(),
        ResourceBundle::ZERO,
        BTreeMap::new(),
        Vec::new(),
    );
    assert_rejected(
        &validate_in(&state, research("warpDrive")),
        RejectionReason::InsufficientResources,
    );
}

// ===== Terraform =====

#[test]
fn terraform_with_active_terraformer_valid() {
    let state = base_state_with(
        Vec::new(),
        rich(),
        BTreeMap::new(),
        vec![active_building(0, BuildingType::Terraformer)],
    );
    // A terran world is the top of the fixture's chain: nothing to improve.
    assert_rejected(
        &validate_as(&state, &alpha(), terraform(planet_a())),
        RejectionReason::Malformed,
    );
    let mut state = state;
    for planet in &mut state.systems.get_mut(&sys_a()).unwrap().planets {
        planet.biome = stellar_engine::state::Biome::Toxic;
    }
    assert_valid(&validate_as(&state, &alpha(), terraform(planet_a())));
}

#[test]
fn terraform_unknown_planet_rejected() {
    assert_rejected(
        &validate(terraform(PlanetId::new("ghost"))),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn terraform_enemy_planet_rejected_not_owned() {
    assert_rejected(&validate(terraform(planet_b())), RejectionReason::NotOwned);
}

#[test]
fn terraform_without_terraformer_rejected_malformed() {
    assert_rejected(&validate(terraform(planet_a())), RejectionReason::Malformed);
}

// ===== BuildFleet =====

#[test]
fn build_fleet_with_active_shipyard_valid() {
    let state = base_state_with(
        Vec::new(),
        rich(),
        BTreeMap::new(),
        vec![active_building(0, BuildingType::Shipyard)],
    );
    assert_valid(&validate_as(
        &state,
        &alpha(),
        build_fleet(sys_a(), "scout"),
    ));
}

/// The fixture profile rates only the `scout` tier.
#[test]
fn build_fleet_unknown_ship_spec_rejected() {
    let state = base_state_with(
        Vec::new(),
        rich(),
        BTreeMap::new(),
        vec![active_building(0, BuildingType::Shipyard)],
    );
    assert_rejected(
        &validate_as(&state, &alpha(), build_fleet(sys_a(), "deathStar")),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn build_fleet_unknown_system_rejected() {
    assert_rejected(
        &validate(build_fleet(SystemId::new("ghost"), "cruiser")),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn build_fleet_enemy_system_rejected_not_owned() {
    assert_rejected(
        &validate(build_fleet(sys_b(), "cruiser")),
        RejectionReason::NotOwned,
    );
}

#[test]
fn build_fleet_without_shipyard_rejected_malformed() {
    assert_rejected(
        &validate(build_fleet(sys_a(), "cruiser")),
        RejectionReason::Malformed,
    );
}

// ===== MoveFleet =====

#[test]
fn move_fleet_well_formed_path_valid() {
    assert_valid(&validate(move_fleet(
        fleet_a(),
        vec![sys_neutral()],
        sys_neutral(),
    )));
}

/// Same verdict as for a rival's (see `validation_no_existence_oracle.rs`).
#[test]
fn move_unknown_fleet_rejected() {
    assert_rejected(
        &validate(move_fleet(
            FleetId::new("ghost"),
            vec![sys_neutral()],
            sys_neutral(),
        )),
        RejectionReason::NotOwned,
    );
}

#[test]
fn move_enemy_fleet_rejected_not_owned() {
    assert_rejected(
        &validate(move_fleet(fleet_b(), vec![sys_neutral()], sys_neutral())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn move_to_unknown_destination_rejected() {
    let ghost = SystemId::new("ghost");
    assert_rejected(
        &validate(move_fleet(fleet_a(), vec![ghost.clone()], ghost)),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn move_empty_path_rejected_no_path() {
    assert_rejected(
        &validate(move_fleet(fleet_a(), Vec::new(), sys_neutral())),
        RejectionReason::NoPath,
    );
}

#[test]
fn move_path_not_ending_at_destination_rejected_no_path() {
    assert_rejected(
        &validate(move_fleet(fleet_a(), vec![sys_b()], sys_neutral())),
        RejectionReason::NoPath,
    );
}

// ===== EstablishRoute =====

#[test]
fn establish_route_to_a_trade_partner_valid() {
    let state = base_state_with(
        vec![active_treaty(TreatyType::TradePact, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_valid(&validate_as(
        &state,
        &alpha(),
        establish_route(sys_a(), sys_b()),
    ));
}

/// The far end must be the actor's or a trade partner's: an unowned system,
/// or one of a faction with no trade pact, is not serviceable.
#[test]
fn establish_route_to_an_unfriendly_far_end_rejected_not_owned() {
    assert_rejected(
        &validate(establish_route(sys_a(), sys_neutral())),
        RejectionReason::NotOwned,
    );
    assert_rejected(
        &validate(establish_route(sys_a(), sys_b())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn establish_route_same_endpoints_rejected_malformed() {
    assert_rejected(
        &validate(establish_route(sys_a(), sys_a())),
        RejectionReason::Malformed,
    );
}

#[test]
fn establish_route_unknown_endpoint_rejected() {
    assert_rejected(
        &validate(establish_route(sys_a(), SystemId::new("ghost"))),
        RejectionReason::TargetUnknown,
    );
}

/// Neither endpoint is ALPHA's: SYS_B is BETA's and SYS_NEUTRAL is unowned.
#[test]
fn establish_route_with_no_owned_endpoint_rejected_not_owned() {
    assert_rejected(
        &validate(establish_route(sys_b(), sys_neutral())),
        RejectionReason::NotOwned,
    );
}

// ===== SendMessage =====

#[test]
fn send_message_to_other_faction_valid() {
    assert_valid(&validate(send_message(beta(), "greetings")));
}

#[test]
fn send_message_to_self_rejected_self_target() {
    assert_rejected(
        &validate(send_message(alpha(), "hi me")),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn send_message_to_unknown_rejected() {
    assert_rejected(
        &validate(send_message(FactionId::new("ghost"), "hi")),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn send_message_over_cap_rejected_malformed() {
    assert_rejected(
        &validate(send_message(beta(), &"x".repeat(5000))),
        RejectionReason::Malformed,
    );
}

// ===== ProposeTrade =====

#[test]
fn propose_trade_affordable_valid() {
    assert_valid(&validate(propose_trade(
        beta(),
        energy(10.0),
        ResourceBundle::new(0.0, 10.0, 0.0, 0.0, 0.0),
    )));
}

#[test]
fn propose_trade_to_self_rejected_self_target() {
    assert_rejected(
        &validate(propose_trade(alpha(), energy(10.0), ResourceBundle::ZERO)),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn propose_trade_unknown_party_rejected() {
    assert_rejected(
        &validate(propose_trade(
            FactionId::new("ghost"),
            energy(10.0),
            ResourceBundle::ZERO,
        )),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn propose_trade_empty_for_empty_rejected_malformed() {
    assert_rejected(
        &validate(propose_trade(
            beta(),
            ResourceBundle::ZERO,
            ResourceBundle::ZERO,
        )),
        RejectionReason::Malformed,
    );
}

#[test]
fn propose_trade_unaffordable_give_rejected_insufficient_resources() {
    let state = base_state_with(
        Vec::new(),
        ResourceBundle::ZERO,
        BTreeMap::new(),
        Vec::new(),
    );
    assert_rejected(
        &validate_in(
            &state,
            propose_trade(beta(), energy(10.0), ResourceBundle::ZERO),
        ),
        RejectionReason::InsufficientResources,
    );
}

// ===== Accept/Decline/Withdraw Trade =====

#[test]
fn accept_existing_offer_valid() {
    assert_valid(&validate(accept_trade(offer_1())));
}

/// Same verdict as for a rival's (see `validation_no_existence_oracle.rs`).
#[test]
fn accept_unknown_offer_rejected() {
    assert_rejected(
        &validate(accept_trade(MarketOrderId::new("ghost"))),
        RejectionReason::NotOwned,
    );
}

#[test]
fn decline_existing_offer_valid() {
    assert_valid(&validate(decline_trade(offer_1())));
}

/// OFFER_1 was proposed by BETA, so BETA is the one who may withdraw it.
#[test]
fn withdraw_own_offer_valid() {
    assert_valid(&validate_as(
        &base_state(),
        &beta(),
        withdraw_trade(offer_1()),
    ));
}

/// ALPHA tries to withdraw BETA's offer.
#[test]
fn withdraw_others_offer_rejected_not_owned() {
    assert_rejected(
        &validate(withdraw_trade(offer_1())),
        RejectionReason::NotOwned,
    );
}

// ===== Directed offer: addressee + expiry =====

/// OFFER_1: proposed by BETA, addressed to ALPHA, expires tick 1000 (state tick 5).
#[test]
fn accept_offer_addressed_to_me_valid() {
    assert_valid(&validate(accept_trade(offer_1())));
}

#[test]
fn accept_offer_addressed_to_another_rejected_not_owned() {
    let state = base_state_with_offer(offer_to(offer_1(), beta(), beta(), 1000));
    assert_rejected(
        &validate_in(&state, accept_trade(offer_1())),
        RejectionReason::NotOwned,
    );
}

/// Addressed to ALPHA but expired at tick 4 (state tick is 5).
#[test]
fn accept_expired_offer_rejected_offer_expired() {
    let state = base_state_with_offer(offer_to(offer_1(), beta(), alpha(), 4));
    assert_rejected(
        &validate_in(&state, accept_trade(offer_1())),
        RejectionReason::OfferExpired,
    );
}

#[test]
fn decline_offer_addressed_to_another_rejected_not_owned() {
    let state = base_state_with_offer(offer_to(offer_1(), beta(), beta(), 1000));
    assert_rejected(
        &validate_in(&state, decline_trade(offer_1())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn decline_expired_offer_rejected_offer_expired() {
    let state = base_state_with_offer(offer_to(offer_1(), beta(), alpha(), 4));
    assert_rejected(
        &validate_in(&state, decline_trade(offer_1())),
        RejectionReason::OfferExpired,
    );
}

/// An open order-book order is matched by the engine, not accepted by id.
#[test]
fn accept_open_book_order_with_no_addressee_rejected_not_owned() {
    let mut open_order = offer_to(offer_1(), beta(), alpha(), 1000);
    open_order.addressee = None;
    let state = base_state_with_offer(open_order);
    assert_rejected(
        &validate_in(&state, accept_trade(offer_1())),
        RejectionReason::NotOwned,
    );
}

/// A proposer may tidy up its own expired offer: Withdraw has no expiry gate.
#[test]
fn withdraw_expired_own_offer_rejected_offer_expired() {
    let state = base_state_with_offer(offer_to(offer_1(), beta(), alpha(), 4));
    assert_rejected(
        &validate_as(&state, &beta(), withdraw_trade(offer_1())),
        RejectionReason::OfferExpired,
    );
}

// ===== ProposeTreaty =====

#[test]
fn propose_treaty_to_other_valid() {
    assert_valid(&validate(propose_treaty(beta())));
}

#[test]
fn propose_treaty_to_self_rejected_self_target() {
    assert_rejected(
        &validate(propose_treaty(alpha())),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn propose_treaty_unknown_party_rejected() {
    assert_rejected(
        &validate(propose_treaty(FactionId::new("ghost"))),
        RejectionReason::TargetUnknown,
    );
}

// ===== Accept/Decline/Break Treaty =====

#[test]
fn accept_proposed_treaty_as_party_valid() {
    let state = base_state_with(
        vec![proposed_treaty(TreatyType::Alliance, beta(), alpha())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_valid(&validate_as(&state, &alpha(), accept_treaty(treaty_1())));
}

/// ALPHA proposed the treaty (first party): it cannot also sign for BETA.
#[test]
fn accept_own_proposal_rejected_not_owned() {
    let state = base_state_with(
        vec![proposed_treaty(TreatyType::Alliance, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_rejected(
        &validate_as(&state, &alpha(), accept_treaty(treaty_1())),
        RejectionReason::NotOwned,
    );
}

/// Same verdict as for a rival's (see `validation_no_existence_oracle.rs`).
#[test]
fn accept_unknown_treaty_rejected() {
    assert_rejected(
        &validate(accept_treaty(TreatyId::new("ghost"))),
        RejectionReason::NotOwned,
    );
}

/// The treaty is between BETA and GAMMA; ALPHA is not a party.
#[test]
fn accept_treaty_not_a_party_rejected_not_owned() {
    let state = base_state_with(
        vec![proposed_treaty(
            TreatyType::Alliance,
            beta(),
            FactionId::new("gamma"),
        )],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_rejected(
        &validate_in(&state, accept_treaty(treaty_1())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn accept_already_active_treaty_rejected_malformed() {
    let state = base_state_with(
        vec![active_treaty(TreatyType::Alliance, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_rejected(
        &validate_in(&state, accept_treaty(treaty_1())),
        RejectionReason::Malformed,
    );
}

#[test]
fn break_active_treaty_as_party_valid() {
    let state = base_state_with(
        vec![active_treaty(TreatyType::NonAggression, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_valid(&validate_as(&state, &alpha(), break_treaty(treaty_1())));
}

#[test]
fn break_proposed_treaty_rejected_malformed() {
    let state = base_state_with(
        vec![proposed_treaty(TreatyType::NonAggression, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_rejected(
        &validate_in(&state, break_treaty(treaty_1())),
        RejectionReason::Malformed,
    );
}

#[test]
fn decline_proposed_treaty_valid() {
    let state = base_state_with(
        vec![proposed_treaty(TreatyType::TradePact, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_valid(&validate_as(&state, &alpha(), decline_treaty(treaty_1())));
}

// ===== Tribute / DemandTribute =====

#[test]
fn tribute_affordable_valid() {
    assert_valid(&validate(tribute(beta(), energy(5.0))));
}

#[test]
fn tribute_to_self_rejected_self_target() {
    assert_rejected(
        &validate(tribute(alpha(), energy(5.0))),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn tribute_unknown_recipient_rejected() {
    assert_rejected(
        &validate(tribute(FactionId::new("ghost"), energy(5.0))),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn tribute_empty_rejected_malformed() {
    assert_rejected(
        &validate(tribute(beta(), ResourceBundle::ZERO)),
        RejectionReason::Malformed,
    );
}

#[test]
fn tribute_unaffordable_rejected_insufficient_resources() {
    let state = base_state_with(
        Vec::new(),
        ResourceBundle::ZERO,
        BTreeMap::new(),
        Vec::new(),
    );
    assert_rejected(
        &validate_in(&state, tribute(beta(), energy(5.0))),
        RejectionReason::InsufficientResources,
    );
}

#[test]
fn demand_tribute_from_other_valid() {
    assert_valid(&validate(demand_tribute(beta(), energy(5.0))));
}

#[test]
fn demand_tribute_from_self_rejected_self_target() {
    assert_rejected(
        &validate(demand_tribute(alpha(), energy(5.0))),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn demand_tribute_unknown_target_rejected() {
    assert_rejected(
        &validate(demand_tribute(FactionId::new("ghost"), energy(5.0))),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn demand_tribute_empty_rejected_malformed() {
    assert_rejected(
        &validate(demand_tribute(beta(), ResourceBundle::ZERO)),
        RejectionReason::Malformed,
    );
}

// ===== DeclareWar =====

#[test]
fn declare_war_on_other_with_no_treaty_valid() {
    assert_valid(&validate(declare_war(beta())));
}

#[test]
fn declare_war_on_self_rejected_self_target() {
    assert_rejected(&validate(declare_war(alpha())), RejectionReason::SelfTarget);
}

#[test]
fn declare_war_unknown_target_rejected() {
    assert_rejected(
        &validate(declare_war(FactionId::new("ghost"))),
        RejectionReason::TargetUnknown,
    );
}

/// TREATY_FORBIDS carries the blocking treaty id as structured context.
#[test]
fn declare_war_blocked_by_non_aggression_rejected_treaty_forbids_with_id() {
    let state = base_state_with(
        vec![active_treaty(TreatyType::NonAggression, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    let r = assert_rejected(
        &validate_in(&state, declare_war(beta())),
        RejectionReason::TreatyForbids,
    );
    assert_eq!(r.treaty_id, Some(treaty_1()));
    assert!(
        r.message.contains(treaty_1().as_str()),
        "message must include the treaty id"
    );
}

// ===== Attack =====

/// A declared war legalises the strike on an owned target.
#[test]
fn attack_enemy_system_at_war_valid() {
    let state = base_state_at_war(alpha(), beta());
    assert_valid(&validate_as(
        &state,
        &alpha(),
        attack_system(fleet_a(), sys_b()),
    ));
}

/// Peace without a treaty is still peace: no treaty forbids it, but a war is required.
#[test]
fn attack_enemy_system_not_at_war_rejected() {
    assert_rejected(
        &validate(attack_system(fleet_a(), sys_b())),
        RejectionReason::NotAtWar,
    );
}

/// An unowned target needs no war.
#[test]
fn attack_neutral_system_valid() {
    assert_valid(&validate(attack_system(fleet_a(), sys_neutral())));
}

#[test]
fn attack_enemy_fleet_at_war_valid() {
    let state = base_state_at_war(alpha(), beta());
    assert_valid(&validate_as(
        &state,
        &alpha(),
        attack_fleet(fleet_a(), fleet_b()),
    ));
}

#[test]
fn attack_enemy_fleet_not_at_war_rejected() {
    assert_rejected(
        &validate(attack_fleet(fleet_a(), fleet_b())),
        RejectionReason::NotAtWar,
    );
}

/// Same verdict as for a rival's (see `validation_no_existence_oracle.rs`).
#[test]
fn attack_unknown_fleet_rejected() {
    assert_rejected(
        &validate(attack_system(FleetId::new("ghost"), sys_b())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn attack_with_enemy_fleet_rejected_not_owned() {
    assert_rejected(
        &validate(attack_system(fleet_b(), sys_b())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn attack_unknown_target_system_rejected() {
    assert_rejected(
        &validate(attack_system(fleet_a(), SystemId::new("ghost"))),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn attack_own_system_rejected_self_target() {
    assert_rejected(
        &validate(attack_system(fleet_a(), sys_a())),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn attack_own_fleet_rejected_self_target() {
    assert_rejected(
        &validate(attack_fleet(fleet_a(), fleet_a())),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn attack_peace_bound_enemy_rejected_treaty_forbids_with_id() {
    let state = base_state_with(
        vec![active_treaty(TreatyType::Alliance, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    let r = assert_rejected(
        &validate_in(&state, attack_system(fleet_a(), sys_b())),
        RejectionReason::TreatyForbids,
    );
    assert_eq!(r.treaty_id, Some(treaty_1()));
}

// ===== Blockade =====

#[test]
fn blockade_enemy_route_at_war_valid() {
    let state = base_state_at_war(alpha(), beta());
    assert_valid(&validate_as(
        &state,
        &alpha(),
        blockade_route(fleet_a(), route_b()),
    ));
}

#[test]
fn blockade_enemy_route_not_at_war_rejected() {
    assert_rejected(
        &validate(blockade_route(fleet_a(), route_b())),
        RejectionReason::NotAtWar,
    );
}

#[test]
fn blockade_enemy_system_at_war_valid() {
    let state = base_state_at_war(alpha(), beta());
    assert_valid(&validate_as(
        &state,
        &alpha(),
        blockade_system(fleet_a(), sys_b()),
    ));
}

#[test]
fn blockade_enemy_system_not_at_war_rejected() {
    assert_rejected(
        &validate(blockade_system(fleet_a(), sys_b())),
        RejectionReason::NotAtWar,
    );
}

#[test]
fn blockade_unknown_route_rejected() {
    assert_rejected(
        &validate(blockade_route(fleet_a(), RouteId::new("ghost"))),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn blockade_with_enemy_fleet_rejected_not_owned() {
    assert_rejected(
        &validate(blockade_system(fleet_b(), sys_b())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn blockade_own_system_rejected_self_target() {
    assert_rejected(
        &validate(blockade_system(fleet_a(), sys_a())),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn blockade_peace_bound_enemy_rejected_treaty_forbids() {
    let state = base_state_with(
        vec![active_treaty(TreatyType::Ceasefire, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    let r = assert_rejected(
        &validate_in(&state, blockade_route(fleet_a(), route_b())),
        RejectionReason::TreatyForbids,
    );
    assert_eq!(r.treaty_id, Some(treaty_1()));
}

// ===== Raid =====

#[test]
fn raid_enemy_route_at_war_valid() {
    let state = base_state_at_war(alpha(), beta());
    assert_valid(&validate_as(&state, &alpha(), raid(fleet_a(), route_b())));
}

/// A route always has an owner, so a raid always needs a war.
#[test]
fn raid_enemy_route_not_at_war_rejected() {
    assert_rejected(
        &validate(raid(fleet_a(), route_b())),
        RejectionReason::NotAtWar,
    );
}

/// Same verdict as for a rival's (see `validation_no_existence_oracle.rs`).
#[test]
fn raid_unknown_fleet_rejected() {
    assert_rejected(
        &validate(raid(FleetId::new("ghost"), route_b())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn raid_with_enemy_fleet_rejected_not_owned() {
    assert_rejected(
        &validate(raid(fleet_b(), route_b())),
        RejectionReason::NotOwned,
    );
}

#[test]
fn raid_unknown_route_rejected() {
    assert_rejected(
        &validate(raid(fleet_a(), RouteId::new("ghost"))),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn raid_peace_bound_enemy_rejected_treaty_forbids() {
    let state = base_state_with(
        vec![active_treaty(TreatyType::NonAggression, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    let r = assert_rejected(
        &validate_in(&state, raid(fleet_a(), route_b())),
        RejectionReason::TreatyForbids,
    );
    assert_eq!(r.treaty_id, Some(treaty_1()));
}

// ===== Espionage =====

#[test]
fn espionage_on_other_valid() {
    assert_valid(&validate(espionage(beta(), EspionageOperation::Scout)));
}

#[test]
fn espionage_on_self_rejected_self_target() {
    assert_rejected(
        &validate(espionage(alpha(), EspionageOperation::Sabotage)),
        RejectionReason::SelfTarget,
    );
}

#[test]
fn espionage_unknown_target_rejected() {
    assert_rejected(
        &validate(espionage(
            FactionId::new("ghost"),
            EspionageOperation::StealIntel,
        )),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn espionage_not_blocked_by_peace_treaty() {
    let state = base_state_with(
        vec![active_treaty(TreatyType::Alliance, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_valid(&validate_as(
        &state,
        &alpha(),
        espionage(beta(), EspionageOperation::Scout),
    ));
}
