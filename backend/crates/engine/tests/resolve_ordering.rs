//! The canonical resolution order: step, then actor id, then submission order.

use stellar_engine::action::{Action, AttackTarget, EspionageOperation};
use stellar_engine::resolve::{ResolutionStep, SubmittedAction, resolution_order};
use stellar_engine::state::{
    FleetId, MarketOrderId, PlanetId, ResourceBundle, RouteId, SystemId, TreatyId,
};
use stellar_engine::testkit::resolve::{alpha, beta, gamma};

fn attack(fleet: &str) -> Action {
    Action::Attack {
        fleet: FleetId::new(fleet),
        target: AttackTarget::System {
            system: SystemId::new("s"),
        },
    }
}

fn explore() -> Action {
    Action::Explore {
        target_system: SystemId::new("s"),
    }
}

#[test]
fn step_mapping_follows_the_eleven_step_order() {
    let one = ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 0.0);
    let cases = [
        (
            Action::DeclareWar { target: beta() },
            ResolutionStep::DiplomaticState,
        ),
        (
            Action::BreakTreaty {
                treaty_id: TreatyId::new("t"),
            },
            ResolutionStep::DiplomaticState,
        ),
        (
            Action::Tribute {
                to: beta(),
                resources: one,
            },
            ResolutionStep::DiplomaticState,
        ),
        (
            Action::Espionage {
                target: beta(),
                operation_type: EspionageOperation::Scout,
            },
            ResolutionStep::Espionage,
        ),
        (
            Action::MoveFleet {
                fleet: FleetId::new("f"),
                path: vec![SystemId::new("s")],
                destination: SystemId::new("s"),
            },
            ResolutionStep::Movement,
        ),
        (attack("f"), ResolutionStep::Combat),
        (
            Action::Raid {
                fleet: FleetId::new("f"),
                route_id: RouteId::new("r"),
            },
            ResolutionStep::Interdiction,
        ),
        (explore(), ResolutionStep::Development),
        (
            Action::Colonize {
                planet: PlanetId::new("p"),
                via_fleet: FleetId::new("f"),
            },
            ResolutionStep::Colonisation,
        ),
        (
            Action::AcceptTrade {
                offer_id: MarketOrderId::new("o"),
            },
            ResolutionStep::Market,
        ),
    ];
    for (action, step) in cases {
        assert_eq!(ResolutionStep::of(&action), Some(step), "{action:?}");
    }
    assert_eq!(ResolutionStep::ALL.len(), 11);
    assert!(ResolutionStep::ALL.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(ResolutionStep::ALL[0].name(), "DIPLOMATIC_STATE");
    assert_eq!(ResolutionStep::ALL[10].to_string(), "EVENTS");
}

#[test]
fn soft_diplomacy_and_no_ops_map_to_no_step() {
    let none = [
        Action::SendMessage {
            to: beta(),
            text: "hi".to_owned(),
        },
        Action::Hold {},
        Action::Unknown {
            type_name: "Future".to_owned(),
        },
        Action::DemandTribute {
            from: beta(),
            resources: ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 0.0),
            or_else: None,
        },
    ];
    for action in none {
        assert_eq!(ResolutionStep::of(&action), None, "{action:?}");
    }
}

#[test]
fn orders_by_step_then_faction_then_submission() {
    let mut sorted = [
        SubmittedAction::new(beta(), attack("fb"), 1),
        SubmittedAction::new(alpha(), Action::DeclareWar { target: gamma() }, 0),
        SubmittedAction::new(alpha(), attack("fa"), 0),
        SubmittedAction::new(beta(), attack("fb2"), 0),
        SubmittedAction::new(alpha(), explore(), 9),
    ];
    sorted.sort_by(resolution_order);
    let keys: Vec<_> = sorted
        .iter()
        .map(|sa| {
            (
                sa.step().expect("step"),
                sa.actor.clone(),
                sa.submission_order,
            )
        })
        .collect();
    assert_eq!(
        keys,
        vec![
            (ResolutionStep::DiplomaticState, alpha(), 0),
            (ResolutionStep::Combat, alpha(), 0),
            (ResolutionStep::Combat, beta(), 0),
            (ResolutionStep::Combat, beta(), 1),
            (ResolutionStep::Development, alpha(), 9),
        ]
    );
}

fn sort_keys(input: &[SubmittedAction]) -> Vec<String> {
    let mut sorted = input.to_vec();
    sorted.sort_by(resolution_order);
    sorted
        .iter()
        .map(|sa| {
            format!(
                "{}:{}:{}",
                sa.step().expect("step"),
                sa.actor,
                sa.submission_order
            )
        })
        .collect()
}

#[test]
fn ordering_is_stable_under_arbitrary_input_shuffles() {
    let scout = Action::Espionage {
        target: alpha(),
        operation_type: EspionageOperation::Scout,
    };
    let batch = vec![
        SubmittedAction::new(alpha(), Action::DeclareWar { target: beta() }, 0),
        SubmittedAction::new(alpha(), explore(), 1),
        SubmittedAction::new(beta(), Action::DeclareWar { target: alpha() }, 0),
        SubmittedAction::new(gamma(), scout, 0),
        SubmittedAction::new(beta(), explore(), 2),
    ];
    let canonical = sort_keys(&batch);
    for rot in 0..batch.len() {
        let mut shuffled = batch.clone();
        shuffled.rotate_right(rot);
        assert_eq!(sort_keys(&shuffled), canonical, "rotation {rot}");
    }
    let mut reversed = batch;
    reversed.reverse();
    assert_eq!(sort_keys(&reversed), canonical);
}

#[test]
fn submitted_action_wire_form_is_camel_case() {
    let sa = SubmittedAction::new(alpha(), Action::DeclareWar { target: beta() }, 3);
    let json = serde_json::to_value(&sa).expect("serialise");
    assert_eq!(
        json,
        serde_json::json!({
            "actor": "alpha",
            "action": { "type": "DeclareWar", "target": "beta" },
            "submissionOrder": 3
        })
    );
    let back: SubmittedAction = serde_json::from_value(json).expect("deserialise");
    assert_eq!(back, sa);
}
