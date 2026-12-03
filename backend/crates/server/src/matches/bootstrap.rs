//! Match bootstrap: the initial [`GameState`] and its static scene, derived purely from
//! `(seed, factionCount, balance profile, size)`.
//!
//! A port of the Java `MatchBootstrap`, with three deliberate differences:
//!
//! * the starting stockpile comes from the balance profile (`progression.starterStockpile`),
//!   not a hard-coded "rich" bundle;
//! * neutral systems are *grown around the homes* (each faction in turn takes the lowest-id
//!   planeted star adjacent to its territory) instead of being the lowest-id stars of the
//!   region, so every faction has colonisation targets next door;
//! * disconnected parts of the active region are joined along their *shortest* real route
//!   (Kruskal over lane travel time) instead of all being wired to one hub system.
//!
//! The scene (lane network, adjacency, star positions) is never persisted: it is recomputed
//! from the same inputs on load, which is why this module must stay deterministic — no
//! clock, no unseeded randomness, no hash-map iteration.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    sync::Arc,
};

use stellar_engine::{
    config::BalanceProfile,
    map::LaneNetwork,
    progression::{self, GalaxySizeClass},
    state::{
        ActiveSystem, Faction, FactionId, Fleet, FleetId, FleetStance, GameState, GameStatus,
        ResourceBundle, Ship, SystemId,
    },
};
use stellar_galaxy::{
    Biome, Cell, GalaxyShape, GameSeed, HomePlacementConfig, LaneGraph, Star, StarId, hash, home,
    lane, starfield, system,
};
use stellar_orchestrator::{PromotionService, SystemAddress, SystemAdjacency};

/// Fewest factions a match seats.
pub const MIN_FACTIONS: usize = 2;
/// Most factions a match seats.
pub const MAX_FACTIONS: usize = 8;

/// The region grows from the cell at the galactic origin, one ring at a time…
const FIRST_CELL_RADIUS: i32 = 2;
/// …up to this many rings.
const CELL_RADIUS_CAP: i32 = 12;
/// Candidate anchor points drawn for a big galaxy; the densest one hosts the match.
const ANCHOR_CANDIDATES: u64 = 24;
/// Anchors are drawn within this fraction of the radius, clear of the rim.
const ANCHOR_EXTENT: f64 = 0.6;
/// Hash domain of the anchor draw (never shared with catalog placement).
const ANCHOR_DOMAIN: u64 = 0x414E_4348_4F52_0001;
/// Travel time given to a bridge between two parts the lane graph does not connect at all.
const UNREACHABLE_BRIDGE_TICKS: u32 = 32;
/// The ship every faction starts with.
const STARTER_SHIP_SPEC: &str = "scout";

/// How much neutral space a match starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GalaxySize {
    /// One neutral system per faction.
    Small,
    /// Two neutral systems per faction.
    Medium,
    /// Three neutral systems per faction.
    Large,
}

impl GalaxySize {
    /// Every size, smallest first.
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];

    /// The wire name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Small => "SMALL",
            Self::Medium => "MEDIUM",
            Self::Large => "LARGE",
        }
    }

    /// Parses a wire name (case-insensitive).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|size| size.name().eq_ignore_ascii_case(name))
    }

    /// The size a profile implies when the request names none.
    #[must_use]
    pub fn of_profile(profile: &BalanceProfile) -> Self {
        match progression::size_class_of(profile) {
            GalaxySizeClass::Small => Self::Small,
            GalaxySizeClass::Large => Self::Large,
        }
    }

    /// Neutral systems dealt per faction.
    #[must_use]
    pub const fn neutrals_per_faction(self) -> usize {
        match self {
            Self::Small => 1,
            Self::Medium => 2,
            Self::Large => 3,
        }
    }
}

/// Where an active system sits in the procedural galaxy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScenePoint {
    /// The procedural star behind the system.
    pub star: StarId,
    /// Galactic x.
    pub x: f64,
    /// Galactic y.
    pub y: f64,
}

/// The static inputs of a match that are not part of [`GameState`]. Cheap to clone.
#[derive(Debug, Clone)]
pub struct MatchScene {
    /// The active-region lane graph (validation and resolution).
    pub network: Arc<LaneNetwork>,
    /// Lane adjacency (fog-of-war sensor range).
    pub adjacency: SystemAdjacency,
    /// Star id and galactic position of every system the match started with.
    pub points: Arc<BTreeMap<SystemId, ScenePoint>>,
}

/// A freshly bootstrapped match.
#[derive(Debug, Clone)]
pub struct Bootstrap {
    /// The initial state: `CREATED`, tick 0.
    pub state: GameState,
    /// Its static scene.
    pub scene: MatchScene,
}

/// The match could not be laid out.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BootstrapError {
    /// The faction count is outside `MIN_FACTIONS..=MAX_FACTIONS`.
    #[error("faction count must be within {MIN_FACTIONS}..={MAX_FACTIONS}")]
    FactionCount,
    /// The generated region cannot seat the factions.
    #[error("the generated region is too sparse: {0}")]
    Sparse(String),
    /// A generator rejected its own output (a bug, surfaced instead of panicking).
    #[error("galaxy generation failed: {0}")]
    Generation(String),
}

/// The engine faction ids of a match: `faction-1` … `faction-N`.
#[must_use]
pub fn faction_ids(faction_count: usize) -> Vec<FactionId> {
    (1..=faction_count)
        .map(|i| FactionId::new(format!("faction-{i}")))
        .collect()
}

/// Builds the initial state and scene of a match in the small galaxy; see [`build_in`].
///
/// # Errors
/// [`BootstrapError`] when the region cannot seat `faction_count` factions.
pub fn build(
    seed: i64,
    faction_count: usize,
    profile: &BalanceProfile,
    size: GalaxySize,
) -> Result<Bootstrap, BootstrapError> {
    build_in(seed, GalaxyShape::SMALL, faction_count, profile, size)
}

/// Builds the initial state and scene. Pure and deterministic; CPU-bound (run it on the
/// blocking pool).
///
/// The playable region is a bounded block of cells grown from an anchor cell — the galactic
/// origin in the small galaxy, a seed-chosen dense spot in a bigger one ([`region_anchor`]).
/// The catalog is never iterated: whatever the galaxy size, at most
/// `(CELL_RADIUS_CAP + 1)^2` cells are generated and the active systems stay in the dozens.
///
/// # Errors
/// [`BootstrapError`] when the region cannot seat `faction_count` factions.
pub fn build_in(
    seed: i64,
    shape: GalaxyShape,
    faction_count: usize,
    profile: &BalanceProfile,
    size: GalaxySize,
) -> Result<Bootstrap, BootstrapError> {
    if !(MIN_FACTIONS..=MAX_FACTIONS).contains(&faction_count) {
        return Err(BootstrapError::FactionCount);
    }
    let game_seed = GameSeed::new(seed);
    let neutral_target = faction_count * size.neutrals_per_faction();
    let stars = region_stars(game_seed, shape, faction_count, neutral_target)?;
    let graph =
        lane::generate(game_seed, &stars).map_err(|e| BootstrapError::Generation(e.to_string()))?;
    let homes = place_homes(game_seed, &graph, faction_count, profile);
    if homes.len() < faction_count {
        return Err(BootstrapError::Sparse(format!(
            "only {} home systems for {faction_count} factions",
            homes.len()
        )));
    }
    let neutrals = grow_neutrals(game_seed, &graph, &homes, neutral_target);

    let ids = faction_ids(faction_count);
    let promotion = PromotionService::new();
    let starter = &profile.progression.starter_stockpile;
    let mut state = GameState::new(
        seed,
        0,
        GameStatus::Created,
        profile.name.clone(),
        profile.version,
    );
    let generation = |e: stellar_orchestrator::promotion::AddressError| {
        BootstrapError::Generation(e.to_string())
    };
    for (index, (fid, home_star)) in ids.iter().zip(&homes).enumerate() {
        let home = SystemAddress::to_system_id(*home_star);
        state.put_system(promotion.promote(seed, &home, fid).map_err(generation)?);
        state.put_faction(Faction::new(
            fid.clone(),
            format!("Sovereign-{}", index + 1),
            0.0,
            ResourceBundle::new(
                starter.energy,
                starter.minerals,
                starter.food,
                starter.tech,
                starter.influence,
            ),
            BTreeMap::new(),
        ));
        state.put_fleet(Fleet::stationed(
            FleetId::new(format!("fleet-{}", index + 1)),
            fid.clone(),
            home,
            FleetStance::Balanced,
            vec![Ship::new(STARTER_SHIP_SPEC, 1)],
        ));
    }
    // Neutral systems carry their real planet roster (so colonisation has targets): promote
    // for the seed-derived roster, then strip the owner.
    for star in &neutrals {
        let id = SystemAddress::to_system_id(*star);
        let promoted = promotion.promote(seed, &id, &ids[0]).map_err(generation)?;
        state.put_system(ActiveSystem {
            owner: None,
            population: 0,
            loyalty: PromotionService::FOUNDING_LOYALTY,
            ..promoted
        });
    }

    let active: BTreeSet<StarId> = homes.iter().chain(&neutrals).copied().collect();
    let network = lane_network(&graph, &active)?;
    let adjacency = SystemAdjacency::from_network(&network, state.systems.keys());
    let position: BTreeMap<StarId, &Star> = stars.iter().map(|s| (s.id, s)).collect();
    let points = active
        .iter()
        .filter_map(|star| {
            position.get(star).map(|s| {
                (
                    SystemAddress::to_system_id(*star),
                    ScenePoint {
                        star: *star,
                        x: s.pos.x,
                        y: s.pos.y,
                    },
                )
            })
        })
        .collect();
    Ok(Bootstrap {
        state,
        scene: MatchScene {
            network: Arc::new(network),
            adjacency,
            points: Arc::new(points),
        },
    })
}

/// The cell the playable region grows from.
///
/// The small galaxy keeps its historical anchor, the origin. A bigger galaxy draws
/// [`ANCHOR_CANDIDATES`] points from the seed inside the central
/// [`ANCHOR_EXTENT`] of the disc and takes the densest (first on a tie) — an arm crest or
/// the bulge, so the region is as populated as the small galaxy's. Bounded work: a
/// handful of hashes and density evaluations, no star is generated.
#[must_use]
pub fn region_anchor(seed: GameSeed, shape: GalaxyShape) -> Cell {
    if shape == GalaxyShape::SMALL {
        return Cell::new(0, 0);
    }
    let extent = ANCHOR_EXTENT * shape.r_max();
    let mut best = (f64::NEG_INFINITY, Cell::new(0, 0));
    for i in 0..ANCHOR_CANDIDATES {
        let h = hash::combine([seed.to_bits(), ANCHOR_DOMAIN, shape.id(), i]);
        let x = (hash::to_unit_f64(hash::combine([h, 1])) * 2.0 - 1.0) * extent;
        let y = (hash::to_unit_f64(hash::combine([h, 2])) * 2.0 - 1.0) * extent;
        let density = shape.density_at(x, y);
        if density > best.0 {
            best = (density, Cell::containing(x, y));
        }
    }
    best.1
}

/// The stars of the smallest square of cells at the region anchor that holds enough of
/// them, ordered by (signed) id.
fn region_stars(
    seed: GameSeed,
    shape: GalaxyShape,
    faction_count: usize,
    neutral_target: usize,
) -> Result<Vec<Star>, BootstrapError> {
    // Homes, their neutrals, and room for the fairness guard to choose from.
    let needed = faction_count * 2 + neutral_target + 4;
    let anchor = region_anchor(seed, shape);
    let mut stars = Vec::new();
    for radius in FIRST_CELL_RADIUS..=CELL_RADIUS_CAP {
        stars.clear();
        for cx in 0..=radius {
            for cy in 0..=radius {
                let cell = Cell::new(anchor.x + cx, anchor.y + cy);
                stars.extend(starfield::cell_stars_in(seed, shape, cell));
            }
        }
        if stars.len() >= needed {
            break;
        }
    }
    stars.sort_by_key(|s| s.id);
    if stars.len() < faction_count {
        return Err(BootstrapError::Sparse(format!(
            "only {} stars for {faction_count} factions",
            stars.len()
        )));
    }
    Ok(stars)
}

fn galaxy_biome(key: &str) -> Option<Biome> {
    let key = key.trim();
    Biome::ALL
        .into_iter()
        .find(|biome| biome.name().eq_ignore_ascii_case(key))
}

/// One home per faction through the fairness guard; a deterministic separated pick when the
/// region cannot satisfy it, so the match still seats.
fn place_homes(
    seed: GameSeed,
    graph: &LaneGraph,
    faction_count: usize,
    profile: &BalanceProfile,
) -> Vec<StarId> {
    let hp = &profile.home_placement;
    let separation = u32::try_from(hp.min_separation_hops).unwrap_or(1).max(1);
    let fair = || -> Option<Vec<StarId>> {
        let config = HomePlacementConfig::new(
            u32::try_from(faction_count).ok()?,
            separation,
            u32::try_from(hp.neighbourhood_hops).unwrap_or(0),
            hp.quality_tolerance_fraction,
            galaxy_biome(&hp.home_biome)?,
        )
        .ok()?
        .with_economy_floor(
            u32::try_from(hp.min_home_planet_count).unwrap_or(1).max(1),
            hp.min_home_biome_yield,
        )
        .ok()?;
        let placement = home::place(seed, graph, &config).ok()?;
        Some(placement.home_star_ids().to_vec())
    };
    match fair() {
        Some(homes) if homes.len() == faction_count => homes,
        _ => separated_pick(graph, faction_count, separation),
    }
}

fn sorted_ids(graph: &LaneGraph) -> Vec<StarId> {
    let mut ids = graph.star_ids().to_vec();
    ids.sort();
    ids
}

fn separated_pick(graph: &LaneGraph, faction_count: usize, min_separation: u32) -> Vec<StarId> {
    let ids = sorted_ids(graph);
    let mut chosen: Vec<StarId> = Vec::with_capacity(faction_count);
    for candidate in &ids {
        if chosen.len() == faction_count {
            break;
        }
        let hops = hop_distances(graph, *candidate, min_separation);
        let far_enough = chosen
            .iter()
            .all(|home| hops.get(home).is_none_or(|d| *d >= min_separation));
        if far_enough {
            chosen.push(*candidate);
        }
    }
    for candidate in &ids {
        if chosen.len() == faction_count {
            break;
        }
        if !chosen.contains(candidate) {
            chosen.push(*candidate);
        }
    }
    chosen
}

/// Breadth-first hop counts from `from`, out to `limit` hops.
fn hop_distances(graph: &LaneGraph, from: StarId, limit: u32) -> BTreeMap<StarId, u32> {
    let mut seen = BTreeMap::from([(from, 0_u32)]);
    let mut frontier = std::collections::VecDeque::from([from]);
    while let Some(node) = frontier.pop_front() {
        let depth = seen.get(&node).copied().unwrap_or(0);
        if depth >= limit {
            continue;
        }
        for neighbour in graph.neighbours(node) {
            if let std::collections::btree_map::Entry::Vacant(slot) = seen.entry(neighbour) {
                slot.insert(depth + 1);
                frontier.push_back(neighbour);
            }
        }
    }
    seen
}

/// Deals `target` neutral systems round-robin: each faction in turn takes the lowest-id
/// planeted free star adjacent to its territory, or — when its territory is boxed in — the
/// lowest-id planeted free star anywhere.
fn grow_neutrals(
    seed: GameSeed,
    graph: &LaneGraph,
    homes: &[StarId],
    target: usize,
) -> Vec<StarId> {
    let planeted = |star: StarId| !system::generate(seed, star).planets.is_empty();
    let mut taken: BTreeSet<StarId> = homes.iter().copied().collect();
    let mut territories: Vec<BTreeSet<StarId>> =
        homes.iter().map(|home| BTreeSet::from([*home])).collect();
    let mut free: BTreeSet<StarId> = sorted_ids(graph)
        .into_iter()
        .filter(|star| !taken.contains(star) && planeted(*star))
        .collect();
    let mut neutrals = Vec::with_capacity(target);
    'deal: while neutrals.len() < target && !free.is_empty() {
        for territory in &mut territories {
            if neutrals.len() == target {
                break 'deal;
            }
            let adjacent = territory
                .iter()
                .flat_map(|star| graph.neighbours(*star))
                .filter(|star| free.contains(star))
                .min();
            let Some(pick) = adjacent.or_else(|| free.iter().next().copied()) else {
                break 'deal;
            };
            free.remove(&pick);
            taken.insert(pick);
            territory.insert(pick);
            neutrals.push(pick);
        }
    }
    neutrals
}

/// Travel time of the shortest route from `from` to every reachable star.
fn travel_times(graph: &LaneGraph, from: StarId) -> BTreeMap<StarId, u32> {
    let mut best = BTreeMap::from([(from, 0_u32)]);
    let mut queue = BinaryHeap::from([Reverse((0_u32, from))]);
    while let Some(Reverse((cost, node))) = queue.pop() {
        if best.get(&node).is_some_and(|known| *known < cost) {
            continue;
        }
        for lane in graph.lanes_from(node) {
            let Some(next) = lane.other(node) else {
                continue;
            };
            let total = cost.saturating_add(lane.length_ticks());
            if best.get(&next).is_none_or(|known| total < *known) {
                best.insert(next, total);
                queue.push(Reverse((total, next)));
            }
        }
    }
    best
}

/// The lane network of the active region: every real lane between two active systems, plus
/// the cheapest bridges needed to make the region one connected component.
fn lane_network(
    graph: &LaneGraph,
    active: &BTreeSet<StarId>,
) -> Result<LaneNetwork, BootstrapError> {
    let index: BTreeMap<StarId, usize> = active.iter().enumerate().map(|(i, s)| (*s, i)).collect();
    let mut parent: Vec<usize> = (0..active.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }

    let mut edges: Vec<(StarId, StarId, u32)> = Vec::new();
    for lane in graph.lanes() {
        if let (Some(a), Some(b)) = (index.get(&lane.a()), index.get(&lane.b())) {
            edges.push((lane.a(), lane.b(), lane.length_ticks()));
            let (ra, rb) = (find(&mut parent, *a), find(&mut parent, *b));
            if ra != rb {
                parent[ra.max(rb)] = ra.min(rb);
            }
        }
    }

    // Kruskal over the travel time between active systems that are not yet connected.
    let mut candidates: Vec<(u32, StarId, StarId)> = Vec::new();
    for a in active {
        let times = travel_times(graph, *a);
        for b in active.range((std::ops::Bound::Excluded(*a), std::ops::Bound::Unbounded)) {
            let cost = times
                .get(b)
                .copied()
                .unwrap_or(UNREACHABLE_BRIDGE_TICKS)
                .max(1);
            candidates.push((cost, *a, *b));
        }
    }
    candidates.sort();
    for (cost, a, b) in candidates {
        let (ra, rb) = (find(&mut parent, index[&a]), find(&mut parent, index[&b]));
        if ra != rb {
            parent[ra.max(rb)] = ra.min(rb);
            edges.push((a, b, cost));
        }
    }

    let mut builder = LaneNetwork::builder();
    for (a, b, length) in edges {
        builder = builder
            .add_lane(
                SystemAddress::to_system_id(a),
                SystemAddress::to_system_id(b),
                i32::try_from(length).unwrap_or(i32::MAX),
            )
            .map_err(|e| BootstrapError::Generation(e.to_string()))?;
    }
    Ok(builder.build())
}

#[cfg(test)]
mod tests {
    use stellar_engine::hash::sha256_hex;

    use super::*;

    fn profile() -> BalanceProfile {
        BalanceProfile::embedded("small-default").expect("embedded profile")
    }

    fn connected(scene: &MatchScene, state: &GameState) -> bool {
        let Some(start) = state.systems.keys().next() else {
            return true;
        };
        let mut seen = BTreeSet::from([start.clone()]);
        let mut stack = vec![start.clone()];
        while let Some(node) = stack.pop() {
            for next in scene.network.neighbours(&node) {
                if seen.insert(next.clone()) {
                    stack.push(next.clone());
                }
            }
        }
        seen.len() == state.systems.len()
    }

    #[test]
    fn bootstrap_is_deterministic_in_its_inputs() {
        let profile = profile();
        for factions in [2, 4, 8] {
            let a = build(42, factions, &profile, GalaxySize::Small).expect("builds");
            let b = build(42, factions, &profile, GalaxySize::Small).expect("builds");
            assert_eq!(sha256_hex(&a.state), sha256_hex(&b.state));
            assert_eq!(a.scene.network, b.scene.network);
            assert_eq!(a.scene.adjacency, b.scene.adjacency);
            assert_eq!(a.scene.points, b.scene.points);
        }
        let other = build(43, 4, &profile, GalaxySize::Small).expect("builds");
        let base = build(42, 4, &profile, GalaxySize::Small).expect("builds");
        assert_ne!(sha256_hex(&other.state), sha256_hex(&base.state));
    }

    #[test]
    fn every_faction_gets_a_home_a_fleet_and_the_profile_stockpile() {
        let profile = profile();
        for (seed, factions) in [
            (1_i64, 2_usize),
            (42, 4),
            (-7, 6),
            (9_007_199_254_740_991, 8),
        ] {
            let boot = build(seed, factions, &profile, GalaxySize::Medium).expect("builds");
            let state = &boot.state;
            assert!(state.validate().is_ok());
            assert_eq!(state.status, GameStatus::Created);
            assert_eq!(state.tick, 0);
            assert_eq!(state.factions.len(), factions);
            assert_eq!(state.fleets.len(), factions);
            let starter = &profile.progression.starter_stockpile;
            for (fid, faction) in &state.factions {
                assert_eq!(faction.stockpiles.minerals, starter.minerals);
                let homes = state
                    .systems
                    .values()
                    .filter(|s| s.owner.as_ref() == Some(fid))
                    .count();
                assert_eq!(homes, 1, "{fid} owns exactly its home");
            }
            let neutrals: Vec<_> = state
                .systems
                .values()
                .filter(|s| s.owner.is_none())
                .collect();
            assert_eq!(neutrals.len(), factions * 2);
            assert!(
                neutrals.iter().all(|s| !s.planets.is_empty()),
                "neutrals are planeted"
            );
            assert!(
                connected(&boot.scene, state),
                "the active region is connected"
            );
            assert_eq!(boot.scene.points.len(), state.systems.len());
            for id in state.systems.keys() {
                assert!(
                    boot.scene.network.contains(id),
                    "{id} is on the lane network"
                );
            }
        }
    }

    #[test]
    fn size_scales_the_neutral_count_and_bad_counts_are_refused() {
        let profile = profile();
        let count = |size| {
            build(42, 4, &profile, size)
                .expect("builds")
                .state
                .systems
                .values()
                .filter(|s| s.owner.is_none())
                .count()
        };
        assert_eq!(count(GalaxySize::Small), 4);
        assert_eq!(count(GalaxySize::Medium), 8);
        assert_eq!(count(GalaxySize::Large), 12);
        assert_eq!(GalaxySize::of_profile(&profile), GalaxySize::Small);
        assert_eq!(GalaxySize::from_name(" medium "), Some(GalaxySize::Medium));
        assert_eq!(GalaxySize::from_name("huge"), None);
        assert_eq!(
            build(42, 1, &profile, GalaxySize::Small).unwrap_err(),
            BootstrapError::FactionCount
        );
        assert_eq!(
            build(42, 9, &profile, GalaxySize::Small).unwrap_err(),
            BootstrapError::FactionCount
        );
    }

    /// Golden: the small bootstrap is exactly what it was before shapes existed.
    #[test]
    fn small_shape_is_the_historical_bootstrap() {
        let profile = profile();
        for (seed, factions, size) in [
            (42_i64, 4_usize, GalaxySize::Small),
            (-7, 6, GalaxySize::Medium),
            (1, 2, GalaxySize::Large),
        ] {
            let a = build(seed, factions, &profile, size).expect("builds");
            let b = build_in(seed, GalaxyShape::SMALL, factions, &profile, size).expect("builds");
            assert_eq!(sha256_hex(&a.state), sha256_hex(&b.state));
            assert_eq!(a.scene.points, b.scene.points);
        }
        assert_eq!(
            region_anchor(GameSeed::new(42), GalaxyShape::SMALL),
            Cell::new(0, 0)
        );
        // The region itself is the pre-shape expression: the square of cells at the origin,
        // generated by the shape-less starfield, grown until it holds enough stars.
        for (seed, factions, neutrals) in [(42_i64, 4_usize, 4_usize), (-7, 8, 24), (3, 2, 2)] {
            let seed = GameSeed::new(seed);
            let needed = factions * 2 + neutrals + 4;
            let mut want = Vec::new();
            for radius in FIRST_CELL_RADIUS..=CELL_RADIUS_CAP {
                want.clear();
                for cx in 0..=radius {
                    for cy in 0..=radius {
                        want.extend(starfield::generate(seed, Cell::new(cx, cy)));
                    }
                }
                if want.len() >= needed {
                    break;
                }
            }
            want.sort_by_key(|s| s.id);
            let got = region_stars(seed, GalaxyShape::SMALL, factions, neutrals).expect("stars");
            assert_eq!(got, want);
        }
    }

    #[test]
    fn big_shapes_bootstrap_deterministically_in_a_bounded_region() {
        let profile = profile();
        for shape in [
            GalaxyShape::MEDIUM,
            GalaxyShape::LARGE,
            GalaxyShape::COLOSSAL,
        ] {
            let mut anchors = BTreeSet::new();
            for seed in [1_i64, 42, -7, 9_007_199_254_740_991] {
                let started = std::time::Instant::now();
                let a = build_in(seed, shape, 4, &profile, GalaxySize::Large).expect("builds");
                let took = started.elapsed();
                let b = build_in(seed, shape, 4, &profile, GalaxySize::Large).expect("builds");
                assert_eq!(sha256_hex(&a.state), sha256_hex(&b.state), "{shape} {seed}");
                assert_eq!(a.scene.points, b.scene.points);
                assert_eq!(a.scene.network, b.scene.network);
                assert!(a.state.validate().is_ok());
                assert!(connected(&a.scene, &a.state));
                // Active systems stay in the dozens however many stars the galaxy has.
                assert_eq!(a.state.systems.len(), 4 + 12);
                // The whole region sits in the bounded block grown from the anchor.
                let anchor = region_anchor(GameSeed::new(seed), shape);
                let lo = (f64::from(anchor.x) * 50.0, f64::from(anchor.y) * 50.0);
                let span = f64::from(CELL_RADIUS_CAP + 1) * 50.0;
                for p in a.scene.points.values() {
                    assert!((lo.0..lo.0 + span).contains(&p.x), "{shape} {seed}");
                    assert!((lo.1..lo.1 + span).contains(&p.y), "{shape} {seed}");
                    assert!(p.x.hypot(p.y) < shape.r_max());
                }
                // Not the catalog: a debug build lays a match out in well under a second.
                assert!(took < std::time::Duration::from_secs(5), "{took:?}");
                anchors.insert((anchor.x, anchor.y));
            }
            assert!(anchors.len() >= 3, "{shape}: the seed chooses the region");
        }
        // A different shape is a different match for the same seed.
        let small = build(42, 4, &profile, GalaxySize::Small).expect("builds");
        let big =
            build_in(42, GalaxyShape::COLOSSAL, 4, &profile, GalaxySize::Small).expect("builds");
        assert_ne!(sha256_hex(&small.state), sha256_hex(&big.state));
    }
}
