//! The natural-lane graph: the static travel skeleton of a playable region,
//! and the pure function `(gameSeed, region stars) -> LaneGraph` that builds it.
//!
//! # Algorithm
//!
//! 1. **Canonical node order.** Stars are sorted by id (signed order), so the
//!    caller's list order cannot influence the result.
//! 2. **Proximity lanes.** In node order, each star links to its
//!    [`LANE_MAX_NEIGHBOURS`] nearest other stars within [`LANE_MAX_RADIUS`].
//!    A lane that already exists (the other endpoint chose us first) still
//!    uses up one of the star's picks. Candidates are ranked by squared
//!    distance, then a seeded tiebreak hash, then id — a strict total order
//!    that never depends on float equality or list order.
//! 3. **Connectivity.** If the region is still split, components are joined by
//!    the minimum spanning forest over all cross-component pairs under the
//!    same total order (Kruskal), appended in ascending order. Every region is
//!    therefore connected and pathfinding always has a route.
//!
//! A lane's length is `round(distance * LANE_TICKS_PER_UNIT)` ticks, floored at
//! [`LANE_MIN_TICKS`].
//!
//! # Complexity
//!
//! The reference implementation is `O(n^2)` in both passes and materialises
//! every pair to bridge. This one produces the identical graph but finds
//! proximity candidates through a uniform grid (near-linear for real regions)
//! and bridges with Borůvka rounds in `O(n)` memory: under a strict total
//! order the minimum spanning forest is unique, so sorting its edges
//! reproduces Kruskal's insertion order exactly.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::Serialize;
use thiserror::Error;

use crate::constants::{LANE_MAX_NEIGHBOURS, LANE_MAX_RADIUS, LANE_MIN_TICKS, LANE_TICKS_PER_UNIT};
use crate::hash::{self, Salt};
use crate::javafp;
use crate::star::{GameSeed, Star, StarId};

/// Why a [`Lane`] could not be constructed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum LaneError {
    /// Both endpoints are the same star.
    #[error("a lane cannot connect star {0} to itself")]
    SelfLoop(StarId),
    /// The travel cost is below [`LANE_MIN_TICKS`].
    #[error("lane length must be at least {LANE_MIN_TICKS} tick(s) but was {0}")]
    TooShort(u32),
}

/// One undirected, tick-weighted edge of the travel skeleton. `(a, b)` and
/// `(b, a)` denote the same physical lane; generated graphs store each lane
/// once with `a < b` (signed id order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lane {
    a: StarId,
    b: StarId,
    length_ticks: u32,
}

impl Lane {
    /// Builds a lane between two distinct stars with a positive travel cost.
    pub fn new(a: StarId, b: StarId, length_ticks: u32) -> Result<Self, LaneError> {
        if a == b {
            return Err(LaneError::SelfLoop(a));
        }
        if length_ticks < LANE_MIN_TICKS {
            return Err(LaneError::TooShort(length_ticks));
        }
        Ok(Self { a, b, length_ticks })
    }

    /// One endpoint (the smaller id in generated graphs).
    #[must_use]
    pub const fn a(&self) -> StarId {
        self.a
    }

    /// The other endpoint.
    #[must_use]
    pub const fn b(&self) -> StarId {
        self.b
    }

    /// Travel cost in ticks (at least [`LANE_MIN_TICKS`]).
    #[must_use]
    pub const fn length_ticks(&self) -> u32 {
        self.length_ticks
    }

    /// The star at the far end from `star`, or `None` if `star` is not an endpoint.
    #[must_use]
    pub fn other(&self, star: StarId) -> Option<StarId> {
        if star == self.a {
            Some(self.b)
        } else if star == self.b {
            Some(self.a)
        } else {
            None
        }
    }

    /// Whether `star` is one of the endpoints.
    #[must_use]
    pub fn touches(&self, star: StarId) -> bool {
        star == self.a || star == self.b
    }
}

/// Why a [`LaneGraph`] could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum LaneGraphError {
    /// The same star id appears more than once in the node list.
    #[error("star {0} appears more than once in the region")]
    DuplicateStar(StarId),
    /// A lane references a star that is not a node of the graph.
    #[error("lane endpoint {0} is not a star of the region")]
    UnknownEndpoint(StarId),
    /// The region has more stars than the graph can index.
    #[error("region of {0} stars exceeds the supported maximum of {max}", max = u32::MAX)]
    TooManyStars(usize),
}

/// An immutable natural-lane graph over a bounded region.
///
/// Nodes are star ids; edges are [`Lane`]s. Iteration order is part of the
/// contract: [`star_ids`](Self::star_ids) and [`lanes`](Self::lanes) keep the
/// generator's order (ids ascending; lanes in creation order), and
/// [`lanes_from`](Self::lanes_from) lists a star's lanes in creation order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneGraph {
    star_ids: Vec<StarId>,
    index: BTreeMap<StarId, u32>,
    lanes: Vec<Lane>,
    /// CSR adjacency: node `i` owns `adj[adj_start[i]..adj_start[i + 1]]`.
    adj_start: Vec<u32>,
    adj: Vec<Lane>,
    /// Node index of the far endpoint of the matching `adj` entry.
    adj_node: Vec<u32>,
}

impl LaneGraph {
    /// Assembles a graph from explicit nodes and lanes, preserving both
    /// orders. This is how a persisted or hand-authored graph is rebuilt; the
    /// generator's output round-trips through it unchanged.
    pub fn from_parts(star_ids: Vec<StarId>, lanes: Vec<Lane>) -> Result<Self, LaneGraphError> {
        if u32::try_from(star_ids.len()).is_err() {
            return Err(LaneGraphError::TooManyStars(star_ids.len()));
        }
        let mut index = BTreeMap::new();
        for (i, &id) in star_ids.iter().enumerate() {
            if index.insert(id, i as u32).is_some() {
                return Err(LaneGraphError::DuplicateStar(id));
            }
        }
        let lookup = |id: StarId| {
            index
                .get(&id)
                .copied()
                .ok_or(LaneGraphError::UnknownEndpoint(id))
        };
        let mut endpoints = Vec::with_capacity(lanes.len());
        for lane in &lanes {
            endpoints.push((lookup(lane.a)?, lookup(lane.b)?));
        }
        Ok(Self::assemble(star_ids, index, lanes, &endpoints))
    }

    /// Builds the CSR adjacency. `endpoints[k]` are the node indices of `lanes[k]`.
    fn assemble(
        star_ids: Vec<StarId>,
        index: BTreeMap<StarId, u32>,
        lanes: Vec<Lane>,
        endpoints: &[(u32, u32)],
    ) -> Self {
        let n = star_ids.len();
        let mut adj_start = vec![0u32; n + 1];
        for &(a, b) in endpoints {
            adj_start[a as usize + 1] += 1;
            adj_start[b as usize + 1] += 1;
        }
        for i in 0..n {
            adj_start[i + 1] += adj_start[i];
        }
        let total = adj_start[n] as usize;
        let mut cursor: Vec<u32> = adj_start[..n].to_vec();
        let mut adj: Vec<Option<Lane>> = vec![None; total];
        let mut adj_node = vec![0u32; total];
        for (lane, &(a, b)) in lanes.iter().zip(endpoints) {
            // A lane is appended to its `a` endpoint first, then its `b` endpoint.
            for (from, to) in [(a, b), (b, a)] {
                let slot = cursor[from as usize] as usize;
                adj[slot] = Some(*lane);
                adj_node[slot] = to;
                cursor[from as usize] += 1;
            }
        }
        Self {
            star_ids,
            index,
            lanes,
            adj_start,
            adj: adj.into_iter().flatten().collect(),
            adj_node,
        }
    }

    /// Number of stars (nodes).
    #[must_use]
    pub fn star_count(&self) -> usize {
        self.star_ids.len()
    }

    /// Number of lanes (undirected edges).
    #[must_use]
    pub fn lane_count(&self) -> usize {
        self.lanes.len()
    }

    /// Whether `star` is a node of this graph.
    #[must_use]
    pub fn contains(&self, star: StarId) -> bool {
        self.index.contains_key(&star)
    }

    /// The region's star ids in deterministic (generator) order.
    #[must_use]
    pub fn star_ids(&self) -> &[StarId] {
        &self.star_ids
    }

    /// Every lane once, in deterministic (creation) order.
    #[must_use]
    pub fn lanes(&self) -> &[Lane] {
        &self.lanes
    }

    /// The lanes incident to `star` — the jump options out of that system — in
    /// deterministic order. Empty for a star with no lanes or an unknown id.
    #[must_use]
    pub fn lanes_from(&self, star: StarId) -> &[Lane] {
        match self.node_index(star) {
            Some(node) => &self.adj[self.adj_range(node)],
            None => &[],
        }
    }

    /// The stars one lane hop from `star`, in [`lanes_from`](Self::lanes_from) order.
    pub fn neighbours(&self, star: StarId) -> impl Iterator<Item = StarId> + '_ {
        let range = self
            .node_index(star)
            .map_or(0..0, |node| self.adj_range(node));
        self.adj_node[range]
            .iter()
            .map(|&n| self.star_ids[n as usize])
    }

    /// Dense node index of a star (its position in [`star_ids`](Self::star_ids)).
    pub(crate) fn node_index(&self, star: StarId) -> Option<usize> {
        self.index.get(&star).map(|&i| i as usize)
    }

    fn adj_range(&self, node: usize) -> std::ops::Range<usize> {
        self.adj_start[node] as usize..self.adj_start[node + 1] as usize
    }

    /// Node indices adjacent to `node`, in adjacency order.
    pub(crate) fn neighbour_nodes(&self, node: usize) -> &[u32] {
        &self.adj_node[self.adj_range(node)]
    }

    /// `(far node, lane ticks)` for each lane out of `node`, in adjacency order.
    pub(crate) fn edges_from(&self, node: usize) -> impl Iterator<Item = (usize, u32)> + '_ {
        let range = self.adj_range(node);
        self.adj_node[range.clone()]
            .iter()
            .zip(&self.adj[range])
            .map(|(&to, lane)| (to as usize, lane.length_ticks))
    }
}

/// Travel cost of a lane of the given length:
/// `round(distance * LANE_TICKS_PER_UNIT)`, floored at [`LANE_MIN_TICKS`].
/// Monotonic in distance and never zero.
#[must_use]
pub fn travel_ticks(distance: f64) -> u32 {
    let ticks = javafp::round_to_i64(distance * LANE_TICKS_PER_UNIT);
    let clamped = ticks.clamp(i64::from(LANE_MIN_TICKS), i64::from(i32::MAX));
    u32::try_from(clamped).unwrap_or(LANE_MIN_TICKS)
}

/// Builds the connected natural-lane graph over a region's stars (any order).
///
/// Fails only if the same star id appears twice.
pub fn generate(seed: GameSeed, region: &[Star]) -> Result<LaneGraph, LaneGraphError> {
    if u32::try_from(region.len()).is_err() {
        return Err(LaneGraphError::TooManyStars(region.len()));
    }
    let mut stars: Vec<Star> = region.to_vec();
    stars.sort_by_key(|s| s.id);
    if let Some(dup) = stars.windows(2).find(|w| w[0].id == w[1].id) {
        return Err(LaneGraphError::DuplicateStar(dup[0].id));
    }

    let mut build = Builder::new(seed, &stars);
    build.add_proximity_lanes();
    build.bridge_components();

    let star_ids: Vec<StarId> = stars.iter().map(|s| s.id).collect();
    let index = star_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i as u32))
        .collect();
    let lanes = build
        .edges
        .iter()
        .map(|e| Lane {
            a: star_ids[e.a as usize],
            b: star_ids[e.b as usize],
            length_ticks: e.ticks,
        })
        .collect();
    let endpoints: Vec<(u32, u32)> = build.edges.iter().map(|e| (e.a, e.b)).collect();
    Ok(LaneGraph::assemble(star_ids, index, lanes, &endpoints))
}

/// A lane under construction, as node indices with `a < b`. Because nodes are
/// sorted by id, index order *is* id order.
#[derive(Debug, Clone, Copy)]
struct Edge {
    a: u32,
    b: u32,
    ticks: u32,
}

/// A candidate link between nodes `a < b`, ranked by [`Builder::rank`].
#[derive(Debug, Clone, Copy)]
struct Link {
    a: u32,
    b: u32,
    dist2: f64,
}

/// Mutable scratch for one `generate` call.
struct Builder<'a> {
    seed: GameSeed,
    stars: &'a [Star],
    /// Per-node neighbour indices so far (degree stays small).
    neighbours: Vec<Vec<u32>>,
    edges: Vec<Edge>,
    components: UnionFind,
}

impl<'a> Builder<'a> {
    fn new(seed: GameSeed, stars: &'a [Star]) -> Self {
        Self {
            seed,
            stars,
            neighbours: vec![Vec::new(); stars.len()],
            edges: Vec::new(),
            components: UnionFind::new(stars.len()),
        }
    }

    fn dist2(&self, i: u32, j: u32) -> f64 {
        let (p, q) = (self.stars[i as usize].pos, self.stars[j as usize].pos);
        let dx = p.x - q.x;
        let dy = p.y - q.y;
        dx * dx + dy * dy
    }

    fn link(&self, i: u32, j: u32) -> Link {
        Link {
            a: i.min(j),
            b: i.max(j),
            dist2: self.dist2(i, j),
        }
    }

    /// Seeded tiebreak for a pair, symmetric in its endpoints. Compared as a
    /// signed value. Only evaluated when two distances are exactly equal.
    fn tiebreak(&self, link: &Link) -> i64 {
        let lo = self.stars[link.a as usize].id;
        let hi = self.stars[link.b as usize].id;
        hash::combine([
            self.seed.to_bits(),
            lo.to_bits(),
            hi.to_bits(),
            Salt::LaneTiebreak.value(),
        ])
        .cast_signed()
    }

    /// The strict total order over candidate links: nearer first, then the
    /// seeded tiebreak, then the endpoint ids.
    ///
    /// Proximity candidates of one star share an endpoint, so comparing
    /// `(a, b)` orders them by the other endpoint's id, exactly like ranking
    /// by "the other star's id".
    fn rank(&self, x: &Link, y: &Link) -> Ordering {
        javafp::double_compare(x.dist2, y.dist2)
            .then_with(|| self.tiebreak(x).cmp(&self.tiebreak(y)))
            .then_with(|| (x.a, x.b).cmp(&(y.a, y.b)))
    }

    fn has_lane(&self, i: u32, j: u32) -> bool {
        self.neighbours[i as usize].contains(&j)
    }

    fn attach(&mut self, link: &Link) {
        self.edges.push(Edge {
            a: link.a,
            b: link.b,
            ticks: travel_ticks(link.dist2.sqrt()),
        });
        self.neighbours[link.a as usize].push(link.b);
        self.neighbours[link.b as usize].push(link.a);
        self.components.union(link.a, link.b);
    }

    // --- step 2 of the algorithm: k-nearest within the radius ---------------

    fn add_proximity_lanes(&mut self) {
        let n = self.stars.len() as u32;
        let max_r2 = LANE_MAX_RADIUS * LANE_MAX_RADIUS;
        let grid = ProximityGrid::build(self.stars);
        let mut nearby: Vec<u32> = Vec::new();
        let mut best: Vec<Link> = Vec::with_capacity(LANE_MAX_NEIGHBOURS + 1);

        for i in 0..n {
            // Only the LANE_MAX_NEIGHBOURS best-ranked candidates can ever be
            // linked (each either already has a lane or gets one), so keep a
            // tiny sorted buffer instead of sorting every candidate.
            best.clear();
            nearby.clear();
            match &grid {
                Some(grid) => grid.candidates_near(self.stars[i as usize], &mut nearby),
                None => nearby.extend(0..n),
            }
            for &j in &nearby {
                if j == i {
                    continue;
                }
                let link = self.link(i, j);
                // Written as the negation of "outside the radius" so a NaN
                // distance is kept, exactly like the reference.
                if link.dist2 > max_r2 {
                    continue;
                }
                let at = best.partition_point(|kept| self.rank(kept, &link) == Ordering::Less);
                if at < LANE_MAX_NEIGHBOURS {
                    best.insert(at, link);
                    best.truncate(LANE_MAX_NEIGHBOURS);
                }
            }
            for link in &best {
                if !self.has_lane(link.a, link.b) {
                    self.attach(link);
                }
            }
        }
    }

    // --- step 3: minimum spanning forest over the components -----------------

    fn bridge_components(&mut self) {
        let n = self.stars.len() as u32;
        let mut bridges: Vec<Link> = Vec::new();
        let mut root = vec![0u32; n as usize];
        let mut cheapest: Vec<Option<Link>> = vec![None; n as usize];

        while self.components.count() > 1 {
            for i in 0..n {
                root[i as usize] = self.components.find(i);
            }
            cheapest.fill(None);
            // Borůvka round: the cheapest link leaving each component.
            for i in 0..n {
                for j in (i + 1)..n {
                    let (ri, rj) = (root[i as usize], root[j as usize]);
                    if ri == rj {
                        continue;
                    }
                    let link = self.link(i, j);
                    for r in [ri, rj] {
                        let slot = cheapest[r as usize];
                        if slot.is_none_or(|held| self.rank(&link, &held) == Ordering::Less) {
                            cheapest[r as usize] = Some(link);
                        }
                    }
                }
            }
            // Under a strict total order every such link is in the unique
            // minimum spanning forest; two components may pick the same one.
            for r in 0..n {
                if let Some(link) = cheapest[r as usize]
                    && self.components.union(link.a, link.b)
                {
                    bridges.push(link);
                }
            }
        }

        // Kruskal adds the forest's edges in ascending rank order.
        bridges.sort_by(|x, y| self.rank(x, y));
        for link in &bridges {
            self.attach(link);
        }
    }
}

/// Uniform grid over star positions with cells at least one lane radius wide,
/// so every star within the radius of a point lies in the 3x3 block around it.
///
/// Only built when all coordinates are finite and small enough that the cell
/// index arithmetic is exact to well below one cell; otherwise the caller
/// falls back to scanning every star.
struct ProximityGrid {
    cells: BTreeMap<(i64, i64), Vec<u32>>,
}

impl ProximityGrid {
    /// Wider than `LANE_MAX_RADIUS` so rounding in `w / CELL` cannot matter.
    const CELL: f64 = LANE_MAX_RADIUS * 1.25;
    /// Coordinates beyond this magnitude disable the grid.
    const MAX_COORD: f64 = 1.0e9;

    fn build(stars: &[Star]) -> Option<Self> {
        let in_range = |w: f64| w.abs() <= Self::MAX_COORD; // false for NaN
        if !stars.iter().all(|s| in_range(s.pos.x) && in_range(s.pos.y)) {
            return None;
        }
        let mut cells: BTreeMap<(i64, i64), Vec<u32>> = BTreeMap::new();
        for (i, star) in stars.iter().enumerate() {
            cells.entry(Self::key(star)).or_default().push(i as u32);
        }
        Some(Self { cells })
    }

    fn key(star: &Star) -> (i64, i64) {
        (
            (star.pos.x / Self::CELL).floor() as i64,
            (star.pos.y / Self::CELL).floor() as i64,
        )
    }

    /// Appends the indices of every star in the 3x3 block around `star`
    /// (a superset of the stars within the lane radius; order is irrelevant
    /// because candidates are ranked by a total order afterwards).
    fn candidates_near(&self, star: Star, out: &mut Vec<u32>) {
        let (cx, cy) = Self::key(&star);
        for gx in (cx - 1)..=(cx + 1) {
            for (_, bucket) in self.cells.range((gx, cy - 1)..=(gx, cy + 1)) {
                out.extend_from_slice(bucket);
            }
        }
    }
}

/// Disjoint sets over node indices, tracking the component count.
struct UnionFind {
    parent: Vec<u32>,
    size: Vec<u32>,
    components: usize,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n as u32).collect(),
            size: vec![1; n],
            components: n,
        }
    }

    fn find(&mut self, x: u32) -> u32 {
        let mut root = x;
        while self.parent[root as usize] != root {
            root = self.parent[root as usize];
        }
        let mut cur = x;
        while self.parent[cur as usize] != root {
            cur = std::mem::replace(&mut self.parent[cur as usize], root);
        }
        root
    }

    /// Merges the sets of `x` and `y`; returns whether they were distinct.
    fn union(&mut self, x: u32, y: u32) -> bool {
        let (rx, ry) = (self.find(x), self.find(y));
        if rx == ry {
            return false;
        }
        let (root, child) = if self.size[rx as usize] >= self.size[ry as usize] {
            (rx, ry)
        } else {
            (ry, rx)
        };
        self.parent[child as usize] = root;
        self.size[root as usize] += self.size[child as usize];
        self.components -= 1;
        true
    }

    fn count(&self) -> usize {
        self.components
    }
}
