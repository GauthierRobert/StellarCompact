//! Home-system placement: the pure function
//! `(gameSeed, LaneGraph, HomePlacementConfig) -> HomePlacement`.
//!
//! "Home systems are placed with a minimum separation and balanced local
//! resource potential, so no Sovereign begins boxed-in or starved"
//! (game-design 01 section 6).
//!
//! # Algorithm
//!
//! 1. **Candidates.** A star qualifies iff its own system has a planet of the
//!    configured cradle biome and clears the starting-economy floor (minimum
//!    planet count and minimum aggregate base yield).
//! 2. **Neighbourhood quality.** Each candidate is scored by summing
//!    [`system_quality`] over every system within `neighbourhood_hops` lane
//!    hops (itself included).
//! 3. **Balanced, separated selection.** Candidates are ranked by quality
//!    (descending, then id). For each anchor in that ranking the fairness band
//!    is every candidate from the anchor down whose quality is at least
//!    `anchor * (1 - tolerance)`. Homes are picked greedily from the band in a
//!    seeded order, accepting a candidate only if it is at least
//!    `min_separation_hops` from every home already chosen. The first anchor
//!    whose band yields a full set wins.
//! 4. **Deterministic failure.** If no band works the call fails with
//!    [`HomePlacementError`] rather than cramming factions together or
//!    relaxing fairness.
//!
//! The winning set is returned in ascending id order, so faction `i` gets
//! `home_star_ids()[i]` regardless of selection order. Ids order as signed
//! values throughout (see [`StarId`]).

use std::collections::VecDeque;

use serde::Serialize;
use thiserror::Error;

use crate::hash::{self, Salt};
use crate::javafp;
use crate::lane::LaneGraph;
use crate::star::{GameSeed, StarId};
use crate::system::{self, Biome, Resource, StarSystem};

/// Extra quality for each habitable cradle (Oceanic/Terran) planet.
pub const CRADLE_BONUS: f64 = 3.0;
/// Extra quality per distinct resource a system can supply.
pub const RESOURCE_ACCESS_BONUS: f64 = 2.0;

/// Why a [`HomePlacementConfig`] was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum HomeConfigError {
    /// `faction_count` was zero.
    #[error("factionCount must be >= 1")]
    NoFactions,
    /// `min_separation_hops` was zero.
    #[error("minSeparationHops must be >= 1")]
    NoSeparation,
    /// `quality_tolerance_fraction` was outside `[0, 1]` (or NaN).
    #[error("qualityToleranceFraction must be in [0,1]: {0}")]
    ToleranceOutOfRange(f64),
    /// `min_home_planet_count` was zero.
    #[error("minHomePlanetCount must be >= 1")]
    NoMinimumPlanets,
    /// `min_home_biome_yield` was negative (or NaN).
    #[error("minHomeBiomeYield must be >= 0: {0}")]
    NegativeYieldFloor(f64),
}

/// The tunables home placement reads.
///
/// These are gameplay numbers: their canonical values live in the engine's
/// balance profile, and the orchestrator builds this mirror from the active
/// profile (this crate does not depend on the engine).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HomePlacementConfig {
    faction_count: u32,
    min_separation_hops: u32,
    neighbourhood_hops: u32,
    quality_tolerance_fraction: f64,
    home_biome: Biome,
    min_home_planet_count: u32,
    min_home_biome_yield: f64,
}

impl HomePlacementConfig {
    /// A config with an inert starting-economy floor (any cradle qualifies).
    ///
    /// * `faction_count` — homes to place, at least 1.
    /// * `min_separation_hops` — minimum lane hops between any two homes, at least 1.
    /// * `neighbourhood_hops` — hop radius of the neighbourhood quality measure.
    /// * `quality_tolerance_fraction` — maximum relative quality spread across
    ///   the chosen homes, in `[0, 1]`; smaller is stricter.
    /// * `home_biome` — the cradle biome a home system must contain.
    pub fn new(
        faction_count: u32,
        min_separation_hops: u32,
        neighbourhood_hops: u32,
        quality_tolerance_fraction: f64,
        home_biome: Biome,
    ) -> Result<Self, HomeConfigError> {
        if faction_count < 1 {
            return Err(HomeConfigError::NoFactions);
        }
        if min_separation_hops < 1 {
            return Err(HomeConfigError::NoSeparation);
        }
        if !(0.0..=1.0).contains(&quality_tolerance_fraction) {
            return Err(HomeConfigError::ToleranceOutOfRange(
                quality_tolerance_fraction,
            ));
        }
        Ok(Self {
            faction_count,
            min_separation_hops,
            neighbourhood_hops,
            quality_tolerance_fraction,
            home_biome,
            min_home_planet_count: 1,
            min_home_biome_yield: 0.0,
        })
    }

    /// Sets the starting-economy floor: a candidate's own system must carry at
    /// least `min_home_planet_count` planets (at least 1; 1 is inert) and an
    /// aggregate base yield of at least `min_home_biome_yield` (at least 0; 0
    /// is inert), so a starved home can never be dealt.
    pub fn with_economy_floor(
        mut self,
        min_home_planet_count: u32,
        min_home_biome_yield: f64,
    ) -> Result<Self, HomeConfigError> {
        if min_home_planet_count < 1 {
            return Err(HomeConfigError::NoMinimumPlanets);
        }
        if min_home_biome_yield.is_nan() || min_home_biome_yield < 0.0 {
            return Err(HomeConfigError::NegativeYieldFloor(min_home_biome_yield));
        }
        self.min_home_planet_count = min_home_planet_count;
        self.min_home_biome_yield = min_home_biome_yield;
        Ok(self)
    }

    /// Number of homes to place.
    #[must_use]
    pub const fn faction_count(&self) -> u32 {
        self.faction_count
    }

    /// Minimum lane hops between any two homes.
    #[must_use]
    pub const fn min_separation_hops(&self) -> u32 {
        self.min_separation_hops
    }

    /// Hop radius of the neighbourhood quality measure.
    #[must_use]
    pub const fn neighbourhood_hops(&self) -> u32 {
        self.neighbourhood_hops
    }

    /// Maximum relative quality spread across the chosen homes.
    #[must_use]
    pub const fn quality_tolerance_fraction(&self) -> f64 {
        self.quality_tolerance_fraction
    }

    /// The cradle biome a home system must contain.
    #[must_use]
    pub const fn home_biome(&self) -> Biome {
        self.home_biome
    }

    /// Minimum planets in a home system.
    #[must_use]
    pub const fn min_home_planet_count(&self) -> u32 {
        self.min_home_planet_count
    }

    /// Minimum aggregate base yield of a home system.
    #[must_use]
    pub const fn min_home_biome_yield(&self) -> f64 {
        self.min_home_biome_yield
    }

    /// Whether a system is a viable home under this config.
    #[must_use]
    pub fn admits(&self, system: &StarSystem) -> bool {
        system.planets.len() >= self.min_home_planet_count as usize
            && system.planets.iter().any(|p| p.biome() == self.home_biome)
            && system.aggregate_base_yield() as f64 >= self.min_home_biome_yield
    }
}

/// Why homes could not be placed. Deterministic: the same inputs always fail
/// the same way.
#[derive(Debug, Clone, Copy, PartialEq, Error)]
pub enum HomePlacementError {
    /// Fewer viable cradle systems than factions.
    #[error(
        "not enough {home_biome} home candidates clearing the starting-economy floor \
         (>= {min_home_planet_count} planets, >= {min_home_biome_yield:?} aggregate base yield): \
         found {found} but need {needed} (one cradle per faction). Generate a larger region, \
         relax the floor, or lower the faction count."
    )]
    NotEnoughCandidates {
        /// The required cradle biome.
        home_biome: Biome,
        /// The planet-count floor in force.
        min_home_planet_count: u32,
        /// The yield floor in force.
        min_home_biome_yield: f64,
        /// Viable candidates found.
        found: usize,
        /// Homes requested.
        needed: u32,
    },
    /// No fairness band contains a full, sufficiently separated set.
    #[error(
        "cannot place {faction_count} homes at least {min_separation_hops} lane hops apart within \
         a {quality_tolerance_fraction:?} quality tolerance band ({candidates} cradle candidates). \
         Increase region size, relax separation/tolerance, or lower the faction count."
    )]
    NoSeparatedBalancedSet {
        /// Homes requested.
        faction_count: u32,
        /// Required separation.
        min_separation_hops: u32,
        /// Tolerance in force.
        quality_tolerance_fraction: f64,
        /// Viable candidates considered.
        candidates: usize,
    },
}

/// The chosen home system per faction (faction `i` starts on
/// `home_star_ids()[i]`) with each home's neighbourhood quality, so the
/// balance guarantee is observable without re-deriving it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HomePlacement {
    home_star_ids: Vec<StarId>,
    home_qualities: Vec<f64>,
}

impl HomePlacement {
    /// Home star per faction index, ascending by id.
    #[must_use]
    pub fn home_star_ids(&self) -> &[StarId] {
        &self.home_star_ids
    }

    /// Neighbourhood quality of each home, aligned with [`home_star_ids`](Self::home_star_ids).
    #[must_use]
    pub fn home_qualities(&self) -> &[f64] {
        &self.home_qualities
    }

    /// Number of placed homes.
    #[must_use]
    pub fn count(&self) -> usize {
        self.home_star_ids.len()
    }

    /// The home of faction `faction_index`, if there is one.
    #[must_use]
    pub fn home_of(&self, faction_index: usize) -> Option<StarId> {
        self.home_star_ids.get(faction_index).copied()
    }
}

/// One system's contribution to neighbourhood quality: its total build slots,
/// plus [`CRADLE_BONUS`] per Oceanic/Terran planet, plus
/// [`RESOURCE_ACCESS_BONUS`] per distinct resource its planets yield.
#[must_use]
pub fn system_quality(seed: GameSeed, system_id: StarId) -> f64 {
    let sys = system::generate(seed, system_id);
    let mut score = 0.0;
    let mut has_resource = [false; Resource::ALL.len()];
    for p in &sys.planets {
        score += f64::from(p.total_slots());
        if matches!(p.biome(), Biome::Oceanic | Biome::Terran) {
            score += CRADLE_BONUS;
        }
        for r in Resource::ALL {
            has_resource[r.ordinal()] |= p.base_yields().get(r) > 0;
        }
    }
    let distinct = has_resource.iter().filter(|&&h| h).count();
    score + distinct as f64 * RESOURCE_ACCESS_BONUS
}

/// Neighbourhood quality of `home`: the summed [`system_quality`] of every
/// system within `max_hops` lane hops, the home itself included. A star that
/// is not in the graph scores as an isolated system.
#[must_use]
pub fn neighbourhood_quality(
    seed: GameSeed,
    graph: &LaneGraph,
    home: StarId,
    max_hops: u32,
) -> f64 {
    match graph.node_index(home) {
        Some(node) => Scratch::new(seed, graph).neighbourhood_quality(node, max_hops),
        None => system_quality(seed, home),
    }
}

/// Chooses one home system per faction over a generated region.
pub fn place(
    seed: GameSeed,
    graph: &LaneGraph,
    config: &HomePlacementConfig,
) -> Result<HomePlacement, HomePlacementError> {
    let ids = graph.star_ids();
    let wanted = config.faction_count() as usize;

    // 1. Candidates, in ascending id order.
    let mut candidates: Vec<usize> = (0..ids.len())
        .filter(|&node| config.admits(&system::generate(seed, ids[node])))
        .collect();
    candidates.sort_by_key(|&node| ids[node]);

    if candidates.len() < wanted {
        return Err(HomePlacementError::NotEnoughCandidates {
            home_biome: config.home_biome(),
            min_home_planet_count: config.min_home_planet_count(),
            min_home_biome_yield: config.min_home_biome_yield(),
            found: candidates.len(),
            needed: config.faction_count(),
        });
    }

    // 2. Neighbourhood quality per candidate.
    let mut scratch = Scratch::new(seed, graph);
    let mut ranked: Vec<Scored> = candidates
        .iter()
        .map(|&node| Scored {
            node,
            quality: scratch.neighbourhood_quality(node, config.neighbourhood_hops()),
            // Seeded selection key: lets different seeds pick different, equally
            // fair sets from the same band. Compared as a signed value.
            pick_order: hash::combine([
                seed.to_bits(),
                ids[node].to_bits(),
                Salt::HomeTiebreak.value(),
            ])
            .cast_signed(),
        })
        .collect();

    // 3. Rank by (quality descending, id ascending) — a total order.
    ranked.sort_by(|x, y| {
        javafp::double_compare(-x.quality, -y.quality).then_with(|| ids[x.node].cmp(&ids[y.node]))
    });

    // 4. Slide the fairness band down from the best anchor; the first band
    //    that yields a full separated set wins.
    let mut band: Vec<Scored> = Vec::new();
    for anchor in 0..=(ranked.len() - wanted) {
        let floor = ranked[anchor].quality * (1.0 - config.quality_tolerance_fraction());
        band.clear();
        band.extend(ranked[anchor..].iter().take_while(|c| c.quality >= floor));
        band.sort_by(|x, y| {
            x.pick_order
                .cmp(&y.pick_order)
                .then_with(|| ids[x.node].cmp(&ids[y.node]))
        });

        if let Some(mut chosen) =
            scratch.pick_separated(&band, wanted, config.min_separation_hops())
        {
            chosen.sort_by_key(|c| ids[c.node]);
            return Ok(HomePlacement {
                home_star_ids: chosen.iter().map(|c| ids[c.node]).collect(),
                home_qualities: chosen.iter().map(|c| c.quality).collect(),
            });
        }
    }

    Err(HomePlacementError::NoSeparatedBalancedSet {
        faction_count: config.faction_count(),
        min_separation_hops: config.min_separation_hops(),
        quality_tolerance_fraction: config.quality_tolerance_fraction(),
        candidates: candidates.len(),
    })
}

/// A home candidate with its measured quality and seeded selection key.
#[derive(Debug, Clone, Copy)]
struct Scored {
    node: usize,
    quality: f64,
    pick_order: i64,
}

/// Reusable BFS state over one graph, plus a per-node cache of
/// [`system_quality`] (a pure function, so caching cannot change results).
struct Scratch<'g> {
    seed: GameSeed,
    graph: &'g LaneGraph,
    system_quality: Vec<Option<f64>>,
    /// `visited[node] == epoch` marks a node as seen in the current search.
    visited: Vec<u32>,
    epoch: u32,
    queue: VecDeque<(u32, u32)>,
}

impl<'g> Scratch<'g> {
    fn new(seed: GameSeed, graph: &'g LaneGraph) -> Self {
        let n = graph.star_count();
        Self {
            seed,
            graph,
            system_quality: vec![None; n],
            visited: vec![0; n],
            epoch: 0,
            queue: VecDeque::new(),
        }
    }

    /// Starts a new search from `start`.
    fn begin(&mut self, start: usize) {
        if self.epoch == u32::MAX {
            self.visited.fill(0);
            self.epoch = 0;
        }
        self.epoch += 1;
        self.queue.clear();
        self.visited[start] = self.epoch;
        self.queue.push_back((start as u32, 0));
    }

    /// Pops the next node in breadth-first order and enqueues its unseen
    /// neighbours unless it sits at `max_depth`. Returns `(node, depth)`.
    fn step(&mut self, max_depth: u32) -> Option<(usize, u32)> {
        let (node, depth) = self.queue.pop_front()?;
        if depth < max_depth {
            for &next in self.graph.neighbour_nodes(node as usize) {
                if self.visited[next as usize] != self.epoch {
                    self.visited[next as usize] = self.epoch;
                    self.queue.push_back((next, depth + 1));
                }
            }
        }
        Some((node as usize, depth))
    }

    fn quality_of(&mut self, node: usize) -> f64 {
        if let Some(q) = self.system_quality[node] {
            return q;
        }
        let q = system_quality(self.seed, self.graph.star_ids()[node]);
        self.system_quality[node] = Some(q);
        q
    }

    /// Bounded BFS summing system quality in visit order.
    fn neighbourhood_quality(&mut self, home: usize, max_hops: u32) -> f64 {
        let mut total = 0.0;
        self.begin(home);
        while let Some((node, _)) = self.step(max_hops) {
            total += self.quality_of(node);
        }
        total
    }

    /// Greedily takes up to `wanted` candidates from `order`, accepting one
    /// only if no already-chosen home lies within `min_hops - 1` hops of it.
    /// Returns the full set or `None` if the band cannot supply one.
    fn pick_separated(
        &mut self,
        order: &[Scored],
        wanted: usize,
        min_hops: u32,
    ) -> Option<Vec<Scored>> {
        let mut chosen: Vec<Scored> = Vec::with_capacity(wanted);
        for &cand in order {
            if chosen.len() == wanted {
                break;
            }
            if chosen.is_empty() || self.separated_from_all(cand.node, &chosen, min_hops) {
                chosen.push(cand);
            }
        }
        (chosen.len() == wanted).then_some(chosen)
    }

    /// One BFS out to `min_hops - 1` hops: the candidate is too close iff a
    /// chosen home is reached (its true hop distance is below `min_hops`).
    fn separated_from_all(&mut self, cand: usize, chosen: &[Scored], min_hops: u32) -> bool {
        self.begin(cand);
        while self.step(min_hops - 1).is_some() {}
        chosen
            .iter()
            .all(|home| self.visited[home.node] != self.epoch)
    }
}
