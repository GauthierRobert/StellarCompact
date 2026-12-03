//! Headless matches, records and replay: ports of the Java
//! `HeadlessMatchRunnerTest`, `MatchReplayTest`, `AggressiveMatchTest` and
//! `ThreeAgentHourMatchTest`, plus the scenario-construction parity check.

mod common;

use std::collections::BTreeMap;

use stellar_engine::resolve::PublicEvent;
use stellar_engine::state::{FactionId, GameState, GameStatus};
use stellar_orchestrator::matches::{
    HeadlessMatchRunner, MatchError, MatchRecord, MatchReplay, Outcome, ReplayError,
};
use stellar_orchestrator::sovereign::{AggressiveScriptedSovereign, ScriptedSovereign, Sovereign};
use stellar_orchestrator::view::ViewError;

use common::fixtures::{alpha, beta, fid, gamma};
use common::reference::{Reference, RustGolden};
use common::scenarios::{self, Scenario, aggressor, victim, victim_home};

const GALAXY_SEED: i64 = 0x0005_7E11_A2C0_FFEE;
const TICK_LIMIT: usize = 12;

fn galaxy() -> Scenario {
    scenarios::galaxy_chain(GALAXY_SEED, 2, &[alpha(), beta()])
}

fn scripted(ids: &[FactionId]) -> Vec<Box<dyn Sovereign>> {
    ids.iter()
        .map(|id| Box::new(ScriptedSovereign::new(id.clone())) as Box<dyn Sovereign>)
        .collect()
}

fn run(scenario: &Scenario, mut bots: Vec<Box<dyn Sovereign>>, max_ticks: usize) -> MatchRecord {
    HeadlessMatchRunner::run(
        scenario.initial.clone(),
        &mut bots,
        &Scenario::profile(),
        &scenario.network,
        &scenario.adjacency,
        max_ticks,
    )
    .expect("match runs")
}

fn fresh_run() -> MatchRecord {
    run(&galaxy(), scripted(&[alpha(), beta()]), TICK_LIMIT)
}

fn hashes(record: &MatchRecord) -> Vec<&str> {
    record.per_tick_hashes().collect()
}

fn replay_hashes(record: &MatchRecord, scenario: &Scenario) -> Vec<String> {
    HeadlessMatchRunner::replay(
        record,
        scenario.initial.clone(),
        &Scenario::profile(),
        &scenario.network,
    )
    .expect("replay reproduces the run")
}

fn build_replay(record: &MatchRecord) -> Result<MatchReplay, ReplayError> {
    let scenario = galaxy();
    MatchReplay::build(
        record,
        scenario.initial,
        &Scenario::profile(),
        &scenario.network,
    )
}

// ------------------------------------------ scenario construction vs the JVM

/// The Rust galaxy generator, lane generator, promotion service and scenario
/// builders produce exactly the worlds the JVM built for the reference dumps.
#[test]
fn rust_built_scenarios_equal_the_jvm_built_ones() {
    let seats = |names: &[&str]| names.iter().map(|n| fid(n)).collect::<Vec<_>>();
    let cases: Vec<(&str, Scenario)> = vec![
        ("galaxy2_scripted", galaxy()),
        (
            "galaxy2_scripted_vs_aggressive",
            scenarios::galaxy_chain(0x0DD_BA11_C0DE, 2, &seats(&["alpha", "beta"])),
        ),
        (
            "galaxy3_scripted",
            scenarios::galaxy_chain(
                0x0003_A9E2_7C0F_FEE3,
                4,
                &seats(&["alpha", "beta", "gamma"]),
            ),
        ),
        (
            "frontier3_scripted",
            scenarios::frontier(0x5_EEDF_00D5, 4, &seats(&["alpha", "beta", "gamma"])),
        ),
        (
            "frontier4_mixed",
            scenarios::frontier(
                0x7A11_E57F_0CA1,
                5,
                &seats(&["alpha", "beta", "delta", "gamma"]),
            ),
        ),
        (
            "frontier3_mixed",
            scenarios::frontier(0x1234_ABCD_9876, 4, &seats(&["alpha", "beta", "gamma"])),
        ),
        ("duel_aggressive", scenarios::duel(0x000C_0FFE_EBA7_71E5)),
    ];
    for (name, scenario) in cases {
        let reference = Reference::load(name);
        assert_eq!(
            scenario.initial, reference.header.initial_state,
            "{name}: initial state"
        );
        assert_eq!(scenario.lane_calls, reference.header.lanes, "{name}: lanes");
        assert_eq!(
            scenario.adjacency_map, reference.header.adjacency,
            "{name}: adjacency"
        );
    }
}

// -------------------------------------------------- HeadlessMatchRunnerTest

#[test]
fn a_small_galaxy_runs_headlessly_to_a_victory_or_tick_limit() {
    let record = fresh_run();
    assert_eq!(
        record.outcome,
        Outcome::TickLimit,
        "a peaceful match runs out the budget"
    );
    assert_eq!(record.tick_count(), TICK_LIMIT);
    assert_eq!(record.game_seed, GALAXY_SEED);
    assert_eq!(record.profile_name, "small-default");
    assert_eq!(record.final_state.tick, TICK_LIMIT as i64);
    assert!(hashes(&record).iter().all(|h| h.len() == 64));
}

#[test]
fn the_bots_genuinely_act_so_the_run_is_not_a_degenerate_all_hold_match() {
    let record = fresh_run();
    assert!(record.action_log().any(|batch| !batch.is_empty()));
}

#[test]
fn replaying_the_recorded_log_reproduces_every_tick_hash_exactly() {
    let record = fresh_run();
    assert_eq!(replay_hashes(&record, &galaxy()), hashes(&record));
}

#[test]
fn two_independent_live_runs_produce_identical_logs_and_hashes() {
    let (a, b) = (fresh_run(), fresh_run());
    assert_eq!(a, b);
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
}

#[test]
fn a_third_run_and_its_replay_all_agree() {
    let (a, b, c) = (fresh_run(), fresh_run(), fresh_run());
    assert_eq!(hashes(&a), hashes(&b));
    assert_eq!(hashes(&b), hashes(&c));
    assert_eq!(replay_hashes(&c, &galaxy()), hashes(&c));
}

#[test]
fn a_different_seed_diverges_the_run_proving_the_hash_is_seed_sensitive() {
    let base = fresh_run();
    let mut scenario = galaxy();
    scenario.initial.game_seed ^= 0x9E37_79B9_7F4A_7C15_u64 as i64;
    let flipped = run(&scenario, scripted(&[alpha(), beta()]), TICK_LIMIT);
    assert_ne!(hashes(&base), hashes(&flipped));
}

#[test]
fn seat_order_does_not_change_the_match() {
    let reversed = run(&galaxy(), scripted(&[beta(), alpha()]), TICK_LIMIT);
    assert_eq!(reversed, fresh_run());
}

#[test]
fn a_match_can_be_continued_from_its_final_state_with_the_same_bots() {
    let scenario = galaxy();
    let whole = fresh_run();

    let mut bots = scripted(&[alpha(), beta()]);
    let profile = Scenario::profile();
    let go = |state: GameState, bots: &mut Vec<Box<dyn Sovereign>>, ticks| {
        HeadlessMatchRunner::run(
            state,
            bots,
            &profile,
            &scenario.network,
            &scenario.adjacency,
            ticks,
        )
        .unwrap()
    };
    let first = go(scenario.initial.clone(), &mut bots, 5);
    let second = go(first.final_state.clone(), &mut bots, TICK_LIMIT - 5);
    let stitched: Vec<&str> = first
        .per_tick_hashes()
        .chain(second.per_tick_hashes())
        .collect();
    assert_eq!(stitched, hashes(&whole));
    assert_eq!(second.final_state, whole.final_state);
}

#[test]
fn bad_seatings_are_typed_errors() {
    let scenario = galaxy();
    let go = |mut bots: Vec<Box<dyn Sovereign>>, ticks| {
        HeadlessMatchRunner::run(
            scenario.initial.clone(),
            &mut bots,
            &Scenario::profile(),
            &scenario.network,
            &scenario.adjacency,
            ticks,
        )
    };
    assert_eq!(go(Vec::new(), 3), Err(MatchError::NoSovereigns));
    assert_eq!(go(scripted(&[alpha()]), 0), Err(MatchError::NoTickBudget));
    assert_eq!(
        go(scripted(&[alpha(), beta(), alpha()]), 3),
        Err(MatchError::DuplicateSeat(alpha()))
    );
    assert_eq!(
        go(scripted(&[alpha(), fid("ghost")]), 3),
        Err(MatchError::View(ViewError::UnknownFaction(fid("ghost"))))
    );
}

#[test]
fn the_record_wire_shape_is_stable() {
    let record = fresh_run();
    let value = serde_json::to_value(&record).unwrap();
    let keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        ["finalState", "gameSeed", "outcome", "profileName", "ticks"]
    );
    assert_eq!(value["outcome"], "TICK_LIMIT");
    let tick: Vec<&str> = value["ticks"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(tick, ["actions", "events", "stateHash", "tick"]);
    let back: MatchRecord = serde_json::from_value(value).unwrap();
    assert_eq!(back, record);
}

// ----------------------------------------------------------- MatchReplayTest

#[test]
fn replay_timeline_reproduces_every_recorded_tick_hash_exactly() {
    let record = fresh_run();
    let replay = build_replay(&record).unwrap();
    assert_eq!(replay.tick_count(), record.tick_count());
    assert_eq!(replay.game_seed(), record.game_seed);
    for (rec, frame) in record.ticks.iter().zip(replay.frames()) {
        assert_eq!(frame.tick, rec.tick);
        assert_eq!(frame.state_hash, rec.state_hash, "tick {}", rec.tick);
        assert_eq!(frame.events, rec.events, "tick {}", rec.tick);
        assert_eq!(
            frame.state.tick, rec.tick,
            "a frame is the post-resolution snapshot"
        );
    }
}

#[test]
fn seeking_to_a_tick_yields_exactly_that_ticks_state_and_events() {
    let replay = build_replay(&fresh_run()).unwrap();
    for expected in replay.frames() {
        let got = replay.seek(expected.tick).unwrap();
        assert_eq!(got, expected);
        assert!(
            std::ptr::eq(got, expected),
            "seek returns the cached frame, no re-resolution"
        );
    }
}

#[test]
fn seek_is_order_independent_forward_equals_backward() {
    let replay = build_replay(&fresh_run()).unwrap();
    let (first, last) = (replay.first_tick().unwrap(), replay.last_tick().unwrap());
    let forward: Vec<&str> = (first..=last)
        .map(|t| replay.seek(t).unwrap().state_hash.as_str())
        .collect();
    let mut backward: Vec<&str> = (first..=last)
        .rev()
        .map(|t| replay.seek(t).unwrap().state_hash.as_str())
        .collect();
    backward.reverse();
    assert_eq!(forward, backward);
}

#[test]
fn seek_out_of_range_clamps_to_the_nearest_end() {
    let replay = build_replay(&fresh_run()).unwrap();
    let (first, last) = (replay.first_tick().unwrap(), replay.last_tick().unwrap());
    assert_eq!(replay.seek(first - 100).unwrap().tick, first);
    assert_eq!(replay.seek(last + 100).unwrap().tick, last);
    assert_eq!(replay.seek(i64::MIN).unwrap().tick, first);
    assert_eq!(replay.seek(i64::MAX).unwrap().tick, last);
}

#[test]
fn two_independent_replay_builds_are_identical() {
    let record = fresh_run();
    assert_eq!(
        build_replay(&record).unwrap(),
        build_replay(&record).unwrap()
    );
}

#[test]
fn build_fails_loudly_when_the_recorded_witness_is_corrupted() {
    let mut bad = fresh_run();
    let honest = bad.ticks[3].state_hash.clone();
    bad.ticks[3].state_hash = "deadbeef".repeat(8);
    let expected = ReplayError::Diverged {
        tick: 3,
        recorded: "deadbeef".repeat(8),
        replayed: honest,
    };
    assert_eq!(build_replay(&bad), Err(expected.clone()));
    assert!(expected.to_string().contains("diverged at tick 3"));
    let scenario = galaxy();
    assert_eq!(
        HeadlessMatchRunner::replay(
            &bad,
            scenario.initial,
            &Scenario::profile(),
            &scenario.network
        ),
        Err(expected)
    );
}

#[test]
fn a_tampered_action_log_is_caught_at_the_tick_it_diverges() {
    let mut bad = fresh_run();
    let acting = bad
        .ticks
        .iter()
        .position(|t| !t.actions.is_empty())
        .expect("some tick has actions");
    bad.ticks[acting].actions.clear();
    let err = build_replay(&bad).unwrap_err();
    let ReplayError::Diverged { tick, .. } = err;
    assert_eq!(tick, bad.ticks[acting].tick);
}

#[test]
fn an_empty_record_replays_to_an_empty_timeline() {
    let mut record = fresh_run();
    record.ticks.clear();
    let replay = build_replay(&record).unwrap();
    assert_eq!(replay.tick_count(), 0);
    assert_eq!(replay.first_tick(), None);
    assert_eq!(replay.last_tick(), None);
    assert!(replay.seek(0).is_none());
}

// ------------------------------------------------------- AggressiveMatchTest

const DUEL_SEED: i64 = 0x000C_0FFE_EBA7_71E5;
/// Room for the aggressor to research its doctrine, raise a fleet that
/// outguns the victim's militia, and take its systems.
const DUEL_TICKS: usize = 200;

fn duel_bots() -> Vec<Box<dyn Sovereign>> {
    vec![
        Box::new(AggressiveScriptedSovereign::new(aggressor())),
        Box::new(ScriptedSovereign::new(victim())),
    ]
}

fn event_counts(record: &MatchRecord) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for event in record.event_log() {
        *counts.entry(event.event_type()).or_default() += 1;
    }
    counts
}

#[test]
fn aggressor_drives_war_battle_capture_and_a_victory_outcome() {
    // The scenario is two home systems and nothing else, so the victim is
    // on its last system from the first tick. The capture is exercised
    // without the last-stand militia bonus (`combat.lastStandMilitiaMod`);
    // with the shipped value the home holds, see the test below.
    let scenario = scenarios::duel(DUEL_SEED);
    let mut open_field = Scenario::profile();
    open_field.combat.last_stand_militia_mod = 1.0;
    let record = HeadlessMatchRunner::run(
        scenario.initial.clone(),
        &mut duel_bots(),
        &open_field,
        &scenario.network,
        &scenario.adjacency,
        DUEL_TICKS,
    )
    .expect("match runs");
    let events = event_counts(&record);
    for kind in [
        "WarDeclared",
        "BattleResolved",
        "SystemCaptured",
        "FactionEliminated",
        "VictoryAchieved",
    ] {
        assert!(
            events.get(kind).copied().unwrap_or(0) >= 1,
            "{kind} missing: {events:?}"
        );
    }
    assert_eq!(record.outcome, Outcome::Victory);
    assert_eq!(record.final_state.status, GameStatus::Concluded);
    assert!(
        record.tick_count() < DUEL_TICKS,
        "a victory ends the match early"
    );
    assert_eq!(
        record.final_state.tick,
        record.ticks.last().unwrap().tick,
        "a concluded match is not advanced past its final tick"
    );
    assert_eq!(
        record.final_state.systems[&victim_home()].owner,
        Some(aggressor())
    );
    let war = record
        .event_log()
        .find_map(|e| match e {
            PublicEvent::WarDeclared {
                declarer, target, ..
            } => Some((declarer, target)),
            _ => None,
        })
        .unwrap();
    assert_eq!(war, (&aggressor(), &victim()));
}

/// With the shipped last-stand bonus a faction's last system is not taken
/// by the force that takes a colony: the duel of two lone homes is not
/// settled by conquest within the same budget.
#[test]
fn a_last_system_holds_against_the_force_that_takes_a_colony() {
    assert!(Scenario::profile().combat.last_stand_militia_mod > 1.0);
    let record = run(&scenarios::duel(DUEL_SEED), duel_bots(), DUEL_TICKS);
    let events = event_counts(&record);
    assert!(events.get("WarDeclared").copied().unwrap_or(0) >= 1);
    assert_eq!(events.get("SystemCaptured"), None, "{events:?}");
    assert_eq!(
        record.final_state.systems[&victim_home()].owner,
        Some(victim())
    );
}

#[test]
fn the_combat_match_is_fully_deterministic_via_replay() {
    let scenario = scenarios::duel(DUEL_SEED);
    let record = run(&scenario, duel_bots(), DUEL_TICKS);
    assert_eq!(replay_hashes(&record, &scenario), hashes(&record));
    assert_eq!(run(&scenario, duel_bots(), DUEL_TICKS), record);
}

// --------------------------------------------------- ThreeAgentHourMatchTest

/// One game hour (720 ticks at 5 s) of three scripted bots, replayed.
#[test]
fn a_one_hour_three_agent_match_replays_exactly() {
    let seats = [alpha(), beta(), gamma()];
    let scenario = scenarios::galaxy_chain(0x0003_A9E2_7C0F_FEE3, 4, &seats);
    let record = run(&scenario, scripted(&seats), 720);
    assert_eq!(replay_hashes(&record, &scenario), hashes(&record));
    assert!(record.tick_count() > 200 && record.tick_count() <= 720);
    assert!(
        record
            .action_log()
            .filter(|batch| !batch.is_empty())
            .count()
            > 0
    );

    // Its first ticks are the pinned match of the reference scenario
    // `galaxy3_scripted` (same seed, same seats).
    let golden = RustGolden::load("galaxy3_scripted");
    assert!(!golden.ticks.is_empty());
    for (rust, pinned) in record.ticks.iter().zip(&golden.ticks) {
        assert_eq!(rust.state_hash, pinned.state_hash, "tick {}", pinned.tick);
    }
}
