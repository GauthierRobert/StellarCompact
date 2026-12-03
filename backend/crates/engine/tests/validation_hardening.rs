//! Validator hardening: the numeric fields an agent controls, closed offers,
//! unpriced techs, and the presence a fleet under way does (not) give.
//!
//! Each test names an input the JVM-era validator accepted and that was an
//! exploit or a guaranteed no-op.

mod common;

use std::collections::BTreeMap;

use common::*;
use stellar_engine::action::{Action, EspionageOperation};
use stellar_engine::map::LaneNetwork;
use stellar_engine::state::{
    FactionId, GameState, OrderStatus, PhysicalResource, ResourceBundle, RouteKind, TechId,
    TechProgress, TechStatus, TreatyType,
};
use stellar_engine::testkit::validation::*;
use stellar_engine::validation::validator::{
    MESSAGE_TEXT_CAP, TREATY_TERMS_CAP, validate, validate_without_network,
};
use stellar_engine::validation::{RejectionReason, ValidationResult};

fn check(state: &GameState, actor: &FactionId, action: &Action) -> ValidationResult {
    validate_without_network(state, actor, action, &profile())
}

fn as_alpha(action: &Action) -> ValidationResult {
    check(&base_state(), &alpha(), action)
}

/// Every way one component of a bundle can be an impossible amount.
fn bad_bundles() -> Vec<ResourceBundle> {
    let mut out = Vec::new();
    for bad in [-5.0, -1.0e-9, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        out.push(ResourceBundle::new(bad, 0.0, 0.0, 0.0, 0.0));
        out.push(ResourceBundle::new(1.0, bad, 0.0, 0.0, 0.0));
        out.push(ResourceBundle::new(1.0, 0.0, bad, 0.0, 0.0));
        out.push(ResourceBundle::new(1.0, 0.0, 0.0, bad, 0.0));
        out.push(ResourceBundle::new(1.0, 0.0, 0.0, 0.0, bad));
    }
    out
}

// ===== 1. Resource amounts =====

#[test]
fn tribute_of_an_impossible_amount_is_malformed() {
    for bad in bad_bundles() {
        assert_rejected(&as_alpha(&tribute(beta(), bad)), RejectionReason::Malformed);
    }
}

#[test]
fn demanding_an_impossible_amount_is_malformed() {
    for bad in bad_bundles() {
        assert_rejected(
            &as_alpha(&demand_tribute(beta(), bad)),
            RejectionReason::Malformed,
        );
    }
}

#[test]
fn trade_with_an_impossible_amount_on_either_side_is_malformed() {
    for bad in bad_bundles() {
        assert_rejected(
            &as_alpha(&propose_trade(beta(), bad, energy(1.0))),
            RejectionReason::Malformed,
        );
        assert_rejected(
            &as_alpha(&propose_trade(beta(), energy(1.0), bad)),
            RejectionReason::Malformed,
        );
    }
}

#[test]
fn trade_expiry_must_be_positive() {
    let offer = |expires_in| Action::ProposeTrade {
        to: beta(),
        give: energy(1.0),
        receive: energy(1.0),
        expires_in,
    };
    assert_valid(&as_alpha(&offer(None)));
    assert_valid(&as_alpha(&offer(Some(1))));
    for bad in [0, -1, i32::MIN] {
        assert_rejected(&as_alpha(&offer(Some(bad))), RejectionReason::Malformed);
    }
}

#[test]
fn demand_or_else_text_is_capped() {
    let demand = |text: String| Action::DemandTribute {
        from: beta(),
        resources: energy(1.0),
        or_else: Some(text),
    };
    assert_valid(&as_alpha(&demand("x".repeat(MESSAGE_TEXT_CAP))));
    assert_rejected(
        &as_alpha(&demand("x".repeat(MESSAGE_TEXT_CAP + 1))),
        RejectionReason::Malformed,
    );
}

// ===== 1. The other numeric fields =====

#[test]
fn negative_build_slot_is_malformed() {
    for slot in [-1, i32::MIN] {
        assert_rejected(
            &as_alpha(&build(
                planet_a(),
                slot,
                stellar_engine::state::BuildingType::Mine,
            )),
            RejectionReason::Malformed,
        );
    }
}

#[test]
fn route_volume_must_be_finite_and_non_negative() {
    let route = |volume, resources| Action::EstablishRoute {
        system_a: sys_a(),
        system_b: sys_neutral(),
        kind: RouteKind::Commercial,
        resources,
        volume,
    };
    // An empty or oversized route is as malformed as an impossible one.
    for bad in [-1.0, 0.0, 1.0e9, f64::NAN, f64::INFINITY] {
        assert_rejected(
            &as_alpha(&route(bad, vec![PhysicalResource::Minerals])),
            RejectionReason::Malformed,
        );
    }
    assert_rejected(
        &as_alpha(&route(
            1.0,
            vec![PhysicalResource::Minerals, PhysicalResource::Minerals],
        )),
        RejectionReason::Malformed,
    );
    assert_rejected(
        &as_alpha(&route(1.0, Vec::new())),
        RejectionReason::Malformed,
    );
}

#[test]
fn treaty_duration_must_be_positive_and_terms_bounded() {
    let proposal = |terms: BTreeMap<String, String>, duration| Action::ProposeTreaty {
        to: beta(),
        treaty_type: TreatyType::TradePact,
        terms,
        duration,
    };
    assert_valid(&as_alpha(&proposal(BTreeMap::new(), Some(1))));
    for bad in [0, -3, i32::MIN] {
        assert_rejected(
            &as_alpha(&proposal(BTreeMap::new(), Some(bad))),
            RejectionReason::Malformed,
        );
    }
    let many: BTreeMap<String, String> = (0..=TREATY_TERMS_CAP)
        .map(|i| (format!("k{i}"), "v".to_owned()))
        .collect();
    assert_rejected(&as_alpha(&proposal(many, None)), RejectionReason::Malformed);
    let long = BTreeMap::from([("k".to_owned(), "v".repeat(MESSAGE_TEXT_CAP))]);
    assert_rejected(&as_alpha(&proposal(long, None)), RejectionReason::Malformed);
}

#[test]
fn a_second_treaty_of_the_same_type_between_the_same_pair_is_rejected() {
    for existing in [
        active_treaty(TreatyType::TradePact, alpha(), beta()),
        proposed_treaty(TreatyType::TradePact, beta(), alpha()),
    ] {
        let state = base_state_with(vec![existing], rich(), BTreeMap::new(), Vec::new());
        assert_rejected(
            &check(&state, &alpha(), &propose_treaty(beta())),
            RejectionReason::Malformed,
        );
    }
    // A different type is a different treaty.
    let state = base_state_with(
        vec![active_treaty(TreatyType::NonAggression, alpha(), beta())],
        rich(),
        BTreeMap::new(),
        Vec::new(),
    );
    assert_valid(&check(&state, &alpha(), &propose_treaty(beta())));
}

#[test]
fn move_fleet_path_length_is_bounded() {
    // Three systems in the fixture world: more than six hops is a loop.
    let mut path = vec![sys_neutral(); 6];
    path.push(sys_b());
    assert_rejected(
        &as_alpha(&move_fleet(fleet_a(), path, sys_b())),
        RejectionReason::NoPath,
    );
}

#[test]
fn move_fleet_needs_the_energy_for_the_journey() {
    let lanes = LaneNetwork::builder()
        .add_lane(sys_a(), sys_neutral(), 2)
        .expect("valid lane")
        .build();
    // 2 lane ticks at 0.5 Energy each.
    let go = move_fleet(fleet_a(), vec![sys_neutral()], sys_neutral());
    let with = |e: f64| base_state_with(Vec::new(), energy(e), BTreeMap::new(), Vec::new());
    assert_valid(&validate(&with(1.0), &alpha(), &go, &profile(), &lanes));
    assert_rejected(
        &validate(&with(0.99), &alpha(), &go, &profile(), &lanes),
        RejectionReason::InsufficientResources,
    );
}

// ===== 2. Closed offers =====

#[test]
fn a_filled_or_cancelled_offer_cannot_be_answered_or_withdrawn() {
    for status in [OrderStatus::Filled, OrderStatus::Cancelled] {
        let mut closed = offer(offer_1(), beta());
        closed.status = status;
        let state = base_state_with_offer(closed);
        for (actor, action) in [
            (alpha(), accept_trade(offer_1())),
            (alpha(), decline_trade(offer_1())),
            (beta(), withdraw_trade(offer_1())),
        ] {
            assert_rejected(
                &check(&state, &actor, &action),
                RejectionReason::OfferExpired,
            );
        }
    }
}

#[test]
fn an_open_or_partially_filled_offer_can_be_answered_and_withdrawn() {
    for status in [OrderStatus::Open, OrderStatus::PartiallyFilled] {
        let mut live = offer(offer_1(), beta());
        live.status = status;
        let state = base_state_with_offer(live);
        assert_valid(&check(&state, &alpha(), &accept_trade(offer_1())));
        assert_valid(&check(&state, &alpha(), &decline_trade(offer_1())));
        assert_valid(&check(&state, &beta(), &withdraw_trade(offer_1())));
    }
}

// ===== 3. Unpriced tech =====

/// A progress entry for a tech the profile does not price (a stale save, an
/// injected state) used to make the tech researchable for free.
#[test]
fn research_of_a_tech_the_profile_does_not_price_is_unknown() {
    let phantom = TechId::new("phantomTech");
    let tech = BTreeMap::from([(
        phantom.clone(),
        TechProgress::new(phantom, TechStatus::Locked, 0),
    )]);
    let state = base_state_with(Vec::new(), rich(), tech, Vec::new());
    assert_rejected(
        &check(&state, &alpha(), &research("phantomTech")),
        RejectionReason::TargetUnknown,
    );
}

#[test]
fn research_already_under_way_is_rejected() {
    let tech = BTreeMap::from([(
        tech_drive(),
        TechProgress::new(tech_drive(), TechStatus::Researching, 2),
    )]);
    let state = base_state_with(Vec::new(), rich(), tech, Vec::new());
    assert_rejected(
        &check(&state, &alpha(), &research("warpDrive")),
        RejectionReason::Malformed,
    );
}

// ===== 4. Explore from a fleet under way =====

/// `A - N - B - C`: FLEET_A left B for N and is mid-lane. Its recorded
/// location is still B (the lane origin), but it is no longer *in* B, so C —
/// adjacent only to B — is out of reach.
#[test]
fn a_fleet_under_way_gives_no_presence_at_the_system_it_left() {
    let far = stellar_engine::state::SystemId::new("sysC");
    let lanes = LaneNetwork::builder()
        .add_lane(sys_a(), sys_neutral(), 2)
        .and_then(|b| b.add_lane(sys_neutral(), sys_b(), 3))
        .and_then(|b| b.add_lane(sys_b(), far.clone(), 1))
        .expect("valid lanes")
        .build();
    let mut state = base_state().with_system(neutral_system(far.clone(), Vec::new()));
    let parked = fleet_at(fleet_a(), alpha(), sys_b());
    state.put_fleet(parked.clone());
    assert_valid(&validate(
        &state,
        &alpha(),
        &explore(far.clone()),
        &profile(),
        &lanes,
    ));

    let mut moving = parked;
    moving.enroute_path = Some(vec![sys_neutral()]);
    moving.eta_ticks = Some(2);
    state.put_fleet(moving);
    assert_rejected(
        &validate(&state, &alpha(), &explore(far), &profile(), &lanes),
        RejectionReason::NotAdjacent,
    );
}

// ===== War and espionage =====

#[test]
fn declaring_a_war_already_declared_is_rejected() {
    let state = base_state_at_war(alpha(), beta());
    assert_rejected(
        &check(&state, &alpha(), &declare_war(beta())),
        RejectionReason::NotAtPeace,
    );
    assert_rejected(
        &check(&state, &beta(), &declare_war(alpha())),
        RejectionReason::NotAtPeace,
    );
}

#[test]
fn espionage_must_be_affordable() {
    let profile = stellar_engine::config::BalanceProfile::small_default();
    let op = espionage(beta(), EspionageOperation::Sabotage);
    let poor = base_state_with(Vec::new(), energy(5.0), BTreeMap::new(), Vec::new());
    assert_rejected(
        &validate_without_network(&poor, &alpha(), &op, &profile),
        RejectionReason::InsufficientResources,
    );
    assert_valid(&validate_without_network(
        &base_state(),
        &alpha(),
        &op,
        &profile,
    ));
}

#[test]
fn scouting_a_faction_already_revealed_is_rejected() {
    let mut state = base_state();
    let target = state.factions.remove(&beta()).expect("beta");
    let mut target = target;
    target.revealed_intel.insert(alpha());
    state.put_faction(target);
    assert_rejected(
        &check(
            &state,
            &alpha(),
            &espionage(beta(), EspionageOperation::Scout),
        ),
        RejectionReason::AlreadyRevealed,
    );
    // Other operations are still worth running against a revealed target.
    assert_valid(&check(
        &state,
        &alpha(),
        &espionage(beta(), EspionageOperation::Sabotage),
    ));
}
