//! Fidelity proof for the validator: replays the verdicts the original JVM
//! `ActionValidator` recorded over a broad matrix of (state, actor, balance
//! profile, lane network, action) and requires the same reason code, the same
//! message and the same treaty id for every case.
//!
//! The matrix is `tests/fixtures/validator_reference.tsv`, written by
//! `ValidatorReferenceDump.java` (see `regen_java_reference.sh`). States travel
//! as JSON and are checked against the JVM's canonical hash after loading, so a
//! case can only pass on a state identical to the one the JVM judged.
//!
//! # Rust-golden overrides
//!
//! The JVM file is never edited. Where a deliberate rule fix makes the Rust
//! validator answer differently, the new verdict lives in
//! `tests/fixtures/validator_reference.rust_golden.tsv`, keyed by the case's
//! ordinal in the JVM file (`CASE <n> V` / `CASE <n> R <code> <treaty>
//! <message>`), next to the profile hashes that changed (`PROFILE <key>
//! <hash>`). A case with no override must still match the JVM exactly, and an
//! override that merely repeats the JVM verdict is an error (stale).
//!
//! `BLESS=1 cargo test -p stellar-engine --test validation_reference` rewrites
//! the override file from the current validator and prints, per (action type,
//! JVM verdict, Rust verdict), how many cases moved — review that table: every
//! row must be explained by a fix listed in
//! `docs/game-design/11-rust-port-rule-fixes.md`.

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

/// The Rust-golden overrides of [`REFERENCE`] (see the module docs).
const GOLDEN_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/validator_reference.rust_golden.tsv"
);

const GOLDEN_HEADER: &str = "\
# Rust-golden overrides of validator_reference.tsv (which stays JVM-exact).
# Regenerate with: BLESS=1 cargo test -p stellar-engine --test validation_reference
# PROFILE <key> <canonical hash>          a profile whose hash changed since the JVM dump
# CASE <ordinal> V | R <code> <treaty|-> <message json>   a verdict a rule fix changed
";

fn blessing() -> bool {
    std::env::var_os("BLESS").is_some_and(|v| !v.is_empty() && v != "0")
}

fn verdict_fields(verdict: &Verdict) -> String {
    match verdict {
        None => "V".to_owned(),
        Some((code, treaty, message)) => format!(
            "R\t{code}\t{}\t{}",
            treaty.as_deref().unwrap_or("-"),
            serde_json::to_string(message).unwrap()
        ),
    }
}

/// The override file: changed profile hashes and changed verdicts by ordinal.
#[derive(Default)]
struct Golden {
    profiles: BTreeMap<String, String>,
    cases: BTreeMap<usize, Verdict>,
}

fn read_golden() -> Golden {
    let mut golden = Golden::default();
    let Ok(text) = std::fs::read_to_string(GOLDEN_PATH) else {
        return golden;
    };
    for line in text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[..] {
            ["PROFILE", key, hash] => {
                golden.profiles.insert(key.to_owned(), hash.to_owned());
            }
            ["CASE", ordinal, ..] => {
                golden
                    .cases
                    .insert(ordinal.parse().unwrap(), recorded_verdict(&fields[2..]));
            }
            _ => panic!("unrecognised golden line: {line}"),
        }
    }
    golden
}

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

    let bless = blessing();
    let golden = if bless {
        Golden::default()
    } else {
        read_golden()
    };
    let mut blessed = Golden::default();
    // (action type, JVM verdict code, Rust verdict code) -> cases moved.
    let mut moved: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    let code_of = |v: &Verdict| v.as_ref().map_or("VALID".to_owned(), |(c, _, _)| c.clone());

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
                let actual = sha256_hex(&built);
                if bless {
                    if actual != hash {
                        blessed.profiles.insert(key.to_owned(), actual);
                    }
                } else if let Some(golden_hash) = golden.profiles.get(key) {
                    assert_ne!(golden_hash, hash, "stale golden profile hash for {key}");
                    assert_eq!(
                        &actual, golden_hash,
                        "profile {key} differs from the golden"
                    );
                } else {
                    assert_eq!(actual, hash, "profile {key} differs from the JVM's");
                }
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
                let jvm = recorded_verdict(&fields[6..]);
                let expected = match golden.cases.get(&cases) {
                    Some(overridden) => {
                        assert_ne!(overridden, &jvm, "stale golden override for case {cases}");
                        overridden.clone()
                    }
                    None => jvm.clone(),
                };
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
                if actual != jvm {
                    *moved
                        .entry((
                            action_v.type_name().to_owned(),
                            code_of(&jvm),
                            code_of(&actual),
                        ))
                        .or_default() += 1;
                    blessed.cases.insert(cases, actual.clone());
                }
                if !bless && actual != expected {
                    mismatches.push(format!(
                        "{state}/{actor}/{profile}/{net}/{action} {}\n  jvm:  {expected:?}\n  rust: {actual:?}",
                        serde_json::to_string(action_v).unwrap()
                    ));
                }
            }
            _ => panic!("unrecognised reference line: {line}"),
        }
    }

    if bless {
        let mut out = String::from(GOLDEN_HEADER);
        for (key, hash) in &blessed.profiles {
            out.push_str(&format!("PROFILE\t{key}\t{hash}\n"));
        }
        for (ordinal, verdict) in &blessed.cases {
            out.push_str(&format!("CASE\t{ordinal}\t{}\n", verdict_fields(verdict)));
        }
        std::fs::write(GOLDEN_PATH, out).unwrap();
        println!(
            "blessed {GOLDEN_PATH}: {} of {cases} verdicts are Rust-golden, {} JVM-exact",
            blessed.cases.len(),
            cases - blessed.cases.len()
        );
        for ((action, from, to), n) in &moved {
            println!("  {n:>5}  {action}: {from} -> {to}");
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {cases} cases differ from the reference (JVM + Rust-golden overrides); \
         first ones:\n{}",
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
    // The matrix was recorded from the JVM engine, so it cannot reach what
    // that engine never had: `PlaceOrder` did not exist, and no recorded state
    // meets today's route rules (a lane, an owned end, a free slot, the setup
    // cost), so no recorded `EstablishRoute` is valid any more. Both are
    // covered, accepted and rejected, in `tests/resolve_mechanics.rs` and
    // `tests/validation_action_validator.rs`.
    let beyond_the_matrix =
        |known: &str, valid: bool| known == "PlaceOrder" || (known == "EstablishRoute" && valid);
    for known in Action::KNOWN_TYPES {
        for valid in [true, false] {
            if beyond_the_matrix(known, valid) {
                continue;
            }
            assert!(
                outcomes.contains(&(known.to_owned(), valid)),
                "matrix has no {known} case with valid={valid}"
            );
        }
    }
    // ... and every reason the validator can produce.
    for reason in RejectionReason::ALL {
        assert!(reasons.contains(reason.name()), "coverage of {reason}");
    }
}
