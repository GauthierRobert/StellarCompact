//! Parity with the original JVM orchestrator, tick by tick, over the recorded
//! reference matches (see `fixtures/regen_java_reference.sh`).

mod common;

use std::sync::Arc;

use serde_json::Value;

use stellar_engine::hash::sha256_hex;
use stellar_engine::resolve::SubmittedAction;
use stellar_engine::state::GameStatus;
use stellar_engine::validation::validator::validate;
use stellar_orchestrator::matches::{HeadlessMatchRunner, MatchRecord, MatchReplay, Outcome};
use stellar_orchestrator::sovereign::Sovereign;
use stellar_orchestrator::tick::{
    ScriptedSeat, SeatHandle, TickContext, TickOrchestrator, TickProperties,
};
use stellar_orchestrator::view::{WorldView, WorldViewBuilder};

use common::reference::{Reference, SCENARIOS};

/// Fog builder, bots (decisions and plan memory) and validator, each fed the
/// JVM-recorded pre-tick state: proves they are faithful independently of the
/// Rust resolver.
#[test]
fn views_decisions_and_validated_batches_match_the_jvm_on_every_tick() {
    let mut checked_ticks = 0usize;
    let mut checked_views = 0usize;
    for name in SCENARIOS {
        let reference = Reference::load(name);
        let profile = reference.profile();
        let network = reference.network();
        let adjacency = reference.adjacency();
        let mut bots = reference.bots();
        bots.sort_by(|a, b| a.faction_id().cmp(b.faction_id()));

        assert_eq!(reference.ticks.len(), reference.end.tick_count, "{name}");
        assert_eq!(reference.ticks[0].state, reference.header.initial_state);

        for line in &reference.ticks {
            let at = format!("{name} tick {}", line.tick);
            assert_eq!(line.state.tick, line.tick, "{at}");
            assert_eq!(line.seats.len(), bots.len(), "{at}");

            let mut batch = Vec::new();
            for (bot, seat) in bots.iter_mut().zip(&line.seats) {
                let actor = bot.faction_id().clone();
                assert_eq!(actor, seat.faction, "{at}: seat order");

                let view = WorldViewBuilder::build(&line.state, &adjacency, &actor, &[])
                    .expect("seated faction exists");
                assert_eq!(
                    serde_json::to_value(&view).unwrap(),
                    seat.view,
                    "{at}: {actor} view JSON"
                );
                let parsed: WorldView = serde_json::from_value(seat.view.clone()).unwrap();
                assert_eq!(parsed, view, "{at}: {actor} view round-trip");
                checked_views += 1;

                let response = bot.decide(&view);
                assert_eq!(
                    serde_json::to_value(&response).unwrap(),
                    seat.response,
                    "{at}: {actor} response"
                );
                let plan = seat
                    .plan
                    .as_ref()
                    .map_or(Value::Null, |p| serde_json::to_value(p).unwrap());
                assert_eq!(bot.snapshot(), plan, "{at}: {actor} plan memory");

                let mut order = 0u32;
                for action in response.actions {
                    if validate(&line.state, &actor, &action, &profile, &network).is_valid() {
                        batch.push(SubmittedAction::new(actor.clone(), action, order));
                        order += 1;
                    }
                }
            }
            assert_eq!(batch, line.batch, "{at}: validated batch");
            checked_ticks += 1;
        }
    }
    assert!(checked_ticks >= 1000, "only {checked_ticks} ticks checked");
    assert!(checked_views >= 2500, "only {checked_views} views checked");
}

/// The recorded states load losslessly: each pre-tick snapshot is the previous
/// tick's resolved state advanced by one, so it must hash to the JVM's witness.
#[test]
fn recorded_states_hash_to_the_jvm_witnesses() {
    for name in SCENARIOS {
        let reference = Reference::load(name);
        for pair in reference.ticks.windows(2) {
            let (previous, next) = (&pair[0], &pair[1]);
            let resolved = next.state.clone().with_tick(previous.tick);
            assert_eq!(
                sha256_hex(&resolved),
                previous.state_hash,
                "{name} tick {}",
                previous.tick
            );
        }
        assert_eq!(
            sha256_hex(&reference.end.final_state),
            reference.end.final_state_hash,
            "{name} final state"
        );
        if reference.end.outcome == "VICTORY" {
            assert_eq!(reference.end.final_state.status, GameStatus::Concluded);
            assert_eq!(
                Some(&reference.end.final_state_hash),
                reference.ticks.last().map(|t| &t.state_hash)
            );
        }
    }
}

/// A match can be resumed mid-game: bots rebuilt from scratch and handed the
/// snapshots of the originals decide exactly as the originals do.
#[test]
fn bots_restored_from_a_snapshot_continue_identically() {
    for name in ["frontier3_scripted", "frontier4_mixed"] {
        let reference = Reference::load(name);
        let adjacency = reference.adjacency();
        let mut bots = reference.bots();
        bots.sort_by(|a, b| a.faction_id().cmp(b.faction_id()));
        let resume_at = reference.ticks.len() / 3;

        for (index, line) in reference.ticks.iter().enumerate() {
            if index == resume_at {
                let snapshots: Vec<Value> = bots.iter().map(|b| b.snapshot()).collect();
                // Through text, as a persisted snapshot would travel.
                let stored = serde_json::to_string(&snapshots).unwrap();
                let loaded: Vec<Value> = serde_json::from_str(&stored).unwrap();
                let mut fresh = reference.bots();
                fresh.sort_by(|a, b| a.faction_id().cmp(b.faction_id()));
                for (bot, snapshot) in fresh.iter_mut().zip(&loaded) {
                    bot.restore(snapshot)
                        .expect("snapshot fits a bot of the same kind");
                }
                bots = fresh;
            }
            for (bot, seat) in bots.iter_mut().zip(&line.seats) {
                let view = WorldViewBuilder::build(&line.state, &adjacency, bot.faction_id(), &[])
                    .unwrap();
                let response = bot.decide(&view);
                assert_eq!(
                    serde_json::to_value(&response).unwrap(),
                    seat.response,
                    "{name} tick {} {}",
                    line.tick,
                    seat.faction
                );
            }
        }
    }
}

fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Victory => "VICTORY",
        Outcome::TickLimit => "TICK_LIMIT",
    }
}

/// The full-stack determinism proof: starting from the JVM's initial state,
/// Rust bots + fog + validator + resolver reproduce every per-tick batch, event
/// list and state hash of the JVM match, and end the same way.
#[test]
fn headless_matches_reproduce_the_jvm_hashes_end_to_end() {
    let mut ticks = 0usize;
    for name in SCENARIOS {
        let reference = Reference::load(name);
        let (profile, network, adjacency) = (
            reference.profile(),
            reference.network(),
            reference.adjacency(),
        );
        let mut bots = reference.bots();
        let record = HeadlessMatchRunner::run(
            reference.header.initial_state.clone(),
            &mut bots,
            &profile,
            &network,
            &adjacency,
            reference.header.max_ticks,
        )
        .expect("match runs");

        assert_eq!(record.tick_count(), reference.end.tick_count, "{name}");
        for (rust, jvm) in record.ticks.iter().zip(&reference.ticks) {
            let at = format!("{name} tick {}", jvm.tick);
            assert_eq!(rust.tick, jvm.tick, "{at}");
            assert_eq!(rust.actions, jvm.batch, "{at}: batch");
            assert_eq!(rust.state_hash, jvm.state_hash, "{at}: state hash");
            assert_eq!(
                serde_json::to_value(&rust.events).unwrap(),
                jvm.events,
                "{at}: events"
            );
            ticks += 1;
        }
        assert_eq!(
            outcome_name(record.outcome),
            reference.end.outcome,
            "{name}"
        );
        assert_eq!(record.final_state, reference.end.final_state, "{name}");
        assert_eq!(
            sha256_hex(&record.final_state),
            reference.end.final_state_hash,
            "{name}"
        );

        // The record survives JSON and replays to the same hashes without bots.
        let stored = serde_json::to_string(&record).unwrap();
        let loaded: MatchRecord = serde_json::from_str(&stored).unwrap();
        assert_eq!(loaded, record, "{name}: record round-trip");
        let replayed = HeadlessMatchRunner::replay(
            &loaded,
            reference.header.initial_state.clone(),
            &profile,
            &network,
        )
        .expect("replay reproduces the match");
        let jvm_hashes: Vec<&str> = reference
            .ticks
            .iter()
            .map(|t| t.state_hash.as_str())
            .collect();
        assert_eq!(replayed, jvm_hashes, "{name}: replay hashes");

        let replay = MatchReplay::build(
            &loaded,
            reference.header.initial_state.clone(),
            &profile,
            &network,
        )
        .expect("replay builds");
        let last = replay.frames().last().expect("frames");
        assert_eq!(last.state_hash, *jvm_hashes.last().unwrap(), "{name}");
    }
    assert!(ticks >= 1000, "only {ticks} ticks compared");
}

/// The async tick orchestrator (one task per seat, negotiation + action phases,
/// resolver on the blocking pool) drives the same matches to the same hashes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_tick_orchestrator_reproduces_the_jvm_hashes() {
    for (name, rounds) in [
        ("galaxy2_scripted_vs_aggressive", 1),
        ("frontier4_mixed", 1),
        ("frontier3_scripted", 0),
        ("galaxy3_scripted", 2),
        ("duel_aggressive", 1),
    ] {
        let reference = Reference::load(name);
        let profile = Arc::new(reference.profile());
        let network = Arc::new(reference.network());
        let adjacency = reference.adjacency();
        // Seats in reverse order: the batch order must not depend on it.
        let seats: Vec<SeatHandle> = reference
            .bots()
            .into_iter()
            .rev()
            .map(|bot| SeatHandle::new(ScriptedSeat::new(bot)))
            .collect();
        let orchestrator = TickOrchestrator::new(TickProperties {
            negotiation_rounds: rounds,
            ..TickProperties::default()
        });

        let mut state = reference.header.initial_state.clone();
        for jvm in &reference.ticks {
            let at = format!("{name} tick {}", jvm.tick);
            let ctx = TickContext::new(
                state,
                Arc::clone(&profile),
                Arc::clone(&network),
                adjacency.clone(),
            );
            let result = orchestrator.run_tick(&seats, ctx).await.expect("tick runs");
            assert_eq!(result.tick, jvm.tick, "{at}");
            assert!(result.holds.is_empty(), "{at}: {:?}", result.holds);
            assert_eq!(result.submitted, jvm.batch, "{at}: batch");
            assert_eq!(sha256_hex(&result.resolved_state), jvm.state_hash, "{at}");
            assert_eq!(
                serde_json::to_value(&result.events).unwrap(),
                jvm.events,
                "{at}"
            );
            state = result.resolved_state.with_tick(jvm.tick + 1);
        }
    }
}
