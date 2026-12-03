//! Bot-vs-bot balance simulation (game-design 08 §10, "Measured balance").
//!
//! Plays whole matches between the scripted bots **on the maps the server
//! creates**: every match is laid out by [`stellar_orchestrator::bootstrap`] —
//! the function the match service calls — from `(seed, galaxy shape, seat count,
//! profile, size)`, started as the service starts it, and resolved by the same
//! validator and resolver. Nothing here is a test-only map or a test-only
//! stockpile. (`stellar-server/tests/matches_live.rs` plays two of these matches
//! through the real service and gets the same lengths.)
//!
//! The sweep covers every seat count the server accepts (2–8), all-builder
//! (what the server seats by default), all-aggressor and mixed lineups, and
//! checks the pacing targets: matches are decided by a victory condition
//! rather than the hard tick limit, neither in a rush nor in a stall, no bot
//! kind sweeps, the bots never nag the validator, economies stay bounded and
//! every tick's state is strictly valid.
//!
//! The light sweep always runs. The heavy sweep is `#[ignore]`d:
//!
//! ```text
//! cargo test -p stellar-orchestrator --release --test balance_sim -- --ignored --nocapture
//! ```
//!
//! prints the tables recorded in `docs/game-design/08-balance-coherence-notes.md`
//! and asserts the targets. Tuning aids (environment, heavy sweep only):
//!
//! | variable | effect |
//! |---|---|
//! | `BALANCE_SET=a.b=1,c.d=2` | override profile numbers without editing the JSON |
//! | `BALANCE_SEEDS=1,2,3` | other seeds than the recorded five |
//! | `BALANCE_LINEUP=SASA` | only this lineup (`S` builder, `A` aggressor) |
//! | `BALANCE_SEATS=2,3` | only these seat counts |
//! | `BALANCE_SIZE=MEDIUM` | another size for the first table |
//! | `BALANCE_ONLY_DEFAULT=1` | stop after the first table |
//! | `BALANCE_NO_ASSERT=1` | print, do not assert the targets |
//! | `BALANCE_BRIEF=1` | leave the per-match rows out of the tables |
//! | `BALANCE_SPLIT=1` | under the mixed-lineup table, the winners' bot kind per ending |
//! | `BALANCE_TRACE=1` | print the map, rejected proposals and a faction ledger every 25 ticks |
//! | `BALANCE_TRACE_EVENTS=1` | print every public event but tech and trade |

use std::collections::BTreeMap;

use stellar_engine::config::BalanceProfile;
use stellar_engine::resolve::{PublicEvent, Resolver, SubmittedAction, VictoryEvaluation};
use stellar_engine::state::{FactionId, GameStatus};
use stellar_engine::validation::validator::validate;
use stellar_galaxy::GalaxyShape;
use stellar_orchestrator::bootstrap::{self, GalaxySize};
use stellar_orchestrator::sovereign::{AggressiveScriptedSovereign, ScriptedSovereign, Sovereign};
use stellar_orchestrator::view::WorldViewBuilder;

/// `S` = [`ScriptedSovereign`], `A` = [`AggressiveScriptedSovereign`].
type Lineup = &'static str;

/// The server's seat range.
const SEATS: std::ops::RangeInclusive<usize> = bootstrap::MIN_FACTIONS..=bootstrap::MAX_FACTIONS;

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
    /// A prestige win by reaching `victory.economic.influenceTarget` itself
    /// (not by the timed Influence lead).
    by_target: bool,
}

fn event_name(event: &PublicEvent) -> String {
    let debug = format!("{event:?}");
    debug
        .split([' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// One match as the server creates it: `bootstrap::build_in` with these inputs.
#[derive(Debug, Clone, Copy)]
struct Setup {
    lineup: Lineup,
    seed: i64,
    size: GalaxySize,
    shape: GalaxyShape,
}

fn simulate(setup: Setup, profile: &BalanceProfile, max_ticks: usize) -> Stats {
    let Setup {
        lineup,
        seed,
        size,
        shape,
    } = setup;
    let ids = bootstrap::faction_ids(lineup.len());
    let boot = bootstrap::build_in(seed, shape, lineup.len(), profile, size)
        .unwrap_or_else(|e| panic!("{lineup} seed {seed} {size:?} {shape}: {e}"));
    let scene = boot.scene;
    // The server's `start`: CREATED -> RUNNING, nothing else.
    let mut state = boot.state;
    state.status = GameStatus::Running;
    let game_seed = state.game_seed;
    if std::env::var_os("BALANCE_TRACE").is_some() {
        for system in state.systems.values() {
            println!(
                "map {} {:?} planets {} lanes {:?}",
                system.id,
                system.owner.as_ref().map(|o| o.as_str()),
                system.planets.len(),
                scene
                    .network
                    .lanes_from(&system.id)
                    .map(|(to, len)| (to.as_str(), len))
                    .collect::<Vec<_>>()
            );
        }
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
                &scene.adjacency,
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
                let verdict = validate(&state, &actor, &action, profile, &scene.network);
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
        let audit = Resolver::resolve_audited(state, &batch, profile, game_seed, &scene.network);
        let resolved = audit.result;
        resolved
            .state
            .validate_strict()
            .unwrap_or_else(|e| panic!("{lineup} seed {seed} tick {tick}: {e}"));
        stats.ticks += 1;
        for event in &resolved.events {
            if std::env::var_os("BALANCE_TRACE_EVENTS").is_some()
                && !matches!(
                    event,
                    PublicEvent::TechUnlocked { .. } | PublicEvent::TradeCompleted { .. }
                )
            {
                println!("t{tick} {event:?}");
            }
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
        if std::env::var_os("BALANCE_TRACE").is_some()
            && (tick % 25 == 0
                || (tick < 60
                    && tick % 3 == 0
                    && std::env::var_os("BALANCE_TRACE_EARLY").is_some()))
        {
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
                // Which condition: the winners hold the domination share (the
                // discounted one for a faction on its own), or they won on
                // Influence (the alternate condition).
                let winners: Vec<&FactionId> = resolved
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        PublicEvent::VictoryAchieved { winner, .. } => Some(winner),
                        _ => None,
                    })
                    .collect();
                let held = resolved
                    .state
                    .systems
                    .values()
                    .filter(|s| winners.iter().any(|w| s.is_owned_by(w)))
                    .count();
                let share = held as f64 / resolved.state.systems.len().max(1) as f64;
                let needed = if winners.len() > 1 {
                    profile.victory.domination.system_pct
                } else {
                    profile.victory.domination.share_for(ids.len())
                };
                if share >= needed {
                    "domination"
                } else {
                    let target = profile.victory.economic.influence_target;
                    stats.by_target = winners.iter().any(|winner| {
                        resolved
                            .state
                            .factions
                            .get(*winner)
                            .is_some_and(|f| f.stockpiles.influence >= target)
                    });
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

/// `profile` with the overrides of `BALANCE_SET` applied: a tuning aid, e.g.
/// `BALANCE_SET='victory.economic.orTopMinShare=0.4,bootstrap.neutralsPerFaction.small=4'`
/// tries numbers without editing the shipped JSON. Unset, the profile is returned as is.
fn tuned(profile: BalanceProfile) -> BalanceProfile {
    let Ok(overrides) = std::env::var("BALANCE_SET") else {
        return profile;
    };
    let mut json = serde_json::to_value(&profile).expect("profile serialises");
    for assignment in overrides.split(',').filter(|a| !a.trim().is_empty()) {
        let (path, value) = assignment.split_once('=').expect("path=value");
        let pointer = format!("/{}", path.trim().replace('.', "/"));
        let slot = json
            .pointer_mut(&pointer)
            .unwrap_or_else(|| panic!("BALANCE_SET: no such profile number '{path}'"));
        *slot = serde_json::from_str(value.trim()).expect("a JSON value");
    }
    BalanceProfile::from_json(&json.to_string()).expect("overridden profile is valid")
}

/// The lineups played at one seat count: all builders (what the server seats by default),
/// all aggressors, the two alternations and, from four seats, builders then aggressors.
fn lineups(seats: usize) -> Vec<Lineup> {
    let make = |kind: &dyn Fn(usize) -> char| -> Lineup {
        Box::leak((0..seats).map(kind).collect::<String>().into_boxed_str())
    };
    let mut all = vec![
        make(&|_| 'S'),
        make(&|_| 'A'),
        make(&|i| if i % 2 == 0 { 'S' } else { 'A' }),
        make(&|i| if i % 2 == 0 { 'A' } else { 'S' }),
    ];
    if seats >= 4 {
        all.push(make(&|i| if i < seats / 2 { 'S' } else { 'A' }));
    }
    all
}

/// True iff the lineup seats both bot kinds.
fn is_mixed(lineup: Lineup) -> bool {
    lineup.contains('S') && lineup.contains('A')
}

fn is_victory(ended_by: &str) -> bool {
    matches!(ended_by, "domination" | "prestige" | "last standing")
}

struct Played {
    setup: Setup,
    stats: Stats,
}

impl Played {
    fn label(&self) -> String {
        let Setup {
            lineup,
            seed,
            size,
            shape,
        } = self.setup;
        format!("{lineup} {} {shape} seed {seed}", size.name())
    }
}

#[derive(Default)]
struct Sweep {
    matches: Vec<Played>,
}

impl Sweep {
    fn run(
        &mut self,
        profile: &BalanceProfile,
        seats: impl IntoIterator<Item = usize>,
        seeds: &[i64],
        size: GalaxySize,
        shape: GalaxyShape,
        ticks: usize,
    ) {
        let only = std::env::var("BALANCE_LINEUP").ok();
        let only_seats: Option<Vec<usize>> = std::env::var("BALANCE_SEATS")
            .ok()
            .map(|list| list.split(',').map(|n| n.parse().unwrap()).collect());
        let mut setups = Vec::new();
        for n in seats {
            if only_seats.as_ref().is_some_and(|wanted| !wanted.contains(&n)) {
                continue;
            }
            for lineup in lineups(n) {
                if only.as_deref().is_some_and(|one| one != lineup) {
                    continue;
                }
                for seed in seeds {
                    setups.push(Setup {
                        lineup,
                        seed: *seed,
                        size,
                        shape,
                    });
                }
            }
        }
        // Matches are independent and each one is deterministic: play them on
        // every core, report them in the order above.
        let workers = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut played: Vec<(usize, Stats)> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers.min(setups.len()).max(1))
                .map(|_| {
                    scope.spawn(|| {
                        let mut done = Vec::new();
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(setup) = setups.get(i) else {
                                break done;
                            };
                            done.push((i, simulate(*setup, profile, ticks)));
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().expect("a match panicked"))
                .collect()
        });
        played.sort_by_key(|(i, _)| *i);
        self.matches.extend(
            played
                .into_iter()
                .map(|(i, stats)| Played {
                    setup: setups[i],
                    stats,
                }),
        );
    }

    fn of_seats(&self, seats: usize) -> Vec<&Played> {
        self.matches
            .iter()
            .filter(|m| m.setup.lineup.len() == seats)
            .collect()
    }

    fn total(&self, pick: impl Fn(&Stats) -> &BTreeMap<String, usize>) -> BTreeMap<String, usize> {
        let mut sum = BTreeMap::new();
        for played in &self.matches {
            for (key, n) in pick(&played.stats) {
                *sum.entry(key.clone()).or_default() += n;
            }
        }
        sum
    }

    fn wins(&self) -> BTreeMap<char, usize> {
        let mut wins = BTreeMap::new();
        for played in &self.matches {
            for kind in &played.stats.winners {
                *wins.entry(*kind).or_default() += 1;
            }
        }
        wins
    }

    /// One row per seat count: how its matches ended and how long they ran.
    /// With `mixed_only`, only the lineups that seat both bot kinds.
    fn report_by_seats(&self, mixed_only: bool) {
        println!(
            "| seats | matches | by victory | domination | prestige (by target) | last standing | hard limit | ticks min / median / max | wins S / A |"
        );
        println!("|---|---|---|---|---|---|---|---|---|");
        for seats in SEATS {
            let played: Vec<&Played> = self
                .of_seats(seats)
                .into_iter()
                .filter(|m| !mixed_only || is_mixed(m.setup.lineup))
                .collect();
            if played.is_empty() {
                continue;
            }
            let count = |how: &str| played.iter().filter(|m| m.stats.ended_by == how).count();
            let decided = played
                .iter()
                .filter(|m| is_victory(m.stats.ended_by))
                .count();
            let mut lengths: Vec<usize> = played.iter().map(|m| m.stats.ticks).collect();
            lengths.sort_unstable();
            let won = |kind: char| {
                played
                    .iter()
                    .flat_map(|m| &m.stats.winners)
                    .filter(|k| **k == kind)
                    .count()
            };
            if mixed_only && std::env::var_os("BALANCE_SPLIT").is_some() {
                let by = |how: &str, kind: char| {
                    played
                        .iter()
                        .filter(|m| m.stats.ended_by == how)
                        .flat_map(|m| &m.stats.winners)
                        .filter(|k| **k == kind)
                        .count()
                };
                println!(
                    "  {seats} seats: domination S {} / A {}; prestige S {} / A {}; hard limit S {} / A {}",
                    by("domination", 'S'),
                    by("domination", 'A'),
                    by("prestige", 'S'),
                    by("prestige", 'A'),
                    by("hard limit", 'S'),
                    by("hard limit", 'A'),
                );
            }
            println!(
                "| {seats} | {} | {decided} ({:.0} %) | {} | {} ({}) | {} | {} | {} / {} / {} | {} / {} |",
                played.len(),
                100.0 * decided as f64 / played.len() as f64,
                count("domination"),
                count("prestige"),
                played.iter().filter(|m| m.stats.by_target).count(),
                count("last standing"),
                count("hard limit") + count("tick budget"),
                lengths[0],
                lengths[(lengths.len() - 1) / 2],
                lengths[lengths.len() - 1],
                won('S'),
                won('A'),
            );
        }
    }

    fn report(&self) {
        println!(
            "| match | ticks | ended by | winner | eliminated | systems held | wealth/faction | peak stockpile | rejected/proposed |"
        );
        println!("|---|---|---|---|---|---|---|---|---|");
        let brief = std::env::var_os("BALANCE_BRIEF").is_some();
        for played in self.matches.iter().filter(|_| !brief) {
            let s = &played.stats;
            println!(
                "| {} | {} | {} | {} | {} | {} | {:.0} | {:.0} | {}/{} |",
                played.label(),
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
        println!();
        self.report_by_seats(false);
        println!();
        println!("mixed lineups only:");
        self.report_by_seats(true);
        println!();
        let mut lengths: Vec<usize> = self.matches.iter().map(|m| m.stats.ticks).collect();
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
        println!("wins by bot kind: {:?}", self.wins());
        let mut endings: BTreeMap<&str, usize> = BTreeMap::new();
        for played in &self.matches {
            *endings.entry(played.stats.ended_by).or_default() += 1;
        }
        println!("endings: {endings:?}");
        println!("events:     {:?}", self.total(|s| &s.events));
        println!("actions:    {:?}", self.total(|s| &s.actions));
        println!("rejections: {:?}", self.total(|s| &s.rejections));
    }

    /// The envelopes every sweep must stay inside whatever the profile: a
    /// match ends, economies neither collapse nor explode, the bots never nag
    /// the validator.
    fn assert_envelopes(&self, hard_limit: usize, peak_cap: f64) {
        for played in &self.matches {
            let (label, s) = (played.label(), &played.stats);
            assert!(s.ticks <= hard_limit + 1, "{label}: {} ticks", s.ticks);
            assert!(s.final_wealth >= 50.0, "{label}: wealth {}", s.final_wealth);
            assert!(
                s.peak_stockpile <= peak_cap,
                "{label}: {}",
                s.peak_stockpile
            );
            assert!(s.peak_fleets <= 64, "{label}: {} fleets", s.peak_fleets);
            // The bots know the price list and the rules: nothing they propose bounces.
            assert_eq!(s.rejected, 0, "{label}: {:?}", s.rejections);
        }
    }

    /// The pacing targets of game-design 08 §10 for a profile that is meant to
    /// be decided: at every seat count at least three matches in four end by
    /// a victory condition, none in a rush, and the median length is in the
    /// band.
    fn assert_paced(&self, earliest: usize, median: std::ops::RangeInclusive<usize>) {
        for seats in SEATS {
            let played = self.of_seats(seats);
            if played.is_empty() {
                continue;
            }
            for m in &played {
                assert!(m.stats.concluded, "{}: did not conclude", m.label());
                assert!(
                    m.stats.ticks >= earliest,
                    "{}: over in {} ticks",
                    m.label(),
                    m.stats.ticks
                );
            }
            let decided = played
                .iter()
                .filter(|m| is_victory(m.stats.ended_by))
                .count();
            assert!(
                decided * 4 >= played.len() * 3,
                "{seats} seats: only {decided} of {} matches ended by a victory condition",
                played.len()
            );
            let mut lengths: Vec<usize> = played.iter().map(|m| m.stats.ticks).collect();
            lengths.sort_unstable();
            let mid = lengths[(lengths.len() - 1) / 2];
            assert!(
                median.contains(&mid),
                "{seats} seats: median length {mid} outside {median:?}"
            );
        }
    }

    /// No bot kind takes more than `max_pct` percent of the wins.
    fn assert_no_kind_sweeps(&self, max_pct: usize) {
        let wins = self.wins();
        let total: usize = wins.values().sum();
        for (kind, won) in &wins {
            assert!(
                won * 100 <= total * max_pct,
                "bot kind {kind} won {won} of {total}"
            );
        }
    }
}

const EVENT_KINDS: [&str; 17] = [
    "AllianceFormed",
    "BattleResolved",
    "ColonyFounded",
    "FactionEliminated",
    "FirstContact",
    "PlanetTerraformed",
    "RouteBlockaded",
    "RouteEstablished",
    "RouteRaided",
    "SystemCaptured",
    "TechUnlocked",
    "TradeCompleted",
    "TreatyBroken",
    "TreatySigned",
    "VictoryAchieved",
    "VictoryImminent",
    "WarDeclared",
];

/// A handful of real matches on every `cargo test`: the duel and the four-seat
/// match, every lineup, two seeds.
#[test]
fn light_sweep_stays_inside_the_envelopes() {
    let profile = BalanceProfile::small_default();
    let limit = usize::try_from(profile.victory.hard_tick_limit).unwrap();
    let size = GalaxySize::of_profile(&profile);
    let mut sweep = Sweep::default();
    sweep.run(
        &profile,
        [2, 4],
        &[7, 99],
        size,
        GalaxyShape::SMALL,
        limit + 20,
    );
    sweep.report();
    sweep.assert_envelopes(limit, 50_000.0);
    // Decided by a victory condition, not by the clock, at both seat counts.
    // The median band is looser than the heavy sweep's 150..=350: eight duels
    // are a small sample (their median is 144 here, 168 over the five seeds).
    sweep.assert_paced(100, 120..=350);
    let events = sweep.total(|s| &s.events);
    let actions = sweep.total(|s| &s.actions);
    for event in [
        "ColonyFounded",
        "TechUnlocked",
        "TreatySigned",
        "WarDeclared",
        "VictoryImminent",
        "VictoryAchieved",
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

/// The full sweep behind the tables in game-design 08 §10, and its targets.
#[test]
#[ignore = "heavy: run with --release -- --ignored --nocapture"]
fn heavy_sweep_prints_the_balance_tables() {
    let seeds: Vec<i64> = std::env::var("BALANCE_SEEDS").map_or_else(
        |_| vec![7, 99, 20_260_517, 31_337, 424_242],
        |list| list.split(',').map(|s| s.parse().unwrap()).collect(),
    );
    let check = std::env::var_os("BALANCE_NO_ASSERT").is_none();
    let small = tuned(BalanceProfile::small_default());
    let limit = usize::try_from(small.victory.hard_tick_limit).unwrap();
    let default_size = std::env::var("BALANCE_SIZE").map_or_else(
        |_| GalaxySize::of_profile(&small),
        |name| GalaxySize::from_name(&name).expect("a size name"),
    );

    // The match the server creates when asked for nothing but a seat count.
    let mut sweep = Sweep::default();
    sweep.run(
        &small,
        SEATS,
        &seeds,
        default_size,
        GalaxyShape::SMALL,
        limit + 20,
    );
    println!(
        "## small-default, {} (default size), small galaxy",
        default_size.name()
    );
    sweep.report();
    if check {
        sweep.assert_envelopes(limit, 50_000.0);
        // The targets of game-design 08 §10: at every seat count at least
        // three matches in four are decided by a victory condition, none
        // before tick 100, median length within 150..=350; no bot kind above
        // 65 % of the wins; every event kind occurs.
        sweep.assert_paced(100, 150..=350);
        sweep.assert_no_kind_sweeps(65);
        let events = sweep.total(|s| &s.events);
        for kind in EVENT_KINDS {
            assert!(events.contains_key(kind), "no {kind}: {events:?}");
        }
    }
    if std::env::var_os("BALANCE_ONLY_DEFAULT").is_some() {
        return;
    }

    // The other sizes and two bigger galaxies: sane, not tuned to the targets.
    let others = GalaxySize::ALL
        .into_iter()
        .filter(|size| *size != default_size)
        .map(|size| (size, GalaxyShape::SMALL))
        .chain([GalaxyShape::MEDIUM, GalaxyShape::COLOSSAL].map(|shape| (default_size, shape)));
    for (size, shape) in others {
        let mut other = Sweep::default();
        other.run(&small, SEATS, &seeds[..2], size, shape, limit + 20);
        println!("## small-default, {}, {shape} galaxy", size.name());
        other.report();
        if check {
            other.assert_envelopes(limit, 50_000.0);
            let decided = other
                .matches
                .iter()
                .filter(|m| is_victory(m.stats.ended_by))
                .count();
            assert!(
                decided * 3 >= other.matches.len() * 2,
                "{} {shape}: only {decided} of {} matches ended by a victory condition",
                size.name(),
                other.matches.len()
            );
            let shortest = other.matches.iter().map(|m| m.stats.ticks).min();
            assert!(
                shortest >= Some(100),
                "{} {shape}: {shortest:?}",
                size.name()
            );
        }
    }

    // The long profile plays Survival: nobody wins on a condition in the window.
    let large = BalanceProfile::large_persistent();
    let window = 2_000;
    let mut long = Sweep::default();
    long.run(
        &large,
        [2, 4, 6],
        &seeds[..1],
        GalaxySize::of_profile(&large),
        GalaxyShape::SMALL,
        window,
    );
    println!("## large-persistent (first {window} ticks)");
    long.report();
    if check {
        long.assert_envelopes(window, 250_000.0);
        for played in &long.matches {
            assert!(
                matches!(played.stats.ended_by, "tick budget" | "last standing"),
                "{}: {}",
                played.label(),
                played.stats.ended_by
            );
        }
    }
}
