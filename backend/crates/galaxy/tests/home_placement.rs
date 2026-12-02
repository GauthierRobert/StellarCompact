//! Determinism, separation, balance and deterministic-failure properties of
//! home placement (the Java `HomePlacementGeneratorTest`).

mod common;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use common::bulge_region;
use stellar_galaxy::{
    Biome, GameSeed, HomeConfigError, HomePlacementConfig, HomePlacementError, LaneGraph, StarId,
    home, lane, system,
};

const SEED: GameSeed = GameSeed::new(0xC0_FFEE);

/// A small-default-like config the bulge region can satisfy.
fn config(factions: u32, min_sep: u32) -> HomePlacementConfig {
    tuned(factions, min_sep, 2, 0.35)
}

fn tuned(factions: u32, min_sep: u32, hops: u32, tolerance: f64) -> HomePlacementConfig {
    HomePlacementConfig::new(factions, min_sep, hops, tolerance, Biome::Oceanic)
        .expect("valid config")
}

fn floored(factions: u32, min_planets: u32, min_yield: f64) -> HomePlacementConfig {
    tuned(factions, 2, 2, 0.5)
        .with_economy_floor(min_planets, min_yield)
        .expect("valid floor")
}

fn graph(seed: GameSeed) -> LaneGraph {
    lane::generate(seed, &bulge_region(seed)).expect("unique star ids")
}

/// Unweighted hop distances from `from` to every reachable node.
fn hop_distances(g: &LaneGraph, from: StarId) -> BTreeMap<StarId, u32> {
    let mut hop = BTreeMap::from([(from, 0)]);
    let mut queue = VecDeque::from([from]);
    while let Some(node) = queue.pop_front() {
        let d = hop[&node];
        for nb in g.neighbours(node) {
            if let Entry::Vacant(slot) = hop.entry(nb) {
                slot.insert(d + 1);
                queue.push_back(nb);
            }
        }
    }
    hop
}

fn spread_within(qualities: &[f64], tolerance: f64) {
    let max = qualities.iter().copied().fold(f64::MIN, f64::max);
    let min = qualities.iter().copied().fold(f64::MAX, f64::min);
    assert!(
        min >= max * (1.0 - tolerance) - 1e-9,
        "quality spread exceeds tolerance {tolerance}: min={min} max={max}"
    );
}

// --- determinism ---------------------------------------------------------

#[test]
fn repeated_calls_are_identical() {
    let g = graph(SEED);
    let cfg = config(4, 3);
    let a = home::place(SEED, &g, &cfg).expect("placeable");
    let b = home::place(SEED, &g, &cfg).expect("placeable");
    assert_eq!(a, b);
}

#[test]
fn no_hidden_state() {
    let g = graph(SEED);
    let cfg = config(4, 3);
    let clean = home::place(SEED, &g, &cfg).expect("placeable");
    let mut acc = 0;
    for s in 1..=12 {
        let seed = GameSeed::new(s);
        // Some seeds cannot satisfy the request; that is fine here.
        if let Ok(p) = home::place(seed, &graph(seed), &config(3, 2)) {
            acc ^= p.home_of(0).map_or(0, StarId::get);
        }
    }
    std::hint::black_box(acc);
    assert_eq!(home::place(SEED, &g, &cfg).expect("placeable"), clean);
}

/// With the graph held fixed, the placement seed alone must be able to pick a
/// different (equally valid) separated set.
#[test]
fn seed_influences_placement() {
    let g = graph(SEED);
    let cfg = config(4, 2);
    let base = home::place(GameSeed::new(1), &g, &cfg).expect("placeable");
    let any_differ = (2..=60).any(|s| {
        home::place(GameSeed::new(s), &g, &cfg)
            .is_ok_and(|p| p.home_star_ids() != base.home_star_ids())
    });
    assert!(any_differ, "seed must influence the chosen home set");
}

// --- minimum separation --------------------------------------------------

#[test]
fn homes_respect_minimum_separation() {
    let g = graph(SEED);
    let mut checked = 0;
    for min_sep in 2..=4 {
        // A stricter separation may be infeasible; that is a valid outcome.
        let Ok(p) = home::place(SEED, &g, &config(4, min_sep)) else {
            continue;
        };
        let homes = p.home_star_ids();
        for (i, &a) in homes.iter().enumerate() {
            let hops = hop_distances(&g, a);
            for &b in &homes[i + 1..] {
                assert!(
                    hops[&b] >= min_sep,
                    "homes {a} and {b} only {} hops apart (min {min_sep})",
                    hops[&b]
                );
            }
        }
        checked += 1;
    }
    assert!(checked >= 1, "at least one separation must be satisfiable");
}

#[test]
fn one_per_faction_distinct_and_on_graph() {
    let g = graph(SEED);
    let p = home::place(SEED, &g, &config(4, 3)).expect("placeable");
    assert_eq!(p.count(), 4);
    assert_eq!(p.home_qualities().len(), 4);
    let distinct: BTreeSet<StarId> = p.home_star_ids().iter().copied().collect();
    assert_eq!(distinct.len(), 4, "homes must be distinct");
    assert!(p.home_star_ids().iter().all(|&id| g.contains(id)));
    // Faction index assignment is canonical: ascending id.
    assert!(p.home_star_ids().windows(2).all(|w| w[0] < w[1]));
    assert_eq!(p.home_of(0), p.home_star_ids().first().copied());
    assert_eq!(p.home_of(4), None);
}

#[test]
fn every_home_has_cradle_biome() {
    let g = graph(SEED);
    let p = home::place(SEED, &g, &config(4, 3)).expect("placeable");
    for &id in p.home_star_ids() {
        let sys = system::generate(SEED, id);
        assert!(
            sys.planets.iter().any(|pl| pl.biome() == Biome::Oceanic),
            "home {id} must carry an OCEANIC cradle"
        );
    }
}

// --- balance -------------------------------------------------------------

#[test]
fn neighbourhood_quality_within_tolerance() {
    let g = graph(SEED);
    let p = home::place(SEED, &g, &tuned(4, 3, 2, 0.35)).expect("placeable");
    spread_within(p.home_qualities(), 0.35);
    // The reported qualities are fresh neighbourhood measurements.
    for (&id, &q) in p.home_star_ids().iter().zip(p.home_qualities()) {
        assert_eq!(home::neighbourhood_quality(SEED, &g, id, 2), q);
    }
}

#[test]
fn stricter_tolerance_stays_balanced() {
    let g = graph(SEED);
    // Failing cleanly is an acceptable outcome under a tight tolerance.
    if let Ok(p) = home::place(SEED, &g, &tuned(3, 2, 2, 0.15)) {
        spread_within(p.home_qualities(), 0.15);
    }
}

#[test]
fn neighbourhood_quality_grows_with_radius() {
    let g = graph(SEED);
    let id = g.star_ids()[0];
    let own = home::neighbourhood_quality(SEED, &g, id, 0);
    assert_eq!(own, home::system_quality(SEED, id));
    let one_hop: f64 = own
        + g.neighbours(id)
            .map(|nb| home::system_quality(SEED, nb))
            .sum::<f64>();
    assert_eq!(home::neighbourhood_quality(SEED, &g, id, 1), one_hop);
    assert!(home::neighbourhood_quality(SEED, &g, id, 3) > one_hop);
    // A star outside the graph scores as an isolated system.
    let outsider = StarId::new(123_456);
    assert_eq!(
        home::neighbourhood_quality(SEED, &g, outsider, 5),
        home::system_quality(SEED, outsider)
    );
}

// --- deterministic failure -----------------------------------------------

#[test]
fn too_many_factions_fails_deterministically() {
    let g = graph(SEED);
    let cfg = tuned(100_000, 1, 1, 0.5);
    let e1 = home::place(SEED, &g, &cfg).expect_err("far more factions than cradles");
    let e2 = home::place(SEED, &g, &cfg).expect_err("far more factions than cradles");
    assert_eq!(e1, e2);
    assert!(matches!(
        e1,
        HomePlacementError::NotEnoughCandidates {
            needed: 100_000,
            home_biome: Biome::Oceanic,
            ..
        }
    ));
    assert!(e1.to_string().contains("home candidates"), "{e1}");
}

#[test]
fn impossible_separation_fails() {
    let g = graph(SEED);
    // Twice the eccentricity of any node bounds the diameter from above.
    let eccentricity = hop_distances(&g, g.star_ids()[0])
        .into_values()
        .max()
        .unwrap_or(0);
    let cfg = tuned(4, eccentricity * 2 + 5, 1, 0.9);
    let err = home::place(SEED, &g, &cfg).expect_err("no four homes can be that far apart");
    assert!(matches!(
        err,
        HomePlacementError::NoSeparatedBalancedSet {
            faction_count: 4,
            ..
        }
    ));
    assert!(err.to_string().contains("lane hops apart"), "{err}");
}

#[test]
fn single_faction_always_places() {
    let g = graph(SEED);
    let p = home::place(SEED, &g, &config(1, 1)).expect("one home always fits");
    assert_eq!(p.count(), 1);
    assert!(p.home_of(0).is_some_and(|id| g.contains(id)));
}

#[test]
fn empty_graph_has_no_candidates() {
    let g = lane::generate(SEED, &[]).expect("empty region");
    assert!(matches!(
        home::place(SEED, &g, &config(1, 1)),
        Err(HomePlacementError::NotEnoughCandidates {
            found: 0,
            needed: 1,
            ..
        })
    ));
}

#[test]
fn config_validation() {
    let new = |f, s, h, t| HomePlacementConfig::new(f, s, h, t, Biome::Oceanic);
    assert_eq!(new(0, 1, 1, 0.5), Err(HomeConfigError::NoFactions));
    assert_eq!(new(2, 0, 1, 0.5), Err(HomeConfigError::NoSeparation));
    assert_eq!(
        new(2, 1, 1, 1.5),
        Err(HomeConfigError::ToleranceOutOfRange(1.5))
    );
    assert_eq!(
        new(2, 1, 1, -0.1),
        Err(HomeConfigError::ToleranceOutOfRange(-0.1))
    );
    assert!(new(2, 1, 1, f64::NAN).is_err());
    let ok = new(2, 1, 0, 0.0).expect("boundary values are valid");
    assert_eq!(
        new(2, 1, 1, 1.0).map(|c| c.quality_tolerance_fraction()),
        Ok(1.0)
    );
    // The starting-economy floor is inert by default and validated when set.
    assert_eq!(
        (ok.min_home_planet_count(), ok.min_home_biome_yield()),
        (1, 0.0)
    );
    assert_eq!(
        ok.with_economy_floor(0, 0.0),
        Err(HomeConfigError::NoMinimumPlanets)
    );
    assert_eq!(
        ok.with_economy_floor(1, -1.0),
        Err(HomeConfigError::NegativeYieldFloor(-1.0))
    );
    assert!(ok.with_economy_floor(1, f64::NAN).is_err());
    let floored = ok.with_economy_floor(3, 9.0).expect("valid floor");
    assert_eq!(
        (
            floored.min_home_planet_count(),
            floored.min_home_biome_yield()
        ),
        (3, 9.0)
    );
    assert_eq!(
        (floored.faction_count(), floored.min_separation_hops()),
        (2, 1)
    );
    assert_eq!(
        (floored.neighbourhood_hops(), floored.home_biome()),
        (0, Biome::Oceanic)
    );
}

// --- starting-economy floor ----------------------------------------------

/// The candidate pool the generator builds for a config.
fn cradle_pool(g: &LaneGraph, cfg: &HomePlacementConfig) -> Vec<StarId> {
    g.star_ids()
        .iter()
        .copied()
        .filter(|&id| cfg.admits(&system::generate(SEED, id)))
        .collect()
}

#[test]
fn chosen_homes_clear_the_floor() {
    let g = graph(SEED);
    // A strict floor may be infeasible for this region; a clean failure is valid.
    if let Ok(p) = home::place(SEED, &g, &floored(3, 3, 9.0)) {
        for &id in p.home_star_ids() {
            let sys = system::generate(SEED, id);
            assert!(
                sys.planet_count() >= 3,
                "home {id} has {} planets",
                sys.planet_count()
            );
            assert!(
                sys.aggregate_base_yield() >= 9,
                "home {id} is below the yield floor"
            );
        }
    }
}

#[test]
fn floor_rejects_starved_candidates() {
    let g = graph(SEED);
    let inert_pool = cradle_pool(&g, &floored(3, 1, 0.0));
    let floored_pool = cradle_pool(&g, &floored(3, 3, 9.0));
    assert!(!inert_pool.is_empty());
    assert!(
        floored_pool.iter().all(|id| inert_pool.contains(id)),
        "the floor only shrinks the pool"
    );
    let clears = |id: StarId| {
        let sys = system::generate(SEED, id);
        sys.planet_count() >= 3 && sys.aggregate_base_yield() >= 9
    };
    assert!(floored_pool.iter().all(|&id| clears(id)));
    let starved = inert_pool.iter().filter(|&&id| !clears(id)).count();
    assert!(
        starved > 0,
        "the bulge must contain a starved cradle for this test to bite"
    );
    assert_eq!(floored_pool.len(), inert_pool.len() - starved);
}

#[test]
fn floor_placement_is_deterministic() {
    let g = graph(SEED);
    let cfg = floored(3, 2, 6.0);
    assert_eq!(home::place(SEED, &g, &cfg), home::place(SEED, &g, &cfg));
}

#[test]
fn impossible_floor_fails() {
    let g = graph(SEED);
    let cfg = floored(4, 1, 1_000_000.0);
    let e1 = home::place(SEED, &g, &cfg).expect_err("no system yields a million");
    assert_eq!(home::place(SEED, &g, &cfg), Err(e1));
    assert!(matches!(
        e1,
        HomePlacementError::NotEnoughCandidates { found: 0, .. }
    ));
    assert!(
        e1.to_string().contains("floor"),
        "message must name the floor: {e1}"
    );
}
