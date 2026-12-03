//! Small -> large progression: seat gating, and carrying identity plus a
//! weighted slice of reputation (never material state) across the boundary.

use std::collections::BTreeMap;

use stellar_engine::config::{
    BalanceProfile, Combat, Diplomacy, Diplomatic, Domination, Economic, Movement, Population,
    Progression, Reputation, Resources, ScoreWeights, Survival, Tech, Victory, Wonder,
};
use stellar_engine::progression::{self, GalaxySizeClass, ProgressionError};
use stellar_engine::state::{
    ActiveSystem, Biome, Coords, Faction, FactionId, GameState, GameStatus, Planet, PlanetId,
    ResourceBundle, SystemId, TechId, TechProgress, TechStatus,
};
use stellar_engine::testkit::resolve::{alpha, beta};
use stellar_engine::testkit::{table, validation};

// ---- profile builders -------------------------------------------------------

fn profile(
    name: &str,
    size_class: &str,
    seat_threshold: f64,
    win_grants_seat: bool,
    rep_carry_weight: f64,
    starter: ResourceBundle,
) -> BalanceProfile {
    let mut profile = validation::profile_from(
        Population::new(1.0, 1.0, 0.1, 5, table([("farm", 3)])),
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
    profile.name = name.to_owned();
    profile.resources = Resources::new(
        table([("terran", ResourceBundle::new(1.0, 1.0, 4.0, 0.0, 0.0))]),
        table([("mine", ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 0.0))]),
        0.1,
    );
    profile.construction.terraform_chain = BTreeMap::new();
    profile.tech = Tech::new(
        table([("x", 1.0)]),
        table([("x", 1)]),
        table([("x", 1.0)]),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    profile.victory = Victory::parameters_only(
        Domination {
            system_pct: 0.6,
            hold_ticks: 0,
            seat_discount: 0.0,
            min_system_pct: 0.0,
        },
        Economic {
            influence_target: 1000.0,
            or_top_for_ticks: 50,
            or_top_min_share: 0.5,
        },
        Diplomatic {
            alliance_majority_pct: 0.6,
            hold_ticks: 0,
        },
        Survival { tick_limit: 300 },
        Wonder {
            stages: 3,
            hold_ticks: 30,
        },
        ScoreWeights {
            systems: 3.0,
            influence: 2.0,
            economy: 1.5,
            tech: 1.0,
            reputation: 1.0,
            military: 1.5,
            centrality: 1.0,
        },
    );
    profile.progression = Progression::new(
        size_class,
        seat_threshold,
        win_grants_seat,
        rep_carry_weight,
        starter,
    );
    profile
}

/// A SMALL funnel profile (open seat, no carry).
fn small_profile() -> BalanceProfile {
    profile("small-test", "SMALL", 0.0, false, 0.0, ResourceBundle::ZERO)
}

/// A LARGE campaign profile gating entry at `threshold` with a carry weight.
fn large_profile(threshold: f64, win_grants_seat: bool, rep_carry_weight: f64) -> BalanceProfile {
    profile(
        "large-test",
        "LARGE",
        threshold,
        win_grants_seat,
        rep_carry_weight,
        ResourceBundle::new(100.0, 100.0, 50.0, 10.0, 0.0),
    )
}

// ---- state builders ---------------------------------------------------------

/// A faction loaded with material wealth and unlocked tech (prior-match spoils).
fn rich_faction(id: FactionId, name: &str, reputation: f64) -> Faction {
    let tech_id = TechId::new("capitalDoctrine");
    let tech = BTreeMap::from([(
        tech_id.clone(),
        TechProgress::new(tech_id, TechStatus::Unlocked, 0),
    )]);
    Faction::new(
        id,
        name,
        reputation,
        ResourceBundle::new(9999.0, 9999.0, 9999.0, 9999.0, 9999.0),
        tech,
    )
}

fn owned_system(id: &str, owner: FactionId) -> ActiveSystem {
    let planet = Planet::new(
        PlanetId::new(format!("p-{id}")),
        Biome::Terran,
        8,
        0,
        Vec::new(),
    );
    ActiveSystem {
        id: SystemId::new(id),
        name: format!("Sys {id}"),
        coords: Coords::new(1, 1),
        owner: Some(owner),
        planets: vec![planet],
        population: 0,
        loyalty: 1.0,
    }
}

/// A CONCLUDED small match: alpha owns 3 systems, beta 1.
fn concluded_small_match(alpha_rep: f64, beta_rep: f64) -> GameState {
    GameState::new(42, 300, GameStatus::Concluded, "small-test", 1)
        .with_faction(rich_faction(alpha(), "Alpha Sovereign", alpha_rep))
        .with_faction(rich_faction(beta(), "Beta Sovereign", beta_rep))
        .with_system(owned_system("s1", alpha()))
        .with_system(owned_system("s2", alpha()))
        .with_system(owned_system("s3", alpha()))
        .with_system(owned_system("s4", beta()))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

// ---- 1. standing derivation -------------------------------------------------

#[test]
fn standing_ranks_winner_first_and_carries_identity_not_material() {
    let concluded = concluded_small_match(40.0, 12.0);
    let standings = progression::standings(&concluded, &small_profile()).unwrap();
    assert_eq!(standings.len(), 2);

    let first = &standings[0];
    assert_eq!(first.faction, alpha(), "alpha (3 systems) places first");
    assert_eq!(first.placement, 1);
    assert!(first.won(), "placement 1 is a win");
    assert_eq!(first.size_class, GalaxySizeClass::Small);
    assert!(close(first.reputation, 40.0));
    assert_eq!(first.match_size, 2);

    let second = &standings[1];
    assert_eq!(second.faction, beta());
    assert_eq!(second.placement, 2);
    assert!(!second.won());
    assert!(first.score > second.score, "more systems -> higher score");
}

#[test]
fn standing_only_from_concluded_match() {
    let running = GameState::new(42, 1, GameStatus::Running, "small-test", 1)
        .with_faction(rich_faction(alpha(), "Alpha", 10.0));
    let err = progression::standing_of(&running, &alpha(), &small_profile()).unwrap_err();
    assert!(
        matches!(err, ProgressionError::InvalidArgument(_)),
        "{err:?}"
    );
}

// ---- 2. seat gating ---------------------------------------------------------

#[test]
fn seat_threshold_gates_large_galaxy_entry() {
    let concluded = concluded_small_match(40.0, 12.0);
    let small = small_profile();
    let alpha_standing = progression::standing_of(&concluded, &alpha(), &small).unwrap();
    let beta_standing = progression::standing_of(&concluded, &beta(), &small).unwrap();

    let bar = f64::midpoint(alpha_standing.score, beta_standing.score);
    let large = large_profile(bar, false, 0.5);

    assert!(
        progression::admits(&alpha_standing, &large),
        "alpha at/above threshold is admitted to the large galaxy"
    );
    assert!(
        !progression::admits(&beta_standing, &large),
        "beta below threshold is denied a large-galaxy seat"
    );
}

#[test]
fn win_grants_seat_bypasses_threshold() {
    let concluded = concluded_small_match(40.0, 12.0);
    let alpha_standing = progression::standing_of(&concluded, &alpha(), &small_profile()).unwrap();
    let large = large_profile(1_000_000.0, true, 0.5);
    assert!(
        progression::admits(&alpha_standing, &large),
        "winning a small match earns a seat regardless of the score threshold"
    );
    let strict = large_profile(1_000_000.0, false, 0.5);
    assert!(!progression::admits(&alpha_standing, &strict));
}

#[test]
fn small_galaxy_is_open_entry() {
    let concluded = concluded_small_match(40.0, 12.0);
    let beta_standing = progression::standing_of(&concluded, &beta(), &small_profile()).unwrap();
    assert!(progression::admits(&beta_standing, &small_profile()));
}

// ---- 3. carry only identity + reputation ------------------------------------

#[test]
fn carry_over_seeds_identity_and_weighted_reputation_only() {
    let concluded = concluded_small_match(40.0, 12.0);
    let large = large_profile(0.0, false, 0.5);

    let seeded = progression::carry_over(&concluded, &alpha(), &small_profile(), &large).unwrap();

    assert_eq!(seeded.id, alpha());
    assert_eq!(seeded.name, "Alpha Sovereign", "name (identity) carries");
    assert!(close(seeded.reputation, 20.0), "40 * 0.5 carried");
    assert_eq!(
        seeded.stockpiles,
        ResourceBundle::new(100.0, 100.0, 50.0, 10.0, 0.0),
        "material state resets to the destination starter loadout"
    );
    assert!(
        seeded.tech_progress.is_empty(),
        "no prior tech carries across the small->large boundary"
    );
}

#[test]
fn zero_carry_weight_starts_reputation_clean() {
    let concluded = concluded_small_match(40.0, 12.0);
    let large = large_profile(0.0, false, 0.0);
    let seeded = progression::carry_over(&concluded, &alpha(), &small_profile(), &large).unwrap();
    assert!(
        close(seeded.reputation, 0.0),
        "weight 0 => clean reputation start"
    );
    assert_eq!(seeded.id, alpha(), "identity still carries");
}

#[test]
fn carry_over_denied_when_standing_below_seat_threshold() {
    let concluded = concluded_small_match(40.0, 12.0);
    let large = large_profile(1_000_000.0, false, 0.5);
    let err = progression::carry_over(&concluded, &beta(), &small_profile(), &large).unwrap_err();
    assert_eq!(
        err,
        ProgressionError::NotAdmitted(beta()),
        "an unqualified Sovereign cannot be carried into the large galaxy"
    );
}
