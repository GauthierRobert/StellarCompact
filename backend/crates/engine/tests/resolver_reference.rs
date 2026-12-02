//! Exact parity with the original JVM resolver.
//!
//! `tests/fixtures/regen_resolver_reference.sh` runs the original engine and
//! records (a) the golden replay scenario and (b) four generated 200-tick
//! matches: every action batch, the state hash and events after every tick, and
//! a digest of every sub-resolution applied on its own to the tick's starting
//! state. These tests replay the same inputs and demand identical output. The
//! recorded files are the contract: never edit them to make a test pass.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest, Sha256};
use stellar_engine::action::Action;
use stellar_engine::compat::double_to_string;
use stellar_engine::config::{BalanceProfile, VictoryKind};
use stellar_engine::hash::{canonical, sha256_hex};
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{
    PublicEvent, ResolutionStep, Resolver, SpendLedger, SubmittedAction, combat, development,
    diplomacy, economy, espionage, influence, interdiction, market, movement, resolution_order,
    scoring, victory,
};
use stellar_engine::state::{Fleet, GameState, GameStatus, MarketOrder, Route, SystemId};
use stellar_engine::testkit::replay;

const REPLAY: &str = include_str!("fixtures/resolver_replay_reference.txt");
const SMALL: &str = include_str!("fixtures/resolver_differential_small.jsonl");
const LARGE: &str = include_str!("fixtures/resolver_differential_large.jsonl");
const SKIRMISH: &str = include_str!("fixtures/resolver_differential_skirmish.jsonl");
const FAMINE: &str = include_str!("fixtures/resolver_differential_famine.jsonl");

// ===== golden replay ========================================================

struct RecordedReplay {
    seed: i64,
    init: String,
    ticks: Vec<(String, Vec<String>)>,
    final_hash: String,
}

fn recorded_replays() -> BTreeMap<String, RecordedReplay> {
    let mut out = BTreeMap::new();
    let mut current: Option<(String, RecordedReplay)> = None;
    for line in REPLAY.lines() {
        let (tag, rest) = line.split_once(' ').expect("tagged line");
        match tag {
            "SCENARIO" => {
                if let Some((name, r)) = current.take() {
                    out.insert(name, r);
                }
                let mut parts = rest.split(' ');
                let name = parts.next().expect("name").to_owned();
                let seed = parts.next().expect("seed").parse().expect("seed");
                current = Some((
                    name,
                    RecordedReplay {
                        seed,
                        init: String::new(),
                        ticks: Vec::new(),
                        final_hash: String::new(),
                    },
                ));
            }
            "INIT" => current.as_mut().expect("scenario").1.init = rest.to_owned(),
            "FINAL" => current.as_mut().expect("scenario").1.final_hash = rest.to_owned(),
            "TICK" => {
                let (_, hash) = rest.split_once(' ').expect("tick line");
                let r = &mut current.as_mut().expect("scenario").1;
                r.ticks.push((hash.to_owned(), Vec::new()));
            }
            "EVENT" => {
                let (_, event) = rest.split_once(' ').expect("event line");
                let r = &mut current.as_mut().expect("scenario").1;
                r.ticks.last_mut().expect("tick").1.push(event.to_owned());
            }
            other => panic!("unknown tag {other}"),
        }
    }
    if let Some((name, r)) = current.take() {
        out.insert(name, r);
    }
    out
}

fn assert_replay(name: &str) {
    let recorded = &recorded_replays()[name];
    assert_eq!(
        sha256_hex(&replay::initial_state()),
        recorded.init,
        "{name}: initial state"
    );
    let run = replay::golden_run(recorded.seed);
    assert_eq!(run.tick_count(), recorded.ticks.len(), "{name}: tick count");
    for (i, (hash, events)) in recorded.ticks.iter().enumerate() {
        let ours: Vec<String> = run.per_tick_events[i].iter().map(canonical).collect();
        assert_eq!(&ours, events, "{name}: events of tick index {i}");
        assert_eq!(
            &run.per_tick_hashes[i], hash,
            "{name}: state hash of tick index {i}"
        );
    }
    assert_eq!(
        sha256_hex(&run.final_state),
        recorded.final_hash,
        "{name}: final state"
    );
}

#[test]
fn golden_replay_matches_the_reference_tick_for_tick() {
    assert_eq!(recorded_replays()["golden"].seed, replay::SEED);
    assert_eq!(recorded_replays()["golden"].ticks.len(), replay::TICKS);
    assert_replay("golden");
}

#[test]
fn golden_replay_with_a_flipped_seed_bit_matches_the_reference() {
    assert_eq!(recorded_replays()["flipped"].seed, replay::SEED ^ 1);
    assert_replay("flipped");
}

// ===== generated differential matches =======================================

const VICTORY_KINDS: [VictoryKind; 6] = [
    VictoryKind::Domination,
    VictoryKind::Economic,
    VictoryKind::Diplomatic,
    VictoryKind::Survival,
    VictoryKind::Wonder,
    VictoryKind::Ascension,
];

const SUB_NAMES: [&str; 16] = [
    "diplomacy",
    "espionage",
    "movement",
    "combat after movement",
    "combat",
    "interdiction",
    "development",
    "market",
    "economy",
    "influence",
    "victory DOMINATION",
    "victory ECONOMIC",
    "victory DIPLOMATIC",
    "victory SURVIVAL",
    "victory WONDER",
    "victory ASCENSION",
];

fn digest(state: &GameState, events: &[PublicEvent], extra: &str) -> String {
    let mut text = canonical(state);
    for e in events {
        text.push('\n');
        text.push_str(&canonical(e));
    }
    text.push('\n');
    text.push_str(extra);
    hex::encode(Sha256::digest(text.as_bytes()))[..16].to_owned()
}

fn slice<'a>(ordered: &[&'a SubmittedAction], step: ResolutionStep) -> Vec<&'a SubmittedAction> {
    ordered
        .iter()
        .copied()
        .filter(|sa| sa.step() == Some(step))
        .collect()
}

/// Every sub-resolution applied on its own to the tick's starting state, in the
/// order `ResolverReferenceDump.subResolutions` records them.
fn sub_resolutions(
    s: &GameState,
    batch: &[SubmittedAction],
    profile: &BalanceProfile,
    by_victory: &[BalanceProfile],
    seed: i64,
    lanes: &LaneNetwork,
) -> Vec<String> {
    let tick = s.tick;
    let mut ordered: Vec<&SubmittedAction> =
        batch.iter().filter(|sa| sa.step().is_some()).collect();
    ordered.sort_by(|a, b| resolution_order(a, b));
    let mut out = Vec::new();

    {
        let (mut r, mut l, mut ev) = (s.clone(), SpendLedger::new(), Vec::new());
        let sl = slice(&ordered, ResolutionStep::DiplomaticState);
        diplomacy::resolve(&mut r, &sl, tick, profile, &mut l, &mut ev);
        l.settle_into(&mut r);
        out.push(digest(&r, &ev, ""));
    }
    {
        let (mut r, mut l) = (s.clone(), SpendLedger::new());
        let sl = slice(&ordered, ResolutionStep::Espionage);
        espionage::resolve(&mut r, &sl, seed, tick, profile, &mut l);
        l.settle_into(&mut r);
        out.push(digest(&r, &[], ""));
    }
    let (moved, battles) = {
        let (mut r, mut l) = (s.clone(), SpendLedger::new());
        for sa in slice(&ordered, ResolutionStep::Movement) {
            if let Action::MoveFleet { fleet, path, .. } = &sa.action {
                movement::launch(&mut r, &sa.actor, fleet, path, lanes, profile, &mut l);
            }
        }
        let battles = movement::advance(&mut r, lanes, profile);
        let mut extra = String::new();
        for b in &battles {
            write!(
                extra,
                "{}|{}|{}|{}|{}|{}|{};",
                b.battle_id,
                b.contested_lane_a,
                b.contested_lane_b,
                b.moving_fleet,
                b.moving_owner,
                b.interceptor,
                b.interceptor_owner
            )
            .expect("write to string");
        }
        let moved = r.clone();
        l.settle_into(&mut r);
        out.push(digest(&r, &[], &extra));
        (moved, battles)
    };
    {
        let (mut r, mut ev) = (moved, Vec::new());
        for b in &battles {
            combat::resolve_interception(&mut r, b, seed, tick, profile, &mut ev);
        }
        let sl = slice(&ordered, ResolutionStep::Combat);
        combat::resolve(&mut r, &sl, seed, tick, profile, &mut ev);
        out.push(digest(&r, &ev, ""));
    }
    {
        let (mut r, mut ev) = (s.clone(), Vec::new());
        let sl = slice(&ordered, ResolutionStep::Combat);
        combat::resolve(&mut r, &sl, seed, tick, profile, &mut ev);
        out.push(digest(&r, &ev, ""));
    }
    {
        let (mut r, mut l, mut ev) = (s.clone(), SpendLedger::new(), Vec::new());
        let sl = slice(&ordered, ResolutionStep::Interdiction);
        interdiction::resolve(&mut r, &sl, seed, tick, profile, &mut l, &mut ev);
        l.settle_into(&mut r);
        out.push(digest(&r, &ev, ""));
    }
    {
        let (mut r, mut l, mut ev) = (s.clone(), SpendLedger::new(), Vec::new());
        for sa in slice(&ordered, ResolutionStep::Development) {
            match &sa.action {
                Action::Build {
                    planet,
                    slot,
                    building_type,
                } => development::begin_build(
                    &mut r,
                    &sa.actor,
                    planet,
                    *slot,
                    *building_type,
                    profile,
                    &mut l,
                ),
                Action::Research { tech_id } => {
                    development::begin_research(&mut r, &sa.actor, tech_id, profile, &mut l);
                }
                Action::Terraform { planet } => {
                    development::begin_terraform(&mut r, &sa.actor, planet, profile);
                }
                _ => {}
            }
        }
        development::advance(&mut r, profile, tick, &mut ev);
        l.settle_into(&mut r);
        out.push(digest(&r, &ev, ""));
    }
    {
        let (mut r, mut l) = (s.clone(), SpendLedger::new());
        market::resolve(&mut r, profile, &mut l);
        l.settle_into(&mut r);
        out.push(digest(&r, &[], ""));
    }
    {
        let (mut r, mut l) = (s.clone(), SpendLedger::new());
        economy::resolve(&mut r, profile, &mut l);
        l.settle_into(&mut r);
        out.push(digest(&r, &[], ""));
    }
    {
        let mut r = s.clone();
        influence::resolve(&mut r, profile);
        out.push(digest(&r, &[], ""));
    }
    for p in by_victory {
        let (mut r, mut ev) = (s.clone(), Vec::new());
        r.status = GameStatus::Running;
        victory::evaluate(&mut r, p, &mut ev);
        let mut extra = String::new();
        for fs in scoring::rank(s, p) {
            write!(extra, "{}={};", fs.faction, double_to_string(fs.score))
                .expect("write to string");
        }
        out.push(digest(&r, &ev, &extra));
    }
    out
}

struct Totals {
    ticks: usize,
    actions: usize,
    events: usize,
}

fn replay_differential(jsonl: &str, check_subs: bool) -> Totals {
    let mut lines = jsonl.lines();
    let header: Value = serde_json::from_str(lines.next().expect("header")).expect("header json");
    let name = header["name"].as_str().expect("name");
    let seed = header["seed"].as_i64().expect("seed");
    let profile = BalanceProfile::from_json(header["profileJson"].as_str().expect("profile"))
        .expect("profile");
    let by_victory: Vec<BalanceProfile> = VICTORY_KINDS
        .iter()
        .map(|kind| {
            let mut p = profile.clone();
            p.victory.active = *kind;
            p
        })
        .collect();
    let mut builder = LaneNetwork::builder();
    for lane in header["lanes"].as_array().expect("lanes") {
        builder = builder
            .add_lane(
                SystemId::new(lane[0].as_str().expect("a")),
                SystemId::new(lane[1].as_str().expect("b")),
                i32::try_from(lane[2].as_i64().expect("len")).expect("len"),
            )
            .expect("lane");
    }
    let lanes = builder.build();
    let mut state: GameState = serde_json::from_value(header["state"].clone()).expect("state");
    assert_eq!(
        sha256_hex(&state),
        header["initHash"].as_str().expect("hash"),
        "{name}: initial state"
    );

    let mut totals = Totals {
        ticks: 0,
        actions: 0,
        events: 0,
    };
    for line in lines {
        let line: Value = serde_json::from_str(line).expect("tick json");
        let tick = line["t"].as_i64().expect("tick");
        assert_eq!(state.tick, tick, "{name}: tick counter");

        let inject = &line["inject"];
        for f in serde_json::from_value::<Vec<Fleet>>(inject["fleets"].clone()).expect("fleets") {
            state.put_fleet(f);
        }
        for r in serde_json::from_value::<Vec<Route>>(inject["routes"].clone()).expect("routes") {
            state.put_route(r);
        }
        for o in
            serde_json::from_value::<Vec<MarketOrder>>(inject["orders"].clone()).expect("orders")
        {
            state.put_market_order(o);
        }
        let batch: Vec<SubmittedAction> =
            serde_json::from_value(line["batch"].clone()).expect("batch");

        if check_subs {
            let subs = sub_resolutions(&state, &batch, &profile, &by_victory, seed, &lanes);
            let recorded = line["sub"].as_array().expect("sub");
            assert_eq!(subs.len(), recorded.len());
            for (i, (ours, theirs)) in subs.iter().zip(recorded).enumerate() {
                assert_eq!(
                    ours,
                    theirs.as_str().expect("digest"),
                    "{name}: sub-resolution '{}' at tick {tick}",
                    SUB_NAMES[i]
                );
            }
        }

        let result = Resolver::resolve_result(state, &batch, &profile, seed, &lanes);
        let events: Vec<String> = result.events.iter().map(canonical).collect();
        let recorded_events: Vec<&str> = line["events"]
            .as_array()
            .expect("events")
            .iter()
            .map(|e| e.as_str().expect("event"))
            .collect();
        assert_eq!(events, recorded_events, "{name}: events at tick {tick}");
        assert_eq!(
            sha256_hex(&result.state),
            line["hash"].as_str().expect("hash"),
            "{name}: state hash at tick {tick}"
        );
        totals.ticks += 1;
        totals.actions += batch.len();
        totals.events += events.len();
        state = result.state.with_tick(tick + 1);
    }
    assert_eq!(
        totals.ticks,
        usize::try_from(header["ticks"].as_u64().expect("ticks")).expect("ticks")
    );
    totals
}

#[test]
fn differential_small_default_matches_the_reference() {
    let totals = replay_differential(SMALL, true);
    assert_eq!(totals.ticks, 200);
    assert!(totals.actions > 1000 && totals.events > 1000);
}

#[test]
fn differential_large_persistent_matches_the_reference() {
    let totals = replay_differential(LARGE, true);
    assert_eq!(totals.ticks, 200);
    assert!(totals.actions > 1000 && totals.events > 1000);
}

#[test]
fn differential_skirmish_profile_matches_the_reference() {
    let totals = replay_differential(SKIRMISH, true);
    assert_eq!(totals.ticks, 200);
    assert!(totals.actions > 1000 && totals.events > 1000);
}

#[test]
fn differential_famine_matches_the_reference() {
    let totals = replay_differential(FAMINE, true);
    assert_eq!(totals.ticks, 200);
    assert!(totals.actions > 1000 && totals.events > 1000);
}

/// Replays the recorded matches end to end, repeatedly, and prints the
/// resolver's throughput. Run with
/// `cargo test -p stellar-engine --release --test resolver_reference -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
fn bench_ticks_per_second() {
    for (label, jsonl) in [
        ("small", SMALL),
        ("large", LARGE),
        ("skirmish", SKIRMISH),
        ("famine", FAMINE),
    ] {
        // Parse once; time only resolution.
        let mut lines = jsonl.lines();
        let header: Value = serde_json::from_str(lines.next().expect("header")).expect("json");
        let seed = header["seed"].as_i64().expect("seed");
        let profile = BalanceProfile::from_json(header["profileJson"].as_str().expect("profile"))
            .expect("profile");
        let mut builder = LaneNetwork::builder();
        for lane in header["lanes"].as_array().expect("lanes") {
            builder = builder
                .add_lane(
                    SystemId::new(lane[0].as_str().expect("a")),
                    SystemId::new(lane[1].as_str().expect("b")),
                    i32::try_from(lane[2].as_i64().expect("len")).expect("len"),
                )
                .expect("lane");
        }
        let lanes = builder.build();
        let initial: GameState = serde_json::from_value(header["state"].clone()).expect("state");
        type Tick = (
            Vec<Fleet>,
            Vec<Route>,
            Vec<MarketOrder>,
            Vec<SubmittedAction>,
        );
        let ticks: Vec<Tick> = lines
            .map(|l| {
                let v: Value = serde_json::from_str(l).expect("json");
                (
                    serde_json::from_value(v["inject"]["fleets"].clone()).expect("fleets"),
                    serde_json::from_value(v["inject"]["routes"].clone()).expect("routes"),
                    serde_json::from_value(v["inject"]["orders"].clone()).expect("orders"),
                    serde_json::from_value(v["batch"].clone()).expect("batch"),
                )
            })
            .collect();

        let rounds = 50;
        let started = std::time::Instant::now();
        let mut resolved = 0_u64;
        let mut last_hash = String::new();
        for _ in 0..rounds {
            let mut state = initial.clone();
            for (fleets, routes, orders, batch) in &ticks {
                for f in fleets {
                    state.put_fleet(f.clone());
                }
                for r in routes {
                    state.put_route(r.clone());
                }
                for o in orders {
                    state.put_market_order(o.clone());
                }
                let tick = state.tick;
                state = Resolver::resolve(state, batch, &profile, seed, &lanes).with_tick(tick + 1);
                resolved += 1;
            }
            last_hash = sha256_hex(&state);
        }
        let secs = started.elapsed().as_secs_f64();
        #[allow(clippy::cast_precision_loss)]
        let rate = resolved as f64 / secs;
        println!(
            "{label}: {resolved} ticks in {secs:.3}s = {rate:.0} ticks/s \
             ({} factions, {} systems, {} fleets at start; final hash {})",
            initial.factions.len(),
            initial.systems.len(),
            initial.fleets.len(),
            &last_hash[..12]
        );
    }
}
