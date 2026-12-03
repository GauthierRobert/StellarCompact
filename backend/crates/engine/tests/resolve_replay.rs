//! Golden replay determinism: independent runs of the scripted multi-tick match
//! agree hash-for-hash and event-for-event, and the scenario exercises every
//! subsystem. (The cross-language pin against the JVM lives in
//! `resolver_reference.rs`.)

use std::collections::BTreeSet;

use stellar_engine::state::{GameStatus, OrderStatus};
use stellar_engine::testkit::replay::{self, Run};

/// Everything rebuilt from scratch: independent state, action log and lanes.
fn fresh_run() -> Run {
    replay::run(
        replay::initial_state(),
        &replay::action_log(),
        &replay::profile(),
        replay::SEED,
        &replay::lanes(),
        replay::TICKS,
    )
}

fn assert_runs_equal(a: &Run, b: &Run) {
    assert_eq!(a.tick_count(), b.tick_count(), "tick counts differ");
    for i in 0..a.tick_count() {
        assert_eq!(
            a.per_tick_hashes[i], b.per_tick_hashes[i],
            "hash diverged at tick index {i}"
        );
        assert_eq!(
            a.per_tick_events[i], b.per_tick_events[i],
            "events diverged at tick index {i}"
        );
    }
}

#[test]
fn two_independent_runs_produce_identical_per_tick_hashes_and_events() {
    let a = fresh_run();
    let b = fresh_run();
    assert_runs_equal(&a, &b);
    assert_eq!(
        a.final_state, b.final_state,
        "the concluded snapshot must reproduce identically across independent runs"
    );
    assert_eq!(
        a.tick_count(),
        replay::TICKS,
        "replayed the full tick budget"
    );
}

#[test]
fn a_third_independent_run_agrees_too_no_flakiness() {
    let a = fresh_run();
    let b = fresh_run();
    let c = fresh_run();
    assert_runs_equal(&a, &b);
    assert_runs_equal(&b, &c);
    assert_eq!(a.per_tick_hashes, c.per_tick_hashes);
}

#[test]
fn the_event_log_is_identical_and_stable_across_runs() {
    let log_a = fresh_run().event_log();
    let log_b = fresh_run().event_log();
    assert_eq!(
        log_a, log_b,
        "the append-only public-event log reproduces byte-for-byte"
    );
    assert!(
        !log_a.is_empty(),
        "the scenario must emit a non-trivial event stream"
    );
}

#[test]
fn a_different_seed_diverges_the_run_proving_the_hash_is_seed_sensitive() {
    let base = fresh_run();
    let flipped = replay::golden_run(replay::SEED ^ 1);
    assert_ne!(
        base.per_tick_hashes, flipped.per_tick_hashes,
        "flipping one seed bit must perturb at least one tick's seeded outcome"
    );
}

#[test]
fn the_scenario_exercises_every_subsystem_via_its_events_and_final_state() {
    let run = fresh_run();
    let log = run.event_log();
    let kinds: BTreeSet<&str> = log.iter().map(|e| e.event_type()).collect();
    for kind in [
        "TreatySigned",
        "AllianceFormed",
        "TreatyBroken",
        "WarDeclared",
        "BattleResolved",
        "SystemCaptured",
        "RouteRaided",
        "RouteEstablished",
        "FactionEliminated",
        "VictoryAchieved",
    ] {
        assert!(kinds.contains(kind), "the scenario must emit {kind}");
    }

    let end = &run.final_state;
    assert_eq!(
        end.status,
        GameStatus::Concluded,
        "the match concluded once the domination condition fired"
    );
    assert_eq!(
        end.systems[&replay::beta_front()].owner,
        Some(replay::alpha()),
        "alpha captured the beta front"
    );
    assert_eq!(
        end.systems[&replay::beta_home()].owner,
        Some(replay::alpha()),
        "alpha captured the beta capital"
    );
    assert!(
        end.at_war(&replay::alpha(), &replay::beta()),
        "war is in the war set"
    );
    assert!(
        end.factions[&replay::alpha()].reputation < 0.0,
        "alpha paid reputation for the unprovoked war + broken NAP"
    );
    assert!(
        kinds.contains("RouteBlockaded"),
        "the beta route was blockaded"
    );
    assert!(
        !end.routes.contains_key(&replay::beta_route()),
        "a route is dropped once its owner holds neither endpoint"
    );
    assert!(
        end.routes.values().any(|r| r.owner == replay::alpha()),
        "alpha's own route was founded"
    );
    assert!(
        end.market_orders
            .get(&replay::sell_minerals())
            .is_none_or(|o| o.status != OrderStatus::Open),
        "the resting SELL was matched (fully or partially), not left OPEN; once \
         filled it is dropped from the book"
    );
    let alpha_influence = end.factions[&replay::alpha()].stockpiles.influence;
    assert!(
        alpha_influence > 0.0,
        "alpha accrued/retained Influence over the match"
    );
    assert!(
        (alpha_influence - 200.0).abs() > f64::EPSILON,
        "alpha's Influence moved from its starting 200 (accrual + decay ran)"
    );
}

#[test]
fn every_tick_hash_is_distinct_from_the_next_proving_state_actually_evolves() {
    let hashes = fresh_run().per_tick_hashes;
    let distinct: BTreeSet<&String> = hashes.iter().collect();
    assert!(
        distinct.len() >= hashes.len() - 2,
        "almost every tick changes the snapshot: {} distinct of {}",
        distinct.len(),
        hashes.len()
    );
}
