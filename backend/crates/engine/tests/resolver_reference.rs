//! Exact parity with the original JVM resolver.
//!
//! `tests/fixtures/regen_resolver_reference.sh` runs the original engine and
//! records (a) the golden replay scenario and (b) four generated 200-tick
//! matches: every action batch, the state hash and events after every tick, and
//! a digest of every sub-resolution applied on its own to the tick's starting
//! state. These tests replay the same inputs and demand identical output. The
//! recorded files are the contract: never edit them to make a test pass.
//!
//! # Rust-golden expectations
//!
//! The recorded JVM files are never edited — their *inputs* (initial states,
//! lanes, injected objects, action batches) are replayed as recorded. Since the
//! rule fixes listed in `docs/game-design/11-rust-port-rule-fixes.md`, the Rust
//! resolver deliberately answers differently from the JVM on most of them, so
//! each fixture has a sidecar of Rust-golden expectations:
//!
//! * `resolver_differential_<name>.rust_golden.jsonl` — a header naming the
//!   first tick whose output differs from the JVM's, then one line of expected
//!   output (`hash`, `events`, `sub`) per tick from that tick on. Ticks before
//!   it are still checked against the JVM file, bit for bit.
//! * `resolver_replay_reference.rust_golden.txt` — the golden replay in the
//!   JVM file's own format, with the count of leading JVM-exact ticks.
//!
//! `BLESS=1 cargo test -p stellar-engine --test resolver_reference` rewrites the
//! sidecars from the current resolver and prints, per fixture, how many ticks
//! are still JVM-exact, the first diverging tick and what diverged there.
//! Review that output and the sidecar diff: every change must be explained by
//! a documented fix. The one input migration applied on load is the balance
//! key `gas` -> `gasGiant` inside the recorded `profileJson`.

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

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn blessing() -> bool {
    std::env::var_os("BLESS").is_some_and(|v| !v.is_empty() && v != "0")
}

/// The recorded profile with the one balance-key migration since the JVM dump.
fn recorded_profile(header: &Value) -> BalanceProfile {
    let json = header["profileJson"]
        .as_str()
        .expect("profile")
        .replace("\"gas\":", "\"gasGiant\":");
    BalanceProfile::from_json(&json).expect("profile")
}

const REPLAY: &str = include_str!("fixtures/resolver_replay_reference.txt");
const SMALL: &str = include_str!("fixtures/resolver_differential_small.jsonl");
const LARGE: &str = include_str!("fixtures/resolver_differential_large.jsonl");
const SKIRMISH: &str = include_str!("fixtures/resolver_differential_skirmish.jsonl");
const FAMINE: &str = include_str!("fixtures/resolver_differential_famine.jsonl");

/// One tick's expected output: state hash, canonical events, sub-digests.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TickOutput {
    hash: String,
    events: Vec<String>,
    subs: Vec<String>,
}

impl TickOutput {
    fn from_line(line: &Value) -> Self {
        let strings = |key: &str| -> Vec<String> {
            line[key]
                .as_array()
                .unwrap_or_else(|| panic!("{key}"))
                .iter()
                .map(|v| v.as_str().expect("string").to_owned())
                .collect()
        };
        Self {
            hash: line["hash"].as_str().expect("hash").to_owned(),
            events: strings("events"),
            subs: strings("sub"),
        }
    }

    /// What differs from `other`, for the bless report.
    fn differences(&self, other: &Self) -> Vec<String> {
        let mut out = Vec::new();
        for (i, (ours, theirs)) in self.subs.iter().zip(&other.subs).enumerate() {
            if ours != theirs {
                out.push(format!("sub '{}'", SUB_NAMES[i]));
            }
        }
        if self.events != other.events {
            out.push("events".to_owned());
        }
        if self.hash != other.hash {
            out.push("state hash".to_owned());
        }
        out
    }
}

fn differential_golden_path(name: &str) -> String {
    format!("{FIXTURES}/resolver_differential_{name}.rust_golden.jsonl")
}

/// The sidecar of `name`: the first Rust-golden tick and the expected output
/// of every tick from there on. `None` when the fixture is fully JVM-exact.
fn differential_golden(name: &str) -> Option<(i64, BTreeMap<i64, TickOutput>)> {
    let text = std::fs::read_to_string(differential_golden_path(name)).ok()?;
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().expect("header")).expect("header json");
    assert_eq!(header["fixture"].as_str(), Some(name));
    let first = header["firstRustGoldenTick"].as_i64().expect("first tick");
    let ticks = lines
        .map(|l| {
            let line: Value = serde_json::from_str(l).expect("tick json");
            (line["t"].as_i64().expect("t"), TickOutput::from_line(&line))
        })
        .collect();
    Some((first, ticks))
}

// ===== golden replay ========================================================

struct RecordedReplay {
    seed: i64,
    init: String,
    ticks: Vec<(String, Vec<String>)>,
    final_hash: String,
}

fn replay_golden_path() -> String {
    format!("{FIXTURES}/resolver_replay_reference.rust_golden.txt")
}

fn recorded_replays() -> BTreeMap<String, RecordedReplay> {
    parse_replays(REPLAY)
}

/// The Rust-golden replays and, per scenario, how many leading ticks were
/// still JVM-exact when it was blessed. `None` when there is no sidecar.
fn golden_replays() -> Option<(BTreeMap<String, RecordedReplay>, BTreeMap<String, usize>)> {
    let text = std::fs::read_to_string(replay_golden_path()).ok()?;
    let mut exact = BTreeMap::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# JVM-EXACT ") {
            let (name, ticks) = rest.split_once(' ').expect("name ticks");
            exact.insert(name.to_owned(), ticks.parse().expect("ticks"));
        }
    }
    Some((parse_replays(&text), exact))
}

fn parse_replays(text: &str) -> BTreeMap<String, RecordedReplay> {
    let mut out = BTreeMap::new();
    let mut current: Option<(String, RecordedReplay)> = None;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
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

/// Leading ticks of `run` whose hash and events equal the JVM recording.
fn jvm_exact_ticks(run: &replay::Run, jvm: &RecordedReplay) -> usize {
    jvm.ticks
        .iter()
        .enumerate()
        .take_while(|(i, (hash, events))| {
            let ours: Vec<String> = run.per_tick_events[*i].iter().map(canonical).collect();
            &run.per_tick_hashes[*i] == hash && &ours == events
        })
        .count()
}

/// Rewrites the replay sidecar from the current resolver (bless mode).
fn bless_replays() {
    let jvm = recorded_replays();
    let mut out = String::from(
        "# Rust-golden form of resolver_replay_reference.txt (which stays JVM-exact).\n\
         # Regenerate with: BLESS=1 cargo test -p stellar-engine --test resolver_reference\n",
    );
    let mut any_change = false;
    for name in ["golden", "flipped"] {
        let recorded = &jvm[name];
        let run = replay::golden_run(recorded.seed);
        let exact = jvm_exact_ticks(&run, recorded);
        any_change |= exact != recorded.ticks.len();
        println!(
            "replay {name}: {exact} of {} ticks JVM-exact{}",
            recorded.ticks.len(),
            if exact == recorded.ticks.len() {
                String::new()
            } else {
                format!(", first divergence at tick index {exact}")
            }
        );
        writeln!(out, "# JVM-EXACT {name} {exact}").unwrap();
        writeln!(
            out,
            "SCENARIO {name} {} {}",
            recorded.seed,
            run.tick_count()
        )
        .unwrap();
        writeln!(out, "INIT {}", sha256_hex(&replay::initial_state())).unwrap();
        for i in 0..run.tick_count() {
            writeln!(out, "TICK {i} {}", run.per_tick_hashes[i]).unwrap();
            for event in &run.per_tick_events[i] {
                writeln!(out, "EVENT {i} {}", canonical(event)).unwrap();
            }
        }
        writeln!(out, "FINAL {}", sha256_hex(&run.final_state)).unwrap();
    }
    if any_change {
        std::fs::write(replay_golden_path(), out).unwrap();
    } else {
        let _ = std::fs::remove_file(replay_golden_path());
    }
}

fn assert_replay(name: &str) {
    if blessing() {
        // One writer: the `golden` test blesses both scenarios.
        if name == "golden" {
            bless_replays();
        }
        return;
    }
    let jvm = recorded_replays();
    let golden = golden_replays();
    let recorded = match &golden {
        Some((replays, exact)) => {
            // The prefix the sidecar claims is JVM-exact must still be.
            let run = replay::golden_run(jvm[name].seed);
            assert!(
                jvm_exact_ticks(&run, &jvm[name]) >= exact[name],
                "{name}: the JVM-exact prefix shrank; re-bless and review"
            );
            &replays[name]
        }
        None => &jvm[name],
    };
    assert_eq!(recorded.seed, jvm[name].seed, "{name}: seed");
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
                    development::start_terraform(&mut r, &sa.actor, planet, profile, &mut l);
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
    let profile = recorded_profile(&header);
    let bless = blessing();
    let golden = if bless {
        None
    } else {
        differential_golden(name)
    };
    let mut produced: Vec<(i64, TickOutput, TickOutput)> = Vec::new();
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

        let jvm = TickOutput::from_line(&line);
        // Before the first Rust-golden tick the JVM recording is the contract;
        // from it on, the sidecar is.
        let (expected, source) = match &golden {
            Some((first, ticks)) if tick >= *first => (
                ticks
                    .get(&tick)
                    .unwrap_or_else(|| panic!("{name}: no golden line for tick {tick}"))
                    .clone(),
                "the Rust-golden sidecar",
            ),
            _ => (jvm.clone(), "the JVM recording"),
        };
        if let Some((first, ticks)) = &golden
            && tick == *first
        {
            assert_ne!(
                ticks[&tick], jvm,
                "{name}: stale sidecar (tick {tick} is JVM-exact)"
            );
        }

        let subs = if check_subs || bless {
            sub_resolutions(&state, &batch, &profile, &by_victory, seed, &lanes)
        } else {
            expected.subs.clone()
        };
        let result = Resolver::resolve_result(state, &batch, &profile, seed, &lanes);
        let events: Vec<String> = result.events.iter().map(canonical).collect();
        let ours = TickOutput {
            hash: sha256_hex(&result.state),
            events,
            subs,
        };
        if bless {
            produced.push((tick, ours.clone(), jvm));
        } else {
            assert_eq!(ours.subs.len(), expected.subs.len());
            for (i, (sub, theirs)) in ours.subs.iter().zip(&expected.subs).enumerate() {
                assert_eq!(
                    sub, theirs,
                    "{name}: sub-resolution '{}' at tick {tick} differs from {source}",
                    SUB_NAMES[i]
                );
            }
            assert_eq!(
                ours.events, expected.events,
                "{name}: events at tick {tick} differ from {source}"
            );
            assert_eq!(
                ours.hash, expected.hash,
                "{name}: state hash at tick {tick} differs from {source}"
            );
        }
        let events = ours.events;
        totals.ticks += 1;
        totals.actions += batch.len();
        totals.events += events.len();
        state = result.state.with_tick(tick + 1);
    }
    assert_eq!(
        totals.ticks,
        usize::try_from(header["ticks"].as_u64().expect("ticks")).expect("ticks")
    );
    if bless {
        bless_differential(name, &produced);
    }
    totals
}

/// Rewrites the sidecar of `name` from the outputs just produced, and reports
/// how much of the fixture is still JVM-exact.
fn bless_differential(name: &str, produced: &[(i64, TickOutput, TickOutput)]) {
    let path = differential_golden_path(name);
    let Some(first) = produced.iter().position(|(_, ours, jvm)| ours != jvm) else {
        let _ = std::fs::remove_file(path);
        println!(
            "differential {name}: all {} ticks JVM-exact",
            produced.len()
        );
        return;
    };
    let (first_tick, ours, jvm) = &produced[first];
    let later_exact = produced[first..]
        .iter()
        .filter(|(_, ours, jvm)| ours == jvm)
        .count();
    println!(
        "differential {name}: {first} of {} ticks JVM-exact; first divergence at tick \
         {first_tick} in [{}]; {later_exact} later ticks coincide with the JVM",
        produced.len(),
        ours.differences(jvm).join(", ")
    );
    let mut out = String::new();
    writeln!(
        out,
        "{}",
        serde_json::json!({
            "fixture": name,
            "golden": "rust",
            "firstRustGoldenTick": first_tick,
            "jvmExactTicks": first,
            "regenerate": "BLESS=1 cargo test -p stellar-engine --test resolver_reference",
        })
    )
    .unwrap();
    for (tick, ours, _) in &produced[first..] {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "t": tick,
                "hash": ours.hash,
                "events": ours.events,
                "sub": ours.subs,
            })
        )
        .unwrap();
    }
    std::fs::write(path, out).unwrap();
}

#[test]
fn differential_small_default_matches_the_reference() {
    let totals = replay_differential(SMALL, true);
    assert_eq!(totals.ticks, 200);
    // (The JVM runs logged over 1000 events each, most of them battles
    // re-fought against already-destroyed fleets and eliminations repeated
    // every tick; see the fixtures README.)
    assert!(totals.actions > 1000 && totals.events > 100);
}

#[test]
fn differential_large_persistent_matches_the_reference() {
    let totals = replay_differential(LARGE, true);
    assert_eq!(totals.ticks, 200);
    // (The JVM runs logged over 1000 events each, most of them battles
    // re-fought against already-destroyed fleets and eliminations repeated
    // every tick; see the fixtures README.)
    assert!(totals.actions > 1000 && totals.events > 100);
}

#[test]
fn differential_skirmish_profile_matches_the_reference() {
    let totals = replay_differential(SKIRMISH, true);
    assert_eq!(totals.ticks, 200);
    // (The JVM runs logged over 1000 events each, most of them battles
    // re-fought against already-destroyed fleets and eliminations repeated
    // every tick; see the fixtures README.)
    assert!(totals.actions > 1000 && totals.events > 100);
}

#[test]
fn differential_famine_matches_the_reference() {
    let totals = replay_differential(FAMINE, true);
    assert_eq!(totals.ticks, 200);
    // (The JVM runs logged over 1000 events each, most of them battles
    // re-fought against already-destroyed fleets and eliminations repeated
    // every tick; see the fixtures README.)
    assert!(totals.actions > 1000 && totals.events > 100);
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
        let profile = recorded_profile(&header);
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
