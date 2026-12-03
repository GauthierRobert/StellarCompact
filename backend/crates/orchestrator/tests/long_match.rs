//! Long bot-vs-bot matches on `small-default`: the bots play a whole game
//! without nagging the validator, every milestone event happens once, and the
//! match ends.
//!
//! Run with `--nocapture` to print the event and action histogram of each match.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::scenarios::{Scenario, frontier};
use stellar_engine::action::Action;
use stellar_engine::resolve::PublicEvent;
use stellar_engine::state::{FactionId, GameStatus};
use stellar_engine::validation::validator::validate;
use stellar_orchestrator::matches::{HeadlessMatchRunner, MatchRecord, Outcome};
use stellar_orchestrator::sovereign::{AggressiveScriptedSovereign, ScriptedSovereign, Sovereign};
use stellar_orchestrator::view::WorldViewBuilder;

const SEEDS: [i64; 3] = [20_260_517, 7, 99];
const MIXED: [&str; 4] = ["scripted", "aggressive", "scripted", "aggressive"];
const PEACEFUL: [&str; 4] = ["scripted"; 4];
/// Past `victory.hardTickLimit` of `small-default`, so every match concludes.
const TICKS: usize = 420;

fn seats(n: usize) -> Vec<FactionId> {
    (0..n).map(|i| FactionId::new(format!("f{i}"))).collect()
}

fn bots(kinds: &[&str]) -> Vec<Box<dyn Sovereign>> {
    seats(kinds.len())
        .into_iter()
        .zip(kinds)
        .map(|(id, kind)| -> Box<dyn Sovereign> {
            match *kind {
                "scripted" => Box::new(ScriptedSovereign::new(id)),
                _ => Box::new(AggressiveScriptedSovereign::new(id)),
            }
        })
        .collect()
}

fn run(kinds: &[&str], seed: i64, ticks: usize) -> MatchRecord {
    let scenario = frontier(seed, 2, &seats(kinds.len()));
    HeadlessMatchRunner::run(
        scenario.initial.clone(),
        &mut bots(kinds),
        &Scenario::profile(),
        &scenario.network,
        &scenario.adjacency,
        ticks,
    )
    .unwrap()
}

fn event_name(event: &PublicEvent) -> String {
    let debug = format!("{event:?}");
    debug
        .split([' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn event_histogram(record: &MatchRecord) -> BTreeMap<String, usize> {
    let mut histogram = BTreeMap::new();
    for event in record.event_log() {
        *histogram.entry(event_name(event)).or_default() += 1;
    }
    histogram
}

fn action_histogram(record: &MatchRecord) -> BTreeMap<String, usize> {
    let mut histogram = BTreeMap::new();
    for submitted in record.action_log().flatten() {
        *histogram
            .entry(submitted.action.type_name().to_owned())
            .or_default() += 1;
    }
    histogram
}

fn report(label: &str, record: &MatchRecord) {
    let mut owners: BTreeMap<String, usize> = BTreeMap::new();
    for system in record.final_state.systems.values() {
        let owner = system
            .owner
            .as_ref()
            .map_or_else(|| "-".to_owned(), ToString::to_string);
        *owners.entry(owner).or_default() += 1;
    }
    let winners: Vec<String> = record
        .event_log()
        .filter_map(|e| match e {
            PublicEvent::VictoryAchieved { winner, tick } => Some(format!("{winner}@{tick}")),
            _ => None,
        })
        .collect();
    println!(
        "== {label}: {} ticks, {:?}, winners {winners:?}",
        record.tick_count(),
        record.outcome
    );
    println!("   events  {:?}", event_histogram(record));
    println!("   actions {:?}", action_histogram(record));
    println!("   systems {owners:?}");
}

/// Every milestone of a match is announced exactly once (a war: once until
/// the two sign a peace).
fn assert_milestones_are_unique(label: &str, record: &MatchRecord) {
    let mut seen = BTreeSet::new();
    for event in record.event_log() {
        let milestone = match event {
            PublicEvent::FactionEliminated { faction, .. } => format!("eliminated {faction}"),
            PublicEvent::VictoryAchieved { winner, .. } => format!("victory {winner}"),
            PublicEvent::ColonyFounded { system, .. } => format!("colony {system}"),
            PublicEvent::TechUnlocked {
                faction, tech_id, ..
            } => format!("tech {faction} {tech_id}"),
            PublicEvent::WarDeclared {
                declarer, target, ..
            } => {
                let (a, b) = if declarer <= target {
                    (declarer, target)
                } else {
                    (target, declarer)
                };
                format!("war {a} {b}")
            }
            // A peace between two factions (a Ceasefire, signed or white)
            // closes their war: it may be declared again later — a bot that
            // denies a leader breaks the Ceasefire and goes back to war.
            PublicEvent::TreatySigned { signatories, .. } => {
                if let [x, y] = signatories.as_slice() {
                    let (a, b) = if x <= y { (x, y) } else { (y, x) };
                    seen.remove(&format!("war {a} {b}"));
                }
                continue;
            }
            _ => continue,
        };
        assert!(seen.insert(milestone.clone()), "{label}: {milestone} twice");
    }
    // A pair signs at most one treaty of each kind the bots use (Non-Aggression,
    // Trade Pact) plus the occasional Ceasefire that ends a war between them.
    let mut signed: BTreeMap<BTreeSet<&FactionId>, usize> = BTreeMap::new();
    for event in record.event_log() {
        if let PublicEvent::TreatySigned { signatories, .. } = event {
            *signed.entry(signatories.iter().collect()).or_default() += 1;
        }
    }
    let wars = record
        .event_log()
        .filter(|e| matches!(e, PublicEvent::WarDeclared { .. }))
        .count();
    for (parties, n) in signed {
        assert!(n <= 2 + wars, "{label}: {parties:?} signed {n} treaties");
    }
}

/// The match stops by a victory or by running out of ticks, and a victory is
/// the last thing that happens.
fn assert_terminates(label: &str, record: &MatchRecord) {
    match record.outcome {
        Outcome::Victory => {
            assert_eq!(record.final_state.status, GameStatus::Concluded, "{label}");
            let last = record.ticks.last().expect("a tick");
            assert!(
                last.events
                    .iter()
                    .any(|e| matches!(e, PublicEvent::VictoryAchieved { .. })),
                "{label}: the last tick announces the winner"
            );
            assert!(record.tick_count() <= TICKS, "{label}");
        }
        Outcome::TickLimit => assert_eq!(record.tick_count(), TICKS, "{label}"),
    }
}

#[test]
fn four_bot_matches_play_a_whole_game_and_end() {
    for seed in SEEDS {
        for (name, kinds) in [("mixed", MIXED), ("scripted", PEACEFUL)] {
            let label = format!("4 {name} seed {seed}");
            let record = run(&kinds, seed, TICKS);
            report(&label, &record);
            assert_milestones_are_unique(&label, &record);
            assert_terminates(&label, &record);

            let events = event_histogram(&record);
            let actions = action_histogram(&record);
            let count = |map: &BTreeMap<String, usize>, key: &str| {
                map.get(key).copied().unwrap_or_default()
            };
            // Everyone expands, builds and researches (in a mixed match the
            // aggressors cut the peaceful bots' expansion short).
            let floor = if name == "mixed" { 1 } else { 4 };
            assert!(
                count(&events, "ColonyFounded") >= floor,
                "{label}: {events:?}"
            );
            assert!(count(&events, "TechUnlocked") >= 4, "{label}: {events:?}");
            assert!(count(&actions, "Build") >= 20, "{label}: {actions:?}");
            assert!(
                count(&actions, "MoveFleet") >= floor,
                "{label}: {actions:?}"
            );
            if name == "mixed" {
                // The aggressors go to war and take systems.
                assert!(count(&events, "WarDeclared") >= 1, "{label}: {events:?}");
                assert!(count(&events, "BattleResolved") >= 1, "{label}: {events:?}");
                assert!(count(&events, "SystemCaptured") >= 1, "{label}: {events:?}");
            } else {
                // The peaceful bots talk and sign.
                assert!(count(&events, "TreatySigned") >= 1, "{label}: {events:?}");
                assert_eq!(count(&events, "BattleResolved"), 0, "{label}");
                assert_eq!(count(&events, "WarDeclared"), 0, "{label}");
            }
            // No event floods the log (the JVM engine repeated milestones every
            // tick: ~2 ColonyFounded per tick and ~1 FactionEliminated per tick).
            // An event answers one action (a battle per assault, a raid per
            // raid order), so those may come about once a tick; a milestone
            // must not repeat.
            for (event, n) in &events {
                let per_action = matches!(
                    event.as_str(),
                    "BattleResolved" | "SystemCaptured" | "RouteRaided" | "TradeCompleted"
                );
                let cap = if per_action {
                    record.tick_count() * 2
                } else if event == "TechUnlocked" {
                    // Each faction unlocks each tech once (asserted above),
                    // however quickly the match is decided.
                    record.final_state.factions.len()
                        * stellar_engine::config::BalanceProfile::small_default()
                            .tech
                            .costs
                            .len()
                } else {
                    record.tick_count() / 4 + 20
                };
                assert!(
                    *n <= cap,
                    "{label}: {n} {event} in {} ticks",
                    record.tick_count()
                );
            }
        }
    }
}

/// How often the bots propose something the validator turns down, and how often
/// they repeat themselves.
#[test]
fn the_bots_do_not_nag_the_validator() {
    for seed in SEEDS {
        let ids = seats(MIXED.len());
        let scenario = frontier(seed, 2, &ids);
        let profile = Scenario::profile();
        let mut bots = bots(&MIXED);
        let mut state = scenario.initial.clone();
        let (mut proposed, mut rejected) = (0usize, 0usize);
        let mut rejections_per_action: BTreeMap<String, usize> = BTreeMap::new();
        let mut longest_streak = 0usize;
        let mut previous: BTreeMap<FactionId, Vec<Action>> = BTreeMap::new();
        let mut streak: BTreeMap<FactionId, usize> = BTreeMap::new();

        for _ in 0..300 {
            if state.status == GameStatus::Concluded {
                break;
            }
            let tick = state.tick;
            let mut batch = Vec::new();
            for bot in &mut bots {
                let actor = bot.faction_id().clone();
                let view = WorldViewBuilder::build_with_profile(
                    &state,
                    &scenario.adjacency,
                    &actor,
                    &[],
                    &profile,
                )
                .expect("seated faction");
                let response = bot.decide(&view);
                // Asked again on the same view (a negotiation round, then the
                // action phase): the same answer.
                assert_eq!(
                    bot.decide(&view),
                    response,
                    "seed {seed} tick {tick} {actor}"
                );

                let turned_down: Vec<Action> = response
                    .actions
                    .iter()
                    .filter(|a| {
                        !validate(&state, &actor, a, &profile, &scenario.network).is_valid()
                    })
                    .cloned()
                    .collect();
                proposed += response.actions.len();
                rejected += turned_down.len();
                for action in &turned_down {
                    let key = serde_json::to_string(action).unwrap();
                    *rejections_per_action.entry(key).or_default() += 1;
                }
                // Consecutive ticks on which the very same rejected set returns.
                let run = if !turned_down.is_empty() && previous.get(&actor) == Some(&turned_down) {
                    streak.get(&actor).copied().unwrap_or(1) + 1
                } else {
                    usize::from(!turned_down.is_empty())
                };
                longest_streak = longest_streak.max(run);
                streak.insert(actor.clone(), run);
                previous.insert(actor.clone(), turned_down);

                for (order, action) in (0u32..).zip(response.actions.into_iter().filter(|a| {
                    validate(&state, &actor, a, &profile, &scenario.network).is_valid()
                })) {
                    batch.push(stellar_engine::resolve::SubmittedAction::new(
                        actor.clone(),
                        action,
                        order,
                    ));
                }
            }
            let resolved = stellar_engine::resolve::Resolver::resolve_result(
                state,
                &batch,
                &profile,
                scenario.initial.game_seed,
                &scenario.network,
            );
            state = if resolved.state.status == GameStatus::Concluded {
                resolved.state
            } else {
                resolved.state.with_tick(tick + 1)
            };
        }

        println!(
            "seed {seed}: {rejected} of {proposed} proposals rejected, longest streak \
             {longest_streak}"
        );
        // A rejected action is retried on the next tick and then backs off.
        assert!(
            longest_streak <= 2,
            "seed {seed}: the same rejected actions {longest_streak} ticks in a row"
        );
        // 300 ticks under the backoff schedule allow at most 10 tries each.
        for (action, n) in &rejections_per_action {
            assert!(*n <= 10, "seed {seed}: {action} rejected {n} times");
        }
        assert!(
            rejected * 20 <= proposed.max(1),
            "seed {seed}: {rejected} of {proposed} proposals rejected"
        );
    }
}
