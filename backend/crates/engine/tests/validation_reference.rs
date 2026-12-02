//! Fidelity proof for the validator: replays the verdicts the original JVM
//! `ActionValidator` recorded over a broad matrix of (state, actor, balance
//! profile, lane network, action) and requires the same reason code, the same
//! message and the same treaty id for every case.
//!
//! The matrix is `tests/fixtures/validator_reference.tsv`, written by
//! `ValidatorReferenceDump.java` (see `regen_java_reference.sh`). States travel
//! as JSON and are checked against the JVM's canonical hash after loading, so a
//! case can only pass on a state identical to the one the JVM judged.

use std::collections::{BTreeMap, BTreeSet};

use stellar_engine::action::Action;
use stellar_engine::config::{BalanceProfile, Construction, Tech};
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::state::{FactionId, GameState, ResourceBundle, SystemId};
use stellar_engine::testkit::{table, validation as fixtures};
use stellar_engine::validation::validator::{validate, validate_without_network};
use stellar_engine::validation::{RejectionReason, ValidationResult};

const REFERENCE: &str = include_str!("fixtures/validator_reference.tsv");

/// The recorded matrix size; a regenerated file must be reviewed, not just pass.
const CASES: usize = 18_095;

/// The dump's `gate` profile: the fixture profile with a real tech tree and
/// multi-resource build costs.
fn gate_profile() -> BalanceProfile {
    let list = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let mut profile = fixtures::profile();
    profile.construction = Construction::new(
        table([("mine", 3)]),
        table([
            ("mine", ResourceBundle::new(0.0, 50.0, 0.0, 0.0, 0.0)),
            (
                "solarArray",
                ResourceBundle::new(10.5, 20.0, 0.001, 1.0e7, 3.0),
            ),
            ("farm", ResourceBundle::new(1.0, 1.0, 1.0, 1.0, 1.0)),
            ("researchLab", ResourceBundle::ZERO),
            ("monument", ResourceBundle::new(0.0, 0.0, 0.0, 0.0, 1000.5)),
        ]),
        table([("toxic", "arid".to_owned())]),
    );
    profile.tech = Tech::new(
        table([
            ("warpDrive", 100.0),
            ("hyper", 2500.5),
            ("cheap", 0.0),
            ("tiny", 1.0e-4),
            ("huge", 1.5e26),
            ("multi", 1.0),
            ("selfloop", 7.0),
        ]),
        table([("warpDrive", 5)]),
        table([("warpDrive", 1.5)]),
        table([
            ("hyper", list(&["warpDrive", "cheap"])),
            ("orphan", list(&["warpDrive"])),
            ("cheap", list(&[])),
            ("selfloop", list(&["selfloop"])),
            ("multi", list(&["tiny", "warpDrive", "cheap"])),
        ]),
        table([
            ("warpDrive", list(&["mine", "cruiser"])),
            ("hyper", list(&["shipyard", "farm", "scout"])),
            ("cheap", list(&[])),
        ]),
    );
    profile
}

fn profile(key: &str) -> BalanceProfile {
    match key {
        "fix" => fixtures::profile(),
        "small" => BalanceProfile::small_default(),
        "gate" => gate_profile(),
        other => panic!("unknown profile key {other}"),
    }
}

/// `a|b|ticks,...` (or `-` for no lanes), in insertion order.
fn network(spec: &str) -> LaneNetwork {
    let mut builder = LaneNetwork::builder();
    if spec != "-" {
        for lane in spec.split(',') {
            let parts: Vec<&str> = lane.split('|').collect();
            let [a, b, ticks] = parts[..] else {
                panic!("bad lane {lane}");
            };
            builder = builder
                .add_lane(SystemId::new(a), SystemId::new(b), ticks.parse().unwrap())
                .unwrap();
        }
    }
    builder.build()
}

/// A recorded verdict: `None` is valid, otherwise (code, treaty id, message).
type Verdict = Option<(String, Option<String>, String)>;

fn verdict_of(result: &ValidationResult) -> Verdict {
    result.rejection().map(|r| {
        (
            r.code.name().to_owned(),
            r.treaty_id.as_ref().map(ToString::to_string),
            r.message.clone(),
        )
    })
}

fn recorded_verdict(fields: &[&str]) -> Verdict {
    match fields {
        ["V"] => None,
        ["R", code, treaty, message] => Some((
            (*code).to_owned(),
            (*treaty != "-").then(|| (*treaty).to_owned()),
            serde_json::from_str(message).unwrap(),
        )),
        other => panic!("bad verdict {other:?}"),
    }
}

#[test]
fn every_recorded_verdict_is_reproduced() {
    let mut profiles: BTreeMap<&str, BalanceProfile> = BTreeMap::new();
    let mut networks: BTreeMap<&str, LaneNetwork> = BTreeMap::new();
    let mut states: BTreeMap<&str, GameState> = BTreeMap::new();
    let mut actions: BTreeMap<&str, Action> = BTreeMap::new();

    let mut cases = 0_usize;
    let mut mismatches: Vec<String> = Vec::new();
    // Coverage of the matrix itself: (action type, valid?) and reason codes.
    let mut outcomes: BTreeSet<(String, bool)> = BTreeSet::new();
    let mut reasons: BTreeSet<String> = BTreeSet::new();
    let mut entry_points: BTreeSet<bool> = BTreeSet::new();

    for line in REFERENCE.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[..] {
            ["PROFILE", key, hash] => {
                let built = profile(key);
                assert_eq!(
                    sha256_hex(&built),
                    hash,
                    "profile {key} differs from the JVM's"
                );
                profiles.insert(key, built);
            }
            ["NET", key, spec] => {
                networks.insert(key, network(spec));
            }
            ["STATE", key, hash, json] => {
                let state: GameState = serde_json::from_str(json)
                    .unwrap_or_else(|e| panic!("state {key} does not load: {e}"));
                assert_eq!(
                    sha256_hex(&state),
                    hash,
                    "state {key} differs from the JVM's"
                );
                states.insert(key, state);
            }
            ["ACTION", id, json] => {
                let action: Action = serde_json::from_str(json)
                    .unwrap_or_else(|e| panic!("action {id} does not load: {e}"));
                actions.insert(id, action);
            }
            ["CASE", state, actor, profile, net, action, ..] => {
                cases += 1;
                let expected = recorded_verdict(&fields[6..]);
                let (state_v, profile_v, action_v) =
                    (&states[state], &profiles[profile], &actions[action]);
                let actor_id = FactionId::new(actor);
                // `none` is the entry point that takes no network.
                let result = if net == "none" {
                    validate_without_network(state_v, &actor_id, action_v, profile_v)
                } else {
                    validate(state_v, &actor_id, action_v, profile_v, &networks[net])
                };
                entry_points.insert(net == "none");
                let actual = verdict_of(&result);
                outcomes.insert((action_v.type_name().to_owned(), actual.is_none()));
                if let Some((code, _, _)) = &actual {
                    reasons.insert(code.clone());
                }
                if actual != expected {
                    mismatches.push(format!(
                        "{state}/{actor}/{profile}/{net}/{action} {}\n  jvm:  {expected:?}\n  rust: {actual:?}",
                        serde_json::to_string(action_v).unwrap()
                    ));
                }
            }
            _ => panic!("unrecognised reference line: {line}"),
        }
    }

    assert!(
        mismatches.is_empty(),
        "{} of {cases} cases differ from the JVM; first ones:\n{}",
        mismatches.len(),
        mismatches
            .iter()
            .take(25)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert_eq!(cases, CASES, "the reference matrix changed size");
    assert_eq!(entry_points.len(), 2, "both entry points must be exercised");

    // The matrix must reach every known action type both ways (Hold is never
    // rejected for a known actor, but is for an unknown one) ...
    for known in Action::KNOWN_TYPES {
        for valid in [true, false] {
            assert!(
                outcomes.contains(&(known.to_owned(), valid)),
                "matrix has no {known} case with valid={valid}"
            );
        }
    }
    // ... and every reason the validator can produce.
    let unused = [RejectionReason::NotAtPeace];
    for reason in RejectionReason::ALL {
        assert_eq!(
            reasons.contains(reason.name()),
            !unused.contains(reason),
            "coverage of {reason}"
        );
    }
}
