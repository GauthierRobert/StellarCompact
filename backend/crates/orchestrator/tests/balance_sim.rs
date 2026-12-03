//! Bot-vs-bot balance simulation (game-design 08, "Measured balance").
//!
//! Plays whole matches between the scripted bots on the shipped balance
//! profiles, from the profile's starter stockpile, and checks loose envelopes:
//! matches end, economies neither collapse nor explode, no bot kind sweeps,
//! the bots do not nag the validator, and every tick's state is strictly valid.
//!
//! The light sweep always runs. The heavy sweep is `#[ignore]`d:
//!
//! ```text
//! cargo test -p stellar-orchestrator --release --test balance_sim -- --ignored --nocapture
//! ```
//!
//! prints the tables recorded in `docs/game-design/08-balance-coherence-notes.md`.

mod common;

use std::collections::BTreeMap;

use common::scenarios::frontier;
use stellar_engine::config::BalanceProfile;
use stellar_engine::resolve::{PublicEvent, Resolver, SubmittedAction, VictoryEvaluation};
use stellar_engine::state::{FactionId, GameStatus};
use stellar_engine::validation::validator::validate;
use stellar_orchestrator::sovereign::{AggressiveScriptedSovereign, ScriptedSovereign, Sovereign};
use stellar_orchestrator::view::WorldViewBuilder;

/// `S` = [`ScriptedSovereign`], `A` = [`AggressiveScriptedSovereign`].
type Lineup = &'static str;

#[derive(Debug, Default, Clone)]
struct Stats {
    ticks: usize,
    concluded: bool,
    /// Bot kind (`S` / `A`) of each winner.
    winners: Vec<char>,
    events: BTreeMap<String, usize>,
    actions: BTreeMap<String, usize>,
    proposed: usize,
    rejected: usize,
    rejections: BTreeMap<String, usize>,
    /// Largest single stockpile any faction held at any tick.
    peak_stockpile: f64,
    /// Summed Energy + Minerals + Food of the living factions at the end,
    /// per living faction.
    final_wealth: f64,
    eliminated: usize,
    peak_fleets: usize,
    /// How the match ended: `domination`, `prestige` (the Influence
    /// condition), `last standing`, `hard limit`, or `tick budget` when it
    /// did not conclude.
    ended_by: &'static str,
    /// Systems held by each seat at the end, then `/ total`.
    holdings: String,
}

fn seats(n: usize) -> Vec<FactionId> {
    (0..n).map(|i| FactionId::new(format!("f{i}"))).collect()
}

fn event_name(event: &PublicEvent) -> String {
    let debug = format!("{event:?}");
    debug
        .split([' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn simulate(lineup: Lineup, seed: i64, profile: &BalanceProfile, max_ticks: usize) -> Stats {
    let ids = seats(lineup.len());
    let scenario = frontier(seed, 2, &ids);
    let mut state = scenario.initial.clone();
    for faction in state.factions.values_mut() {
        faction.stockpiles = profile.progression.starter_stockpile;
    }
    let kinds: BTreeMap<FactionId, char> = ids.iter().cloned().zip(lineup.chars()).collect();
    let mut bots: Vec<Box<dyn Sovereign>> = ids
        .iter()
        .map(|id| -> Box<dyn Sovereign> {
            match kinds[id] {
                'S' => Box::new(ScriptedSovereign::new(id.clone())),
                _ => Box::new(AggressiveScriptedSovereign::new(id.clone())),
            }
        })
        .collect();

    let mut stats = Stats::default();
    for _ in 0..max_ticks {
        let tick = state.tick;
        let mut batch = Vec::new();
        for bot in &mut bots {
            let actor = bot.faction_id().clone();
            let view = WorldViewBuilder::build_with_profile(
                &state,
                &scenario.adjacency,
                &actor,
                &[],
                profile,
            )
            .expect("seated faction");
            let response = bot.decide(&view);
            assert_eq!(
                bot.decide(&view),
                response,
                "{lineup} seed {seed} tick {tick}"
            );
            let mut order = 0u32;
            for action in response.actions {
                stats.proposed += 1;
                let name = action.type_name().to_owned();
                let verdict = validate(&state, &actor, &action, profile, &scenario.network);
                if std::env::var_os("BALANCE_TRACE").is_some() && !verdict.is_valid() {
                    println!("{lineup} seed {seed} tick {tick} {actor}: {action:?} -> {verdict:?}");
                }
                if verdict.is_valid() {
                    *stats.actions.entry(name).or_default() += 1;
                    batch.push(SubmittedAction::new(actor.clone(), action, order));
                    order += 1;
                } else {
                    stats.rejected += 1;
                    *stats.rejections.entry(name).or_default() += 1;
                }
            }
        }
        let audit = Resolver::resolve_audited(
            state,
            &batch,
            profile,
            scenario.initial.game_seed,
            &scenario.network,
        );
        let resolved = audit.result;
        resolved
            .state
            .validate_strict()
            .unwrap_or_else(|e| panic!("{lineup} seed {seed} tick {tick}: {e}"));
        stats.ticks += 1;
        for event in &resolved.events {
            *stats.events.entry(event_name(event)).or_default() += 1;
            if let PublicEvent::VictoryAchieved { winner, .. } = event {
                stats.winners.push(kinds[winner]);
            }
            if matches!(event, PublicEvent::FactionEliminated { .. }) {
                stats.eliminated += 1;
            }
        }
        for faction in resolved.state.factions.values() {
            let s = faction.stockpiles;
            for amount in [s.energy, s.minerals, s.food, s.tech, s.influence] {
                assert!(amount.is_finite() && amount >= 0.0, "{lineup} seed {seed}");
                stats.peak_stockpile = stats.peak_stockpile.max(amount);
            }
        }
        stats.peak_fleets = stats.peak_fleets.max(resolved.state.fleets.len());
        if std::env::var_os("BALANCE_TRACE").is_some() && tick % 25 == 0 {
            for faction in resolved.state.factions.values() {
                let st = faction.stockpiles;
                let owned: Vec<_> = resolved
                    .state
                    .systems
                    .values()
                    .filter(|sys| sys.is_owned_by(&faction.id))
                    .collect();
                let pop: i64 = owned.iter().map(|sys| sys.population).sum();
                let buildings: usize = owned
                    .iter()
                    .flat_map(|sys| sys.planets.iter())
                    .map(|p| p.buildings.len())
                    .sum();
                let ships: i32 = resolved
                    .state
                    .fleets
                    .values()
                    .filter(|f| f.owner == faction.id)
                    .flat_map(|f| f.ships.iter())
                    .map(|sh| sh.count)
                    .sum();
                println!(
                    "t{tick} {}{} E{:.0} M{:.0} F{:.0} T{:.0} I{:.0} sys{} pop{pop} bld{buildings} ships{ships}",
                    faction.id,
                    kinds[&faction.id],
                    st.energy,
                    st.minerals,
                    st.food,
                    st.tech,
                    st.influence,
                    owned.len()
                );
            }
        }
        if resolved.state.status == GameStatus::Concluded {
            stats.concluded = true;
            let alive = resolved
                .state
                .factions
                .keys()
                .filter(|f| !VictoryEvaluation::is_eliminated(&resolved.state, f))
                .count();
            stats.ended_by = if alive == 1 {
                "last standing"
            } else if tick >= i64::from(profile.victory.hard_tick_limit) {
                "hard limit"
            } else {
                // Which condition: the winners hold the domination share, or
                // they won on Influence (the alternate condition).
                let held = resolved
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        PublicEvent::VictoryAchieved { winner, .. } => Some(
                            resolved
                                .state
                                .systems
                                .values()
                                .filter(|s| s.is_owned_by(winner))
                                .count(),
                        ),
                        _ => None,
                    })
                    .sum::<usize>();
                let share = held as f64 / resolved.state.systems.len().max(1) as f64;
                if share >= profile.victory.domination.system_pct {
                    "domination"
                } else {
                    "prestige"
                }
            };
            state = resolved.state;
            break;
        }
        state = resolved.state.with_tick(tick + 1);
    }
    let living: Vec<_> = state
        .factions
        .values()
        .filter(|f| state.systems.values().any(|s| s.is_owned_by(&f.id)))
        .collect();
    if !stats.concluded {
        stats.ended_by = "tick budget";
    }
    stats.holdings = format!(
        "{}/{}",
        ids.iter()
            .map(|id| {
                let n = state.systems.values().filter(|s| s.is_owned_by(id)).count();
                format!("{}{n}", kinds[id])
            })
            .collect::<Vec<_>>()
            .join(" "),
        state.systems.len()
    );
    stats.final_wealth = living
        .iter()
        .map(|f| f.stockpiles.energy + f.stockpiles.minerals + f.stockpiles.food)
        .sum::<f64>()
        / (living.len().max(1) as f64);
    stats
}

#[derive(Default)]
struct Sweep {
    matches: Vec<(String, Stats)>,
}

impl Sweep {
    fn run(&mut self, profile: &BalanceProfile, lineups: &[Lineup], seeds: &[i64], ticks: usize) {
        for lineup in lineups {
            for seed in seeds {
                let stats = simulate(lineup, *seed, profile, ticks);
                self.matches
                    .push((format!("{} {lineup} seed {seed}", profile.name), stats));
            }
        }
    }

    fn ended_by(&self, how: &str) -> usize {
        self.matches
            .iter()
            .filter(|(_, s)| s.ended_by == how)
            .count()
    }

    fn total(&self, pick: impl Fn(&Stats) -> &BTreeMap<String, usize>) -> BTreeMap<String, usize> {
        let mut sum = BTreeMap::new();
        for (_, stats) in &self.matches {
            for (key, n) in pick(stats) {
                *sum.entry(key.clone()).or_default() += n;
            }
        }
        sum
    }

    fn report(&self) {
        println!(
            "| match | ticks | ended by | winner | eliminated | systems held | wealth/faction | peak stockpile | rejected/proposed |"
        );
        println!("|---|---|---|---|---|---|---|---|---|");
        for (label, s) in &self.matches {
            println!(
                "| {label} | {} | {} | {} | {} | {} | {:.0} | {:.0} | {}/{} |",
                s.ticks,
                s.ended_by,
                s.winners.iter().collect::<String>(),
                s.eliminated,
                s.holdings,
                s.final_wealth,
                s.peak_stockpile,
                s.rejected,
                s.proposed
            );
        }
        let mut lengths: Vec<usize> = self.matches.iter().map(|(_, s)| s.ticks).collect();
        lengths.sort_unstable();
        let pct = |p: usize| lengths[(lengths.len() - 1) * p / 100];
        println!(
            "match length: min {} / p25 {} / median {} / p75 {} / max {}",
            pct(0),
            pct(25),
            pct(50),
            pct(75),
            pct(100)
        );
        let mut wins: BTreeMap<char, usize> = BTreeMap::new();
        for (_, s) in &self.matches {
            for kind in &s.winners {
                *wins.entry(*kind).or_default() += 1;
            }
        }
        println!("wins by bot kind: {wins:?}");
        let mut endings: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, s) in &self.matches {
            *endings.entry(s.ended_by).or_default() += 1;
        }
        println!("endings: {endings:?}");
        println!("events:     {:?}", self.total(|s| &s.events));
        println!("actions:    {:?}", self.total(|s| &s.actions));
        println!("rejections: {:?}", self.total(|s| &s.rejections));
    }

    /// The envelopes every sweep must stay inside. Deliberately loose: they
    /// catch a broken economy or a runaway bot, not a tuning nudge.
    fn assert_envelopes(&self, hard_limit: usize) {
        let (mut proposed, mut rejected) = (0usize, 0usize);
        for (label, s) in &self.matches {
            assert!(
                s.concluded,
                "{label}: did not conclude in {} ticks",
                s.ticks
            );
            assert!(s.ticks <= hard_limit + 1, "{label}: {} ticks", s.ticks);
            assert!(s.ticks >= 30, "{label}: over in {} ticks", s.ticks);
            // Economies grow, but not without bound.
            assert!(s.final_wealth >= 50.0, "{label}: wealth {}", s.final_wealth);
            assert!(
                s.peak_stockpile <= 50_000.0,
                "{label}: {}",
                s.peak_stockpile
            );
            assert!(s.peak_fleets <= 64, "{label}: {} fleets", s.peak_fleets);
            proposed += s.proposed;
            rejected += s.rejected;
        }
        // The bots know the price list: (almost) nothing they propose bounces.
        assert!(
            rejected * 100 <= proposed,
            "{rejected} of {proposed} proposals rejected"
        );
    }
}

/// A handful of matches on every `cargo test`.
#[test]
fn light_sweep_stays_inside_the_envelopes() {
    let profile = BalanceProfile::small_default();
    let small_limit = usize::try_from(profile.victory.hard_tick_limit).unwrap();
    let mut sweep = Sweep::default();
    let lineups: Vec<Lineup> = std::env::var("BALANCE_LINEUP").map_or_else(
        |_| vec!["SASA", "SSSS", "AASSA"],
        |one| vec![Box::leak(one.into_boxed_str()) as Lineup],
    );
    sweep.run(&profile, &lineups, &[7, 99], 520);
    sweep.report();
    sweep.assert_envelopes(small_limit);
    // A small match is decided by a victory condition, not by the clock.
    let on_the_clock = sweep.ended_by("hard limit");
    assert!(
        on_the_clock * 3 <= sweep.matches.len(),
        "{on_the_clock} of {} matches ran to the hard limit",
        sweep.matches.len()
    );
    let events = sweep.total(|s| &s.events);
    let actions = sweep.total(|s| &s.actions);
    for event in [
        "ColonyFounded",
        "TechUnlocked",
        "TreatySigned",
        "WarDeclared",
    ] {
        assert!(events.contains_key(event), "no {event}: {events:?}");
    }
    for action in [
        "Build",
        "BuildFleet",
        "Colonize",
        "Research",
        "EstablishRoute",
    ] {
        assert!(actions.contains_key(action), "no {action}: {actions:?}");
    }
}

/// The full sweep behind the tables in game-design 08.
#[test]
#[ignore = "heavy: run with --release -- --ignored --nocapture"]
fn heavy_sweep_prints_the_balance_tables() {
    let lineups: [Lineup; 8] = [
        "SASA", "ASAS", "SSSS", "AAAA", "SSAA", "SASAS", "AASSA", "SASASA",
    ];
    let seeds = [7, 99, 20_260_517, 31_337, 424_242];
    let small = BalanceProfile::small_default();
    let small_limit = usize::try_from(small.victory.hard_tick_limit).unwrap();
    let mut sweep = Sweep::default();
    sweep.run(&small, &lineups, &seeds, 520);
    println!("## small-default");
    sweep.report();
    sweep.assert_envelopes(small_limit);
    // The targets of game-design 08, "Measured balance": at least three
    // matches in four are decided by a victory condition, none in a rush.
    let on_the_clock = sweep.ended_by("hard limit");
    assert!(
        on_the_clock * 4 <= sweep.matches.len(),
        "{on_the_clock} matches ran to the hard limit"
    );
    let shortest = sweep.matches.iter().map(|(_, s)| s.ticks).min();
    assert!(
        shortest >= Some(100),
        "a match was over in {shortest:?} ticks"
    );

    let large = BalanceProfile::large_persistent();
    let mut long = Sweep::default();
    long.run(&large, &["SASA", "SSAA", "SASASA"], &seeds[..2], 2_000);
    println!("## large-persistent (first 2000 ticks)");
    long.report();
}
