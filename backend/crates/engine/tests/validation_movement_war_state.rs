//! The lane-adjacency / reachability rules of `Explore`, `Colonize` and
//! `MoveFleet` when a lane network is supplied, and their interplay with the
//! war-state gate of the kinetic actions.
//!
//! Lane graph: `SYS_A - SYS_NEUTRAL - SYS_B` (A is adjacent to the neutral
//! system; B is two hops from A). FLEET_A (ALPHA) is stationed at SYS_A.

mod common;

use common::*;
use stellar_engine::action::Action;
use stellar_engine::map::LaneNetwork;
use stellar_engine::testkit::validation::*;
use stellar_engine::validation::validator::{validate, validate_without_network};
use stellar_engine::validation::{RejectionReason, ValidationResult};

fn lanes() -> LaneNetwork {
    LaneNetwork::builder()
        .add_lane(sys_a(), sys_neutral(), 2)
        .and_then(|b| b.add_lane(sys_neutral(), sys_b(), 3))
        .expect("valid lanes")
        .build()
}

fn validate_on_lanes(action: Action) -> ValidationResult {
    validate(&base_state(), &alpha(), &action, &profile(), &lanes())
}

fn validate_no_lanes(action: Action) -> ValidationResult {
    validate_without_network(&base_state(), &alpha(), &action, &profile())
}

// ===== Explore adjacency =====

/// SYS_NEUTRAL is one lane hop from SYS_A, which ALPHA owns.
#[test]
fn explore_adjacent_neutral_valid() {
    assert_valid(&validate_on_lanes(explore(sys_neutral())));
}

/// SYS_B is two hops from any ALPHA presence.
#[test]
fn explore_non_adjacent_rejected() {
    assert_rejected(
        &validate_on_lanes(explore(sys_b())),
        RejectionReason::NotAdjacent,
    );
}

/// Without a lane graph, adjacency is not enforced.
#[test]
fn explore_with_empty_network_falls_back_to_existence_only() {
    assert_valid(&validate_no_lanes(explore(sys_b())));
}

// ===== MoveFleet origin + real-lane hops =====

/// FLEET_A at SYS_A -> [SYS_NEUTRAL, SYS_B] is a connected lane walk.
#[test]
fn move_fleet_along_real_lanes_valid() {
    assert_valid(&validate_on_lanes(move_fleet(
        fleet_a(),
        vec![sys_neutral(), sys_b()],
        sys_b(),
    )));
}

/// SYS_A -> SYS_B directly is not a lane.
#[test]
fn move_fleet_skipping_a_lane_rejected_no_path() {
    assert_rejected(
        &validate_on_lanes(move_fleet(fleet_a(), vec![sys_b()], sys_b())),
        RejectionReason::NoPath,
    );
}

/// Without a lane graph only the shape (path ends at destination) is checked.
#[test]
fn move_fleet_with_empty_network_falls_back_to_shape_only() {
    assert_valid(&validate_no_lanes(move_fleet(
        fleet_a(),
        vec![sys_b()],
        sys_b(),
    )));
}

// ===== Colonize fleet positioning =====

/// ALPHA owns PLANET_A in SYS_A and FLEET_A is stationed at SYS_A.
#[test]
fn colonize_with_fleet_at_target_valid() {
    assert_valid(&validate_on_lanes(colonize(planet_a(), fleet_a())));
}

/// PLANET_B is in SYS_B; FLEET_A is at SYS_A. (BETA owns SYS_B, so ownership
/// fails first; the point is that it is rejected.)
#[test]
fn colonize_with_fleet_not_at_target_rejected() {
    assert!(!validate_on_lanes(colonize(planet_b(), fleet_a())).is_valid());
}

// ===== war-state gate vs neutral exemption =====

#[test]
fn attack_owned_target_requires_war_but_neutral_is_exempt() {
    assert_valid(&validate_on_lanes(attack_system(fleet_a(), sys_neutral())));
    assert_rejected(
        &validate_on_lanes(attack_system(fleet_a(), sys_b())),
        RejectionReason::NotAtWar,
    );
}

#[test]
fn declaring_war_then_attacking_is_valid() {
    let at_war = base_state_at_war(alpha(), beta());
    let r = validate(
        &at_war,
        &alpha(),
        &attack_system(fleet_a(), sys_b()),
        &profile(),
        &lanes(),
    );
    assert_valid(&r);
}
