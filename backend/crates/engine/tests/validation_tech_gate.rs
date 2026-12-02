//! The tech gates, exercised against the shipped `small-default` profile (which
//! carries real `tech.prereqs`/`tech.unlocks` edges, unlike the minimal fixture
//! profile): research prerequisites, the ship-tier gate on `BuildFleet` and the
//! building gate on `Build`.

mod common;

use std::collections::BTreeMap;

use common::*;
use stellar_engine::action::Action;
use stellar_engine::config::BalanceProfile;
use stellar_engine::state::{Building, BuildingType, GameState, TechId, TechProgress, TechStatus};
use stellar_engine::testkit::validation::*;
use stellar_engine::validation::validator::validate_without_network;
use stellar_engine::validation::{RejectionReason, ValidationResult};

fn validate(state: &GameState, action: Action) -> ValidationResult {
    validate_without_network(state, &alpha(), &action, &BalanceProfile::small_default())
}

fn state_with_tech(
    tech: BTreeMap<TechId, TechProgress>,
    planet_a_buildings: Vec<Building>,
) -> GameState {
    base_state_with(Vec::new(), rich(), tech, planet_a_buildings)
}

fn unlocked(keys: &[&str]) -> BTreeMap<TechId, TechProgress> {
    keys.iter()
        .map(|key| {
            let id = TechId::new(*key);
            (id.clone(), TechProgress::new(id, TechStatus::Unlocked, 0))
        })
        .collect()
}

fn shipyard() -> Vec<Building> {
    vec![active_building(0, BuildingType::Shipyard)]
}

// ===== research prerequisite gate =====

/// `cruiserDoctrine` requires `corvetteDoctrine`.
#[test]
fn research_rejected_when_prerequisite_not_unlocked() {
    let state = state_with_tech(BTreeMap::new(), Vec::new());
    let r = assert_rejected(
        &validate(&state, research("cruiserDoctrine")),
        RejectionReason::TechPrereqMissing,
    );
    assert!(r.message.contains("corvetteDoctrine"), "{}", r.message);
}

#[test]
fn research_accepted_when_prerequisite_unlocked() {
    let state = state_with_tech(unlocked(&["corvetteDoctrine"]), Vec::new());
    assert_valid(&validate(&state, research("cruiserDoctrine")));
}

#[test]
fn root_tech_with_no_prereqs_is_accepted() {
    let state = state_with_tech(BTreeMap::new(), Vec::new());
    assert_valid(&validate(&state, research("corvetteDoctrine")));
}

// ===== ship-tier gate on BuildFleet =====

/// `cruiser` is gated by `cruiserDoctrine`: the shipyard is there, the doctrine is not.
#[test]
fn build_fleet_rejected_for_gated_ship_tier_without_doctrine() {
    let state = state_with_tech(BTreeMap::new(), shipyard());
    let r = assert_rejected(
        &validate(&state, build_fleet(sys_a(), "cruiser")),
        RejectionReason::TechPrereqMissing,
    );
    assert!(r.message.contains("cruiserDoctrine"), "{}", r.message);
}

#[test]
fn build_fleet_accepted_for_gated_ship_tier_with_doctrine() {
    let state = state_with_tech(unlocked(&["cruiserDoctrine"]), shipyard());
    assert_valid(&validate(&state, build_fleet(sys_a(), "cruiser")));
}

/// `freighter` is named by no unlock entry, so any shipyard may build it.
#[test]
fn build_fleet_accepted_for_ungated_ship_spec() {
    let state = state_with_tech(BTreeMap::new(), shipyard());
    assert_valid(&validate(&state, build_fleet(sys_a(), "freighter")));
}

// ===== building gate on Build =====

/// `marketHub` is gated by `marketNetworks`.
#[test]
fn build_rejected_for_gated_building_without_tech() {
    let state = state_with_tech(BTreeMap::new(), Vec::new());
    let r = assert_rejected(
        &validate(&state, build(planet_a(), 0, BuildingType::MarketHub)),
        RejectionReason::TechPrereqMissing,
    );
    assert!(r.message.contains("marketNetworks"), "{}", r.message);
}

#[test]
fn build_accepted_for_gated_building_with_tech() {
    let state = state_with_tech(unlocked(&["marketNetworks"]), Vec::new());
    assert_valid(&validate(
        &state,
        build(planet_a(), 0, BuildingType::MarketHub),
    ));
}

/// `mine` is gated by no tech.
#[test]
fn build_accepted_for_ungated_building() {
    let state = state_with_tech(BTreeMap::new(), Vec::new());
    assert_valid(&validate(&state, build(planet_a(), 0, BuildingType::Mine)));
}
