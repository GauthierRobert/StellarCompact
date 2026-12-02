//! Helpers shared by the validator test suites: terse action constructors and
//! verdict assertions.
#![allow(dead_code)]

use std::collections::BTreeMap;

use stellar_engine::action::{Action, AttackTarget, BlockadeTarget, EspionageOperation};
use stellar_engine::state::{
    BuildingType, FactionId, FleetId, MarketOrderId, PhysicalResource, PlanetId, ResourceBundle,
    RouteId, RouteKind, SystemId, TechId, TreatyId, TreatyType,
};
use stellar_engine::validation::{Rejection, RejectionReason, ValidationResult};

pub fn assert_valid(result: &ValidationResult) {
    assert!(result.is_valid(), "expected Valid but was {result:?}");
}

/// Asserts the reason code and that the message (fed back to the agent on its
/// single retry) is non-blank.
pub fn assert_rejected(result: &ValidationResult, code: RejectionReason) -> Rejection {
    let Some(rejection) = result.rejection() else {
        panic!("expected Rejected({code}) but was Valid");
    };
    assert_eq!(
        rejection.code, code,
        "wrong reason code; message={}",
        rejection.message
    );
    assert!(
        !rejection.message.trim().is_empty(),
        "rejection message must be non-blank"
    );
    rejection.clone()
}

pub fn energy(amount: f64) -> ResourceBundle {
    ResourceBundle::new(amount, 0.0, 0.0, 0.0, 0.0)
}

pub fn explore(target_system: SystemId) -> Action {
    Action::Explore { target_system }
}

pub fn colonize(planet: PlanetId, via_fleet: FleetId) -> Action {
    Action::Colonize { planet, via_fleet }
}

pub fn build(planet: PlanetId, slot: i32, building_type: BuildingType) -> Action {
    Action::Build {
        planet,
        slot,
        building_type,
    }
}

pub fn research(tech: &str) -> Action {
    Action::Research {
        tech_id: TechId::new(tech),
    }
}

pub fn terraform(planet: PlanetId) -> Action {
    Action::Terraform { planet }
}

pub fn build_fleet(system: SystemId, ship_spec: &str) -> Action {
    Action::BuildFleet {
        system,
        ship_spec: ship_spec.to_owned(),
    }
}

pub fn move_fleet(fleet: FleetId, path: Vec<SystemId>, destination: SystemId) -> Action {
    Action::MoveFleet {
        fleet,
        path,
        destination,
    }
}

/// A commercial minerals route of volume 5.
pub fn establish_route(system_a: SystemId, system_b: SystemId) -> Action {
    Action::EstablishRoute {
        system_a,
        system_b,
        kind: RouteKind::Commercial,
        resources: vec![PhysicalResource::Minerals],
        volume: 5.0,
    }
}

pub fn send_message(to: FactionId, text: &str) -> Action {
    Action::SendMessage {
        to,
        text: text.to_owned(),
    }
}

pub fn propose_trade(to: FactionId, give: ResourceBundle, receive: ResourceBundle) -> Action {
    Action::ProposeTrade {
        to,
        give,
        receive,
        expires_in: None,
    }
}

pub fn accept_trade(offer_id: MarketOrderId) -> Action {
    Action::AcceptTrade { offer_id }
}

pub fn decline_trade(offer_id: MarketOrderId) -> Action {
    Action::DeclineTrade { offer_id }
}

pub fn withdraw_trade(offer_id: MarketOrderId) -> Action {
    Action::WithdrawTrade { offer_id }
}

/// A trade-pact proposal with no terms.
pub fn propose_treaty(to: FactionId) -> Action {
    Action::ProposeTreaty {
        to,
        treaty_type: TreatyType::TradePact,
        terms: BTreeMap::new(),
        duration: None,
    }
}

pub fn accept_treaty(treaty_id: TreatyId) -> Action {
    Action::AcceptTreaty { treaty_id }
}

pub fn decline_treaty(treaty_id: TreatyId) -> Action {
    Action::DeclineTreaty { treaty_id }
}

pub fn break_treaty(treaty_id: TreatyId) -> Action {
    Action::BreakTreaty { treaty_id }
}

pub fn tribute(to: FactionId, resources: ResourceBundle) -> Action {
    Action::Tribute { to, resources }
}

pub fn demand_tribute(from: FactionId, resources: ResourceBundle) -> Action {
    Action::DemandTribute {
        from,
        resources,
        or_else: None,
    }
}

pub fn declare_war(target: FactionId) -> Action {
    Action::DeclareWar { target }
}

pub fn attack_system(fleet: FleetId, system: SystemId) -> Action {
    Action::Attack {
        fleet,
        target: AttackTarget::System { system },
    }
}

pub fn attack_fleet(fleet: FleetId, target: FleetId) -> Action {
    Action::Attack {
        fleet,
        target: AttackTarget::Fleet { fleet: target },
    }
}

pub fn blockade_route(fleet: FleetId, route: RouteId) -> Action {
    Action::Blockade {
        fleet,
        target: BlockadeTarget::Route { route },
    }
}

pub fn blockade_system(fleet: FleetId, system: SystemId) -> Action {
    Action::Blockade {
        fleet,
        target: BlockadeTarget::System { system },
    }
}

pub fn raid(fleet: FleetId, route_id: RouteId) -> Action {
    Action::Raid { fleet, route_id }
}

pub fn espionage(target: FactionId, operation_type: EspionageOperation) -> Action {
    Action::Espionage {
        target,
        operation_type,
    }
}
