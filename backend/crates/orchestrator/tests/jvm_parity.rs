//! The recorded JVM reference matches (see `fixtures/README.md`).
//!
//! What is still compared with the JVM byte for byte: the fog-filtered view of
//! every recorded pre-tick state, and the canonical hash of every recorded
//! state. What is not: decisions and resolution. The bots, the validator and
//! the resolver have deliberately changed since the Java engine
//! (`docs/game-design/11-rust-port-rule-fixes.md`), so the matches that the
//! recorded *inputs* — initial state, lanes, seats, tick budget — produce now
//! are pinned in Rust-golden sidecars (`fixtures/<name>.rust_golden.txt`).
//! `BLESS=1 cargo test -p stellar-orchestrator --test jvm_parity` rewrites them
//! and prints, per fixture, how far the JVM recording is still reproduced.

mod common;

use std::sync::Arc;

use serde_json::Value;

use stellar_engine::hash::sha256_hex;
use stellar_engine::state::GameStatus;
use stellar_orchestrator::matches::{HeadlessMatchRunner, MatchRecord, MatchReplay, Outcome};
use stellar_orchestrator::sovereign::Sovereign;
use stellar_orchestrator::tick::{
    ScriptedSeat, SeatHandle, TickContext, TickOrchestrator, TickProperties,
};
use stellar_orchestrator::view::{WorldView, WorldViewBuilder};

use common::reference::{GoldenTick, Reference, RustGolden, SCENARIOS, bless_requested, digest};

/// Removes the view fields appended since the JVM recordings (see the wire
/// format notes of `stellar_orchestrator::view`), leaving the JVM's shape.
fn without_appended_fields(mut view: Value) -> Value {
    let root = view.as_object_mut().expect("a view object");
    root.remove("atWarWith");
    if let Some(me) = root.get_mut("self").and_then(Value::as_object_mut) {
        me.remove("techResearching");
    }
    for (list, fields) in [
        (
            "ownSystems",
            &["laneNeighbours", "hasActiveShipyard", "buildings"][..],
        ),
        ("ownFleets", &["laneNeighbours"][..]),
        ("neighbours", &["surveyed"][..]),
    ] {
        for entry in root
            .get_mut(list)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(entry) = entry.as_object_mut() {
                for field in fields {
                    entry.remove(*field);
                }
            }
        }
    }
    for system in root
        .get_mut("ownSystems")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        for planet in system
            .get_mut("ownedPlanets")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(planet) = planet.as_object_mut() {
                planet.remove("biome");
                planet.remove("hasTerraformer");
            }
        }
    }
    view
}

/// The fog builder, fed every JVM-recorded pre-tick state: apart from the
/// fields appended since, each view is the JVM's view, byte for byte.
#[test]
fn views_match_the_jvm_on_every_recorded_state() {
    let mut checked_ticks = 0usize;
    let mut checked_views = 0usize;
    for name in SCENARIOS {
        let reference = Reference::load(name);
        let adjacency = reference.adjacency();
        let mut seats: Vec<_> = reference
            .bots()
            .iter()
            .map(|b| b.faction_id().clone())
            .collect();
        seats.sort();

        assert_eq!(reference.ticks.len(), reference.end.tick_count, "{name}");
        assert_eq!(reference.ticks[0].state, reference.header.initial_state);

        for line in &reference.ticks {
            let at = format!("{name} tick {}", line.tick);
            assert_eq!(line.state.tick, line.tick, "{at}");
            assert_eq!(line.seats.len(), seats.len(), "{at}");
            for (actor, seat) in seats.iter().zip(&line.seats) {
                assert_eq!(*actor, seat.faction, "{at}: seat order");
                let view = WorldViewBuilder::build(&line.state, &adjacency, actor, &[])
                    .expect("seated faction exists");
                let json = serde_json::to_value(&view).unwrap();
                assert_eq!(
                    without_appended_fields(json.clone()),
                    seat.view,
                    "{at}: {actor} view JSON"
                );
                // Our own JSON round-trips; the JVM's (without the appended
                // fields) still parses.
                let parsed: WorldView = serde_json::from_value(json).unwrap();
                assert_eq!(parsed, view, "{at}: {actor} view round-trip");
                let _: WorldView = serde_json::from_value(seat.view.clone()).unwrap();
                checked_views += 1;
            }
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
/// snapshots of the originals decide exactly as the originals do. Driven by the
/// JVM-recorded states, so the bots see a long and varied sequence of views.
#[test]
fn bots_restored_from_a_snapshot_continue_identically() {
    for name in ["frontier3_scripted", "frontier4_mixed"] {
        let reference = Reference::load(name);
        let adjacency = reference.adjacency();
        let mut originals = reference.bots();
        originals.sort_by(|a, b| a.faction_id().cmp(b.faction_id()));
        let mut resumed: Option<Vec<Box<dyn Sovereign>>> = None;
        let resume_at = reference.ticks.len() / 3;

        for (index, line) in reference.ticks.iter().enumerate() {
            if index == resume_at {
                let snapshots: Vec<Value> = originals.iter().map(|b| b.snapshot()).collect();
                // Through text, as a persisted snapshot would travel.
                let stored = serde_json::to_string(&snapshots).unwrap();
                let loaded: Vec<Value> = serde_json::from_str(&stored).unwrap();
                let mut fresh = reference.bots();
                fresh.sort_by(|a, b| a.faction_id().cmp(b.faction_id()));
                for (bot, snapshot) in fresh.iter_mut().zip(&loaded) {
                    bot.restore(snapshot)
                        .expect("snapshot fits a bot of the same kind");
                }
                resumed = Some(fresh);
            }
            for (seat, original) in originals.iter_mut().enumerate() {
                let view =
                    WorldViewBuilder::build(&line.state, &adjacency, original.faction_id(), &[])
                        .unwrap();
                let response = original.decide(&view);
                if let Some(resumed) = resumed.as_mut() {
                    let at = format!("{name} tick {} {}", line.tick, original.faction_id());
                    assert_eq!(resumed[seat].decide(&view), response, "{at}");
                    assert_eq!(resumed[seat].snapshot(), original.snapshot(), "{at}");
                }
            }
        }
        assert!(resumed.is_some(), "{name}: the match was resumed");
    }
}

fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Victory => "VICTORY",
        Outcome::TickLimit => "TICK_LIMIT",
    }
}

fn golden_of(record: &MatchRecord) -> RustGolden {
    RustGolden {
        ticks: record
            .ticks
            .iter()
            .map(|t| GoldenTick {
                tick: t.tick,
                state_hash: t.state_hash.clone(),
                batch: digest(&t.actions),
                events: digest(&t.events),
            })
            .collect(),
        outcome: outcome_name(record.outcome).to_owned(),
        final_state_hash: sha256_hex(&record.final_state),
    }
}

/// The full-stack regression: starting from each JVM scenario's recorded
/// inputs, Rust bots + fog + validator + resolver produce the match pinned in
/// the scenario's Rust-golden sidecar — every per-tick batch, event list and
/// state hash — and the record replays to the same hashes without bots.
#[test]
fn headless_matches_reproduce_the_golden_matches_end_to_end() {
    let bless = bless_requested();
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

        let ours = golden_of(&record);
        if bless {
            println!("{name}: {}", ours.bless(name, &reference));
        }
        let golden = RustGolden::load(name);
        assert_eq!(ours.ticks.len(), golden.ticks.len(), "{name}: tick count");
        for (rust, pinned) in ours.ticks.iter().zip(&golden.ticks) {
            assert_eq!(rust, pinned, "{name} tick {}", pinned.tick);
            ticks += 1;
        }
        assert_eq!(ours.outcome, golden.outcome, "{name}");
        assert_eq!(ours.final_state_hash, golden.final_state_hash, "{name}");
        assert!(
            record.tick_count() <= reference.header.max_ticks,
            "{name}: within the recorded tick budget"
        );
        if record.outcome == Outcome::Victory {
            assert_eq!(record.final_state.status, GameStatus::Concluded, "{name}");
        }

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
        let pinned_hashes: Vec<&str> = golden.ticks.iter().map(|t| t.state_hash.as_str()).collect();
        assert_eq!(replayed, pinned_hashes, "{name}: replay hashes");

        let replay = MatchReplay::build(
            &loaded,
            reference.header.initial_state.clone(),
            &profile,
            &network,
        )
        .expect("replay builds");
        let last = replay.frames().last().expect("frames");
        assert_eq!(last.state_hash, *pinned_hashes.last().unwrap(), "{name}");
    }
    assert!(ticks >= 500, "only {ticks} ticks compared");
}

/// The async tick orchestrator (one task per seat, negotiation + action phases,
/// resolver on the blocking pool) drives the same matches to the same hashes —
/// whatever the number of negotiation rounds: a bot asked several times per
/// tick answers the same every time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_tick_orchestrator_reproduces_the_golden_matches() {
    for (name, rounds) in [
        ("galaxy2_scripted_vs_aggressive", 1),
        ("frontier4_mixed", 1),
        ("frontier3_scripted", 0),
        ("galaxy3_scripted", 2),
        ("duel_aggressive", 1),
    ] {
        let reference = Reference::load(name);
        let golden = RustGolden::load(name);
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
        let mut inbox = stellar_orchestrator::view::Inbox::empty();
        for pinned in &golden.ticks {
            let at = format!("{name} tick {}", pinned.tick);
            let ctx = TickContext::new(
                state,
                Arc::clone(&profile),
                Arc::clone(&network),
                adjacency.clone(),
            )
            .with_inbox(inbox);
            let result = orchestrator.run_tick(&seats, ctx).await.expect("tick runs");
            assert_eq!(result.tick, pinned.tick, "{at}");
            assert!(result.holds.is_empty(), "{at}: {:?}", result.holds);
            assert_eq!(digest(&result.submitted), pinned.batch, "{at}: batch");
            assert_eq!(
                sha256_hex(&result.resolved_state),
                pinned.state_hash,
                "{at}"
            );
            assert_eq!(digest(&result.events), pinned.events, "{at}: events");
            // Greetings are `SendMessage` actions: said once, whatever the
            // number of rounds, and attributed in the outbox.
            let said = result
                .submitted
                .iter()
                .filter(|s| matches!(s.action, stellar_engine::action::Action::SendMessage { .. }))
                .count();
            assert_eq!(result.outbox.len(), said, "{at}: outbox");
            inbox = result.outbox;
            state = result.resolved_state.with_tick(pinned.tick + 1);
        }
    }
}
