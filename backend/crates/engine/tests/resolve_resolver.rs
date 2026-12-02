//! The resolver's skeleton: purity, input-order insensitivity, and the two
//! state-changing actions that need no other machinery.

use stellar_engine::action::{Action, EspionageOperation};
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SubmittedAction};
use stellar_engine::state::{GameState, SystemId};
use stellar_engine::testkit::resolve::{alpha, base_state, beta, gamma, profile, sys_a};

fn resolve(state: GameState, batch: &[SubmittedAction]) -> GameState {
    let seed = state.game_seed;
    Resolver::resolve(state, batch, &profile(), seed, &LaneNetwork::default())
}

fn scout(target: stellar_engine::state::FactionId) -> Action {
    Action::Espionage {
        target,
        operation_type: EspionageOperation::Scout,
    }
}

fn message() -> Action {
    Action::SendMessage {
        to: alpha(),
        text: "hi".to_owned(),
    }
}

fn sample_batch() -> Vec<SubmittedAction> {
    vec![
        SubmittedAction::new(alpha(), Action::DeclareWar { target: beta() }, 0),
        SubmittedAction::new(
            beta(),
            Action::Explore {
                target_system: SystemId::new("sysA"),
            },
            0,
        ),
        SubmittedAction::new(gamma(), scout(alpha()), 0),
        SubmittedAction::new(alpha(), Action::Hold {}, 1),
        SubmittedAction::new(beta(), message(), 1),
    ]
}

#[test]
fn resolve_leaves_state_unchanged_for_actions_without_stateful_handlers() {
    let inert = vec![
        SubmittedAction::new(gamma(), scout(alpha()), 0),
        SubmittedAction::new(alpha(), Action::Hold {}, 1),
        SubmittedAction::new(beta(), message(), 1),
    ];
    let before = base_state();
    let after = resolve(before.clone(), &inert);
    assert_eq!(sha256_hex(&after), sha256_hex(&before));
}

#[test]
fn explore_records_reveal_on_actor_and_is_idempotent() {
    let before = base_state();
    let target = sys_a();
    assert!(
        !before.factions[&beta()].has_explored(&target),
        "not yet explored"
    );
    let batch = vec![SubmittedAction::new(
        beta(),
        Action::Explore {
            target_system: target.clone(),
        },
        0,
    )];
    let after = resolve(before, &batch);
    assert!(after.factions[&beta()].has_explored(&target));
    let again = resolve(after.clone(), &batch);
    assert_eq!(
        sha256_hex(&again),
        sha256_hex(&after),
        "a redundant reveal is idempotent"
    );
}

#[test]
fn declare_war_records_war_state() {
    let before = base_state();
    assert!(!before.at_war(&alpha(), &beta()), "no war before");
    let batch = vec![SubmittedAction::new(
        alpha(),
        Action::DeclareWar { target: beta() },
        0,
    )];
    let after = resolve(before, &batch);
    assert!(after.at_war(&alpha(), &beta()));
    assert!(after.at_war(&beta(), &alpha()), "war is symmetric");
}

#[test]
fn resolve_is_deterministic_across_runs() {
    let a = resolve(base_state(), &sample_batch());
    let b = resolve(base_state(), &sample_batch());
    assert_eq!(sha256_hex(&a), sha256_hex(&b));
    assert_eq!(a, b);
}

#[test]
fn resolve_is_insensitive_to_input_action_order() {
    let canonical = resolve(base_state(), &sample_batch());
    let mut shuffled = sample_batch();
    shuffled.reverse();
    let reordered = resolve(base_state(), &shuffled);
    assert_eq!(sha256_hex(&reordered), sha256_hex(&canonical));
}

#[test]
fn resolve_handles_empty_action_list() {
    let before = base_state();
    let after = resolve(before.clone(), &[]);
    assert_eq!(sha256_hex(&after), sha256_hex(&before));
}

#[test]
fn resolve_does_not_advance_the_tick() {
    let before = base_state();
    let tick = before.tick;
    let result = Resolver::resolve_result(
        before,
        &sample_batch(),
        &profile(),
        42,
        &LaneNetwork::default(),
    );
    assert_eq!(result.state.tick, tick);
}
