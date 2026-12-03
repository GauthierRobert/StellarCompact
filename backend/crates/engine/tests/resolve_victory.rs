//! Victory, scoring, elimination and lifecycle: every condition exactly at and
//! just below its configured threshold, the hard timeout, and the event stream.

use std::collections::BTreeMap;

use stellar_engine::config::{
    BalanceProfile, Combat, Diplomacy, Diplomatic, Domination, Economic, Kardashev, Movement,
    Population, Reputation, ScoreWeights, Survival, Tech, Victory, VictoryKind, Wonder,
};
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{PublicEvent, Resolver, Scoring, VictoryEvaluation};
use stellar_engine::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId,
    GameState, GameStatus, Planet, PlanetId, ResourceBundle, SystemId, Treaty, TreatyId,
    TreatyStatus, TreatyType,
};
use stellar_engine::testkit::resolve::{alpha, beta, gamma};
use stellar_engine::testkit::{table, validation};

// ---- profile builder --------------------------------------------------------

struct Knobs {
    active: VictoryKind,
    condition_enabled: bool,
    elimination_enabled: bool,
    domination_pct: f64,
    influence_target: f64,
    diplomatic_pct: f64,
    survival_tick_limit: i32,
    wonder_stages: i32,
    hard_tick_limit: i32,
}

#[allow(clippy::too_many_arguments)]
const fn knobs(
    active: VictoryKind,
    condition_enabled: bool,
    elimination_enabled: bool,
    domination_pct: f64,
    influence_target: f64,
    diplomatic_pct: f64,
    survival_tick_limit: i32,
    wonder_stages: i32,
) -> Knobs {
    Knobs {
        active,
        condition_enabled,
        elimination_enabled,
        domination_pct,
        influence_target,
        diplomatic_pct,
        survival_tick_limit,
        wonder_stages,
        hard_tick_limit: 0,
    }
}

const fn weights() -> ScoreWeights {
    ScoreWeights {
        systems: 3.0,
        influence: 2.0,
        economy: 1.5,
        tech: 1.0,
        reputation: 1.0,
        military: 1.5,
        centrality: 1.0,
    }
}

fn profile(k: &Knobs) -> BalanceProfile {
    let mut profile = validation::profile_from(
        Population::new(1.0, 1.0, 0.1, 5, BTreeMap::new()),
        Combat::basic(
            table([("scout", 1.0), ("cruiser", 2.5)]),
            vec![0.4, 0.6],
            1.5,
            0.5,
            1.0,
        ),
        Movement::new(0.0, false),
        Diplomacy::new(Reputation::new(1.0, 1.0, 1.0, 1.0), BTreeMap::new()),
    );
    profile.name = "test".to_owned();
    profile.construction.terraform_chain = BTreeMap::new();
    profile.tech = Tech::new(
        table([("x", 1.0)]),
        table([("x", 1)]),
        table([("x", 1.0)]),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    profile.victory = Victory {
        active: k.active,
        condition_enabled: k.condition_enabled,
        elimination_enabled: k.elimination_enabled,
        domination: Domination {
            system_pct: k.domination_pct,
            hold_ticks: 0,
            seat_discount: 0.0,
            min_system_pct: 0.0,
        },
        economic: Economic {
            influence_target: k.influence_target,
            or_top_for_ticks: 50,
            or_top_min_share: 0.5,
        },
        diplomatic: Diplomatic {
            alliance_majority_pct: k.diplomatic_pct,
            hold_ticks: 0,
        },
        survival: Survival {
            tick_limit: k.survival_tick_limit,
        },
        wonder: Wonder {
            stages: k.wonder_stages,
            // The hold timers have their own tests (resolve_mechanics).
            hold_ticks: 0,
        },
        score_weights: weights(),
        hard_tick_limit: k.hard_tick_limit,
        alternate: None,
    };
    profile
}

/// The hard-timeout profile: DOMINATION that nobody can meet, limit 50.
fn timeout_profile(
    active: VictoryKind,
    elimination: bool,
    domination_pct: f64,
    limit: i32,
) -> BalanceProfile {
    let mut k = knobs(
        active,
        true,
        elimination,
        domination_pct,
        100_000.0,
        0.99,
        100_000,
        99,
    );
    k.hard_tick_limit = limit;
    profile(&k)
}

// ---- state builders ---------------------------------------------------------

fn faction(id: FactionId, influence: f64) -> Faction {
    let name = format!("F-{id}");
    Faction::new(
        id,
        name,
        0.0,
        ResourceBundle::new(0.0, 0.0, 0.0, 0.0, influence),
        BTreeMap::new(),
    )
}

fn system(id: &str, owner: Option<FactionId>, buildings: Vec<Building>) -> ActiveSystem {
    let planet = Planet::new(
        PlanetId::new(format!("p-{id}")),
        Biome::Terran,
        8,
        0,
        buildings,
    );
    ActiveSystem {
        id: SystemId::new(id),
        name: format!("Sys {id}"),
        coords: Coords::new(1, 1),
        owner,
        planets: vec![planet],
        population: 0,
        loyalty: 1.0,
    }
}

fn owned(id: &str, owner: FactionId) -> ActiveSystem {
    system(id, Some(owner), Vec::new())
}

fn neutral(id: &str) -> ActiveSystem {
    system(id, None, Vec::new())
}

const fn monument(slot: i32) -> Building {
    Building::new(slot, BuildingType::Monument, BuildingStatus::Active, 0)
}

fn state(
    tick: i64,
    factions: Vec<Faction>,
    systems: Vec<ActiveSystem>,
    treaties: Vec<Treaty>,
) -> GameState {
    let mut state = GameState::new(42, tick, GameStatus::Running, "test", 1);
    for f in factions {
        state.put_faction(f);
    }
    for s in systems {
        state.put_system(s);
    }
    for t in treaties {
        state.put_treaty(t);
    }
    state
}

fn pact(prefix: &str, treaty_type: TreatyType, a: FactionId, b: FactionId) -> Treaty {
    Treaty {
        id: TreatyId::new(format!("{prefix}-{a}-{b}")),
        treaty_type,
        parties: vec![a, b],
        terms: BTreeMap::new(),
        signed_tick: 0,
        expires_tick: i64::MAX,
        status: TreatyStatus::Active,
    }
}

fn alliance(a: FactionId, b: FactionId) -> Treaty {
    pact("ally", TreatyType::Alliance, a, b)
}

fn vassalage(suzerain: FactionId, vassal: FactionId) -> Treaty {
    pact("vassal", TreatyType::Vassalage, suzerain, vassal)
}

/// Evaluates on a copy; returns the resulting state and the events.
fn run(s: &GameState, p: &BalanceProfile) -> (GameState, Vec<PublicEvent>) {
    let mut after = s.clone();
    let mut events = Vec::new();
    VictoryEvaluation::evaluate(&mut after, p, &mut events);
    (after, events)
}

fn evaluate(s: &GameState, p: &BalanceProfile) -> Vec<PublicEvent> {
    run(s, p).1
}

fn winners(events: &[PublicEvent]) -> Vec<FactionId> {
    events
        .iter()
        .filter_map(|e| match e {
            PublicEvent::VictoryAchieved { winner, .. } => Some(winner.clone()),
            _ => None,
        })
        .collect()
}

fn victories(events: &[PublicEvent]) -> usize {
    winners(events).len()
}

fn describe(events: &[PublicEvent]) -> Vec<String> {
    events
        .iter()
        .map(|e| format!("{}:{:?}@{}", e.event_type(), e.parties(), e.tick()))
        .collect()
}

// ---- Ascension --------------------------------------------------------------

#[test]
fn ascension_victory_fires_when_a_faction_reaches_the_required_kardashev_tier() {
    let mut p = profile(&knobs(
        VictoryKind::Ascension,
        true,
        false,
        0.6,
        1000.0,
        0.6,
        100,
        3,
    ));
    p.kardashev = Kardashev {
        base_watts_per_system: 0.0,
        population_watt_factor: 0.0,
        watts_per_building: table([("dysonSwarm", 1.5e26)]),
        tech_watt_multipliers: BTreeMap::new(),
        score_weight: 0.0,
        ascension_required_tier: 2,
        ascension_hold_ticks: 0,
    };

    let dyson = Building::new(0, BuildingType::DysonSwarm, BuildingStatus::Active, 0);
    let win = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![system("s1", Some(alpha()), vec![dyson]), neutral("s2")],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&win, &p)),
        vec![alpha()],
        "alpha with a completed Dyson Swarm (Type II) wins Ascension"
    );

    let peace = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![
            system("s1", Some(alpha()), vec![monument(0)]),
            neutral("s2"),
        ],
        vec![],
    );
    assert_eq!(
        victories(&evaluate(&peace, &p)),
        0,
        "without a megastructure Ascension does not fire"
    );
}

// ---- Domination -------------------------------------------------------------

#[test]
fn domination_fires_at_threshold_not_below() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        true,
        false,
        0.5,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let win = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![
            owned("s1", alpha()),
            owned("s2", alpha()),
            owned("s3", beta()),
            neutral("s4"),
        ],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&win, &p)),
        vec![alpha()],
        "alpha at 50% wins domination"
    );

    let below = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![
            owned("s1", alpha()),
            owned("s3", beta()),
            neutral("s4"),
            neutral("s5"),
        ],
        vec![],
    );
    assert_eq!(
        victories(&evaluate(&below, &p)),
        0,
        "25% does not win domination"
    );
}

#[test]
fn domination_concludes_the_match() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        true,
        false,
        0.5,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let win = state(
        5,
        vec![faction(alpha(), 0.0)],
        vec![owned("s1", alpha()), owned("s2", alpha())],
        vec![],
    );
    let (after, _) = run(&win, &p);
    assert_eq!(
        after.status,
        GameStatus::Concluded,
        "RUNNING -> CONCLUDED on victory"
    );
}

#[test]
fn domination_reachable_on_eight_system_generated_small_map() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        true,
        false,
        0.6,
        1000.0,
        0.6,
        100_000,
        3,
    ));
    let win = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![
            owned("s1", alpha()),
            owned("s2", alpha()),
            owned("s3", alpha()),
            owned("s4", alpha()),
            owned("s5", alpha()),
            owned("s6", beta()),
            neutral("s7"),
            neutral("s8"),
        ],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&win, &p)),
        vec![alpha()],
        "5 of 8 (62.5%) clears the 0.6 domination bar on the generated small map"
    );

    let below = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![
            owned("s1", alpha()),
            owned("s2", alpha()),
            owned("s3", alpha()),
            owned("s4", alpha()),
            owned("s5", beta()),
            owned("s6", beta()),
            neutral("s7"),
            neutral("s8"),
        ],
        vec![],
    );
    assert_eq!(
        victories(&evaluate(&below, &p)),
        0,
        "4 of 8 (50%) does not clear 0.6 -> domination still demands real dominance"
    );
}

// ---- Economic ---------------------------------------------------------------

#[test]
fn economic_fires_at_target_not_below() {
    let p = profile(&knobs(
        VictoryKind::Economic,
        true,
        false,
        0.6,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let at_target = state(
        5,
        vec![faction(alpha(), 1000.0), faction(beta(), 999.0)],
        vec![owned("s1", alpha()), owned("s2", beta())],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&at_target, &p)),
        vec![alpha()],
        "alpha at 1000 wins economic"
    );

    let below = state(
        5,
        vec![faction(alpha(), 999.0)],
        vec![owned("s1", alpha())],
        vec![],
    );
    assert_eq!(
        victories(&evaluate(&below, &p)),
        0,
        "999 < 1000 does not win economic"
    );
}

// ---- Diplomatic -------------------------------------------------------------

#[test]
fn diplomatic_alliance_wins_and_shares_the_victory() {
    let p = profile(&knobs(
        VictoryKind::Diplomatic,
        true,
        false,
        0.6,
        1000.0,
        0.5,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![
            faction(alpha(), 0.0),
            faction(beta(), 0.0),
            faction(gamma(), 0.0),
        ],
        vec![
            owned("s1", alpha()),
            owned("s2", beta()),
            owned("s3", gamma()),
            neutral("s4"),
        ],
        vec![alliance(alpha(), beta())],
    );
    assert_eq!(
        winners(&evaluate(&s, &p)),
        vec![alpha(), beta()],
        "alliance shares the diplomatic win, in id order"
    );
}

#[test]
fn diplomatic_lone_faction_does_not_win() {
    let p = profile(&knobs(
        VictoryKind::Diplomatic,
        true,
        false,
        0.6,
        1000.0,
        0.5,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![
            owned("s1", alpha()),
            owned("s2", alpha()),
            owned("s3", beta()),
            neutral("s4"),
        ],
        vec![],
    );
    assert_eq!(
        victories(&evaluate(&s, &p)),
        0,
        "a lone faction cannot win Diplomatic"
    );
}

// ---- Survival ---------------------------------------------------------------

#[test]
fn survival_last_with_capital_wins() {
    let p = profile(&knobs(
        VictoryKind::Survival,
        true,
        false,
        0.6,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![owned("s1", alpha())],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&s, &p)),
        vec![alpha()],
        "last faction with a capital wins"
    );
}

#[test]
fn survival_does_not_fire_while_two_factions_hold_capitals_before_tick_limit() {
    let p = profile(&knobs(
        VictoryKind::Survival,
        true,
        false,
        0.6,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![owned("s1", alpha()), owned("s2", beta())],
        vec![],
    );
    assert_eq!(
        victories(&evaluate(&s, &p)),
        0,
        "two survivors before tick limit -> no win"
    );
}

#[test]
fn survival_tick_limit_crowns_the_top_ranked_survivor() {
    let p = profile(&knobs(
        VictoryKind::Survival,
        true,
        false,
        0.6,
        1000.0,
        0.6,
        10,
        3,
    ));
    let s = state(
        10,
        vec![faction(alpha(), 0.0), faction(beta(), 5000.0)],
        vec![owned("s1", alpha()), owned("s2", beta())],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&s, &p)),
        vec![beta()],
        "at the tick limit the highest-scoring survivor wins"
    );
}

// ---- Wonder -----------------------------------------------------------------

#[test]
fn wonder_fires_when_stages_complete() {
    let p = profile(&knobs(
        VictoryKind::Wonder,
        true,
        false,
        0.6,
        1000.0,
        0.6,
        1000,
        2,
    ));
    let win = state(
        5,
        vec![faction(alpha(), 0.0)],
        vec![system("s1", Some(alpha()), vec![monument(0), monument(1)])],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&win, &p)),
        vec![alpha()],
        "2 monuments completes the Wonder"
    );

    let below = state(
        5,
        vec![faction(alpha(), 0.0)],
        vec![system("s1", Some(alpha()), vec![monument(0)])],
        vec![],
    );
    assert_eq!(
        victories(&evaluate(&below, &p)),
        0,
        "1 monument < 2 stages does not win"
    );
}

// ---- Elimination & vassalage ------------------------------------------------

#[test]
fn faction_with_no_systems_is_eliminated() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        false,
        true,
        0.99,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![owned("s1", alpha())],
        vec![],
    );
    let eliminated: Vec<FactionId> = evaluate(&s, &p)
        .iter()
        .filter_map(|e| match e {
            PublicEvent::FactionEliminated { faction, .. } => Some(faction.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        eliminated,
        vec![beta()],
        "the factionless faction is eliminated"
    );
}

#[test]
fn vassal_is_shielded_from_elimination() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        false,
        true,
        0.99,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        vec![owned("s1", alpha())],
        vec![vassalage(alpha(), beta())],
    );
    for e in evaluate(&s, &p) {
        assert!(
            !matches!(e, PublicEvent::FactionEliminated { .. }),
            "a vassal must not be eliminated"
        );
    }
}

#[test]
fn disabled_switches_emit_nothing() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        false,
        false,
        0.1,
        1.0,
        0.1,
        1,
        1,
    ));
    let s = state(
        5,
        vec![faction(alpha(), 9999.0), faction(beta(), 0.0)],
        vec![owned("s1", alpha())],
        vec![],
    );
    let (after, events) = run(&s, &p);
    assert!(
        events.is_empty(),
        "both switches off -> no events, no conclusion"
    );
    assert_eq!(after.status, GameStatus::Running);
}

// ---- Hard timeout -----------------------------------------------------------

#[test]
fn hard_timeout_concludes_with_top_ranked_leader_regardless_of_active_kind() {
    let p = timeout_profile(VictoryKind::Domination, false, 0.99, 50);
    let s = state(
        50,
        vec![
            faction(alpha(), 10.0),
            faction(beta(), 5000.0),
            faction(gamma(), 0.0),
        ],
        vec![
            owned("s1", alpha()),
            owned("s2", beta()),
            owned("s3", gamma()),
            neutral("s4"),
        ],
        vec![],
    );
    let (after, events) = run(&s, &p);
    assert_eq!(
        winners(&events),
        vec![beta()],
        "the highest-scoring faction wins at the hard timeout"
    );
    assert_eq!(
        after.status,
        GameStatus::Concluded,
        "the match concludes at the hard limit"
    );
}

#[test]
fn hard_timeout_tie_breaks_by_faction_id() {
    let p = timeout_profile(VictoryKind::Domination, false, 0.99, 50);
    let s = state(
        50,
        vec![faction(alpha(), 100.0), faction(beta(), 100.0)],
        vec![owned("s1", alpha()), owned("s2", beta()), neutral("s3")],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&s, &p)),
        vec![alpha()],
        "on an exact score tie the lowest faction id wins (alpha < beta)"
    );
}

#[test]
fn hard_timeout_does_not_fire_before_the_limit() {
    let p = timeout_profile(VictoryKind::Domination, false, 0.99, 50);
    let s = state(
        49,
        vec![faction(alpha(), 10.0), faction(beta(), 5000.0)],
        vec![owned("s1", alpha()), owned("s2", beta())],
        vec![],
    );
    let (after, events) = run(&s, &p);
    assert_eq!(
        victories(&events),
        0,
        "before the hard limit nothing is crowned"
    );
    assert_eq!(
        after.status,
        GameStatus::Running,
        "match keeps running before the limit"
    );
}

#[test]
fn disabled_hard_timeout_never_fires() {
    let p = timeout_profile(VictoryKind::Domination, false, 0.99, 0);
    let s = state(
        1_000_000,
        vec![faction(alpha(), 10.0), faction(beta(), 5000.0)],
        vec![owned("s1", alpha()), owned("s2", beta())],
        vec![],
    );
    let (after, events) = run(&s, &p);
    assert_eq!(
        victories(&events),
        0,
        "a disabled hard timeout never crowns a winner"
    );
    assert_eq!(
        after.status,
        GameStatus::Running,
        "a disabled timeout never concludes"
    );
}

#[test]
fn primary_victory_takes_precedence_over_hard_timeout() {
    let p = timeout_profile(VictoryKind::Domination, false, 0.5, 50);
    let s = state(
        50,
        vec![faction(alpha(), 0.0), faction(beta(), 9999.0)],
        vec![owned("s1", alpha()), owned("s2", alpha())],
        vec![],
    );
    assert_eq!(
        winners(&evaluate(&s, &p)),
        vec![alpha()],
        "the primary DOMINATION winner takes precedence at the limit"
    );
}

#[test]
fn hard_timeout_is_deterministic_same_snapshot_same_winner() {
    let p = timeout_profile(VictoryKind::Wonder, true, 0.99, 50);
    let s = state(
        50,
        vec![
            faction(alpha(), 100.0),
            faction(beta(), 300.0),
            faction(gamma(), 200.0),
        ],
        vec![
            owned("s1", alpha()),
            owned("s2", beta()),
            owned("s3", gamma()),
        ],
        vec![],
    );
    assert_eq!(
        describe(&evaluate(&s, &p)),
        describe(&evaluate(&s, &p)),
        "same seed/snapshot -> identical timeout outcome"
    );
    assert_eq!(
        winners(&evaluate(&s, &p)),
        vec![Scoring::rank(&s, &p)[0].faction.clone()],
        "the timeout winner is the canonical ranking leader"
    );
}

// ---- Scoring ----------------------------------------------------------------

#[test]
fn score_uses_config_weights() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        false,
        false,
        0.6,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![faction(alpha(), 10.0)],
        vec![owned("s1", alpha()), owned("s2", alpha())],
        vec![],
    );
    let score = Scoring::score(&s, &alpha(), &p);
    let expected = 2.0f64.mul_add(3.0, 10.0 * 2.0);
    assert!(
        (score - expected).abs() < 1e-9,
        "weighted score = systems*3 + influence*2, got {score}"
    );
}

#[test]
fn ranking_orders_by_score_then_id() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        false,
        false,
        0.6,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![
            faction(alpha(), 0.0),
            faction(beta(), 100.0),
            faction(gamma(), 0.0),
        ],
        vec![owned("s1", alpha())],
        vec![],
    );
    let order: Vec<FactionId> = Scoring::rank(&s, &p)
        .into_iter()
        .map(|r| r.faction)
        .collect();
    assert_eq!(order, vec![beta(), alpha(), gamma()]);
}

// ---- Events wiring + determinism ---------------------------------------------

#[test]
fn victory_event_payload_matches_spec() {
    let p = profile(&knobs(
        VictoryKind::Economic,
        true,
        false,
        0.6,
        100.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        7,
        vec![faction(alpha(), 100.0)],
        vec![owned("s1", alpha())],
        vec![],
    );
    let events = evaluate(&s, &p);
    let v = &events[0];
    assert!(matches!(v, PublicEvent::VictoryAchieved { .. }));
    assert_eq!(v.event_type(), "VictoryAchieved");
    assert_eq!(v.parties(), vec![alpha()]);
    assert!(v.system_id().is_none());
    assert_eq!(v.tick(), 7);
}

#[test]
fn wired_through_resolver_events_step() {
    let p = profile(&knobs(
        VictoryKind::Economic,
        true,
        false,
        0.6,
        100.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        3,
        vec![faction(alpha(), 100.0)],
        vec![owned("s1", alpha())],
        vec![],
    );
    let seed = s.game_seed;
    let r = Resolver::resolve_result(s, &[], &p, seed, &LaneNetwork::default());
    assert_eq!(
        r.state.status,
        GameStatus::Concluded,
        "match concluded through Resolver"
    );
    assert_eq!(
        winners(&r.events),
        vec![alpha()],
        "VictoryAchieved emitted in EVENTS step"
    );
}

#[test]
fn same_snapshot_yields_identical_event_stream() {
    let p = profile(&knobs(
        VictoryKind::Domination,
        true,
        true,
        0.5,
        1000.0,
        0.6,
        1000,
        3,
    ));
    let s = state(
        5,
        vec![
            faction(alpha(), 0.0),
            faction(beta(), 0.0),
            faction(gamma(), 0.0),
        ],
        vec![
            owned("s1", alpha()),
            owned("s2", alpha()),
            owned("s3", alpha()),
        ],
        vec![],
    );
    let first = evaluate(&s, &p);
    assert_eq!(
        describe(&first),
        describe(&evaluate(&s, &p)),
        "identical input -> identical event stream"
    );
    assert_eq!(
        describe(&first),
        vec![
            "FactionEliminated:[FactionId(\"beta\")]@5".to_owned(),
            "FactionEliminated:[FactionId(\"gamma\")]@5".to_owned(),
            "VictoryAchieved:[FactionId(\"alpha\")]@5".to_owned(),
        ]
    );
}

// ===== Seat-discounted Domination =====

/// Domination at 60 %, 10 points less per faction beyond two, floor 30 %.
fn discounted() -> BalanceProfile {
    let mut p = profile(&knobs(
        VictoryKind::Domination,
        true,
        false,
        0.6,
        1000.0,
        0.9,
        1000,
        3,
    ));
    p.victory.domination.seat_discount = 0.1;
    p.victory.domination.min_system_pct = 0.3;
    p
}

fn ten_systems(owners: &[(FactionId, usize)]) -> Vec<ActiveSystem> {
    let mut systems = Vec::new();
    for (owner, count) in owners {
        for _ in 0..*count {
            systems.push(owned(&format!("s{}", systems.len()), owner.clone()));
        }
    }
    while systems.len() < 10 {
        systems.push(neutral(&format!("s{}", systems.len())));
    }
    systems
}

fn delta() -> FactionId {
    FactionId::new("delta")
}

#[test]
fn the_domination_share_falls_with_the_table_size_down_to_its_floor() {
    let d = discounted().victory.domination;
    let shares: Vec<f64> = (1..=8).map(|n| d.share_for(n)).collect();
    assert_eq!(shares[0], 0.6, "never above systemPct");
    assert_eq!(shares[1], 0.6);
    assert!((shares[2] - 0.5).abs() < 1e-12);
    assert!((shares[3] - 0.4).abs() < 1e-12);
    assert_eq!(shares[5], 0.3, "the floor");
    assert_eq!(shares[7], 0.3);
    // Off by default: the share is `systemPct` at every table size.
    let mut flat = d;
    flat.seat_discount = 0.0;
    flat.min_system_pct = 0.0;
    assert!((1..=8).all(|n| flat.share_for(n) == 0.6));
}

#[test]
fn a_lone_faction_dominates_a_crowded_table_with_the_discounted_share() {
    let p = discounted();
    let four = |alpha_systems: usize| {
        state(
            5,
            vec![
                faction(alpha(), 0.0),
                faction(beta(), 0.0),
                faction(gamma(), 0.0),
                faction(delta(), 0.0),
            ],
            ten_systems(&[(alpha(), alpha_systems), (beta(), 2), (gamma(), 1)]),
            vec![],
        )
    };
    // Four factions: 40 % of ten systems.
    assert_eq!(winners(&evaluate(&four(4), &p)), vec![alpha()]);
    assert_eq!(victories(&evaluate(&four(3), &p)), 0);
    // The table size is the one the match began with: the same four systems
    // do not win a duel, which needs the full 60 %.
    let duel = state(
        5,
        vec![faction(alpha(), 0.0), faction(beta(), 0.0)],
        ten_systems(&[(alpha(), 4), (beta(), 2)]),
        vec![],
    );
    assert_eq!(victories(&evaluate(&duel, &p)), 0);
}

#[test]
fn nobody_dominates_while_the_two_largest_blocs_are_level() {
    let p = discounted();
    let table = |beta_systems: usize| {
        state(
            5,
            vec![
                faction(alpha(), 0.0),
                faction(beta(), 0.0),
                faction(gamma(), 0.0),
                faction(delta(), 0.0),
            ],
            ten_systems(&[(alpha(), 4), (beta(), beta_systems)]),
            vec![],
        )
    };
    assert_eq!(
        victories(&evaluate(&table(4), &p)),
        0,
        "both hold the discounted share: neither dominates"
    );
    assert_eq!(winners(&evaluate(&table(3), &p)), vec![alpha()]);
    assert_eq!(winners(&evaluate(&table(5), &p)), vec![beta()]);
}

#[test]
fn an_alliance_bloc_needs_the_full_share_whatever_the_table_size() {
    let p = discounted();
    let table = |alpha_systems: usize, beta_systems: usize| {
        state(
            5,
            vec![
                faction(alpha(), 0.0),
                faction(beta(), 0.0),
                faction(gamma(), 0.0),
                faction(delta(), 0.0),
            ],
            ten_systems(&[
                (alpha(), alpha_systems),
                (beta(), beta_systems),
                (gamma(), 1),
            ]),
            vec![alliance(alpha(), beta())],
        )
    };
    assert_eq!(
        victories(&evaluate(&table(3, 2), &p)),
        0,
        "50 % together: over the discounted 40 %, under the full 60 %"
    );
    let mut won = winners(&evaluate(&table(3, 3), &p));
    won.sort();
    assert_eq!(won, vec![alpha(), beta()]);
}
