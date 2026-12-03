//! Determinism, connectivity and lane-length properties of the lane-graph
//! generator (the Java `LaneGraphGeneratorTest`, plus construction errors).

mod common;

use std::collections::{BTreeSet, VecDeque};

use common::{bulge_region, fold_graph};
use stellar_galaxy::constants::{LANE_MAX_NEIGHBOURS, LANE_MAX_RADIUS, LANE_MIN_TICKS};
use stellar_galaxy::{
    GameSeed, Lane, LaneError, LaneGraph, LaneGraphError, Star, StarCoords, StarId, lane,
};

const SEED: GameSeed = GameSeed::new(0xC0_FFEE);

/// Pinned by the Java `LaneGraphGeneratorTest.GOLDEN_GRAPH_HASH`.
const GOLDEN_GRAPH_HASH: i64 = 3_784_755_403_516_210_428;

fn star(id: i64, x: f64, y: f64) -> Star {
    Star::new(StarId::new(id), StarCoords::new(x, y))
}

fn graph(seed: GameSeed, region: &[Star]) -> LaneGraph {
    lane::generate(seed, region).expect("unique star ids")
}

fn bulge_graph(seed: GameSeed) -> LaneGraph {
    graph(seed, &bulge_region(seed))
}

/// BFS from the first node must reach every node.
fn assert_connected(g: &LaneGraph) {
    let Some(&start) = g.star_ids().first() else {
        return;
    };
    let mut seen = BTreeSet::from([start]);
    let mut queue = VecDeque::from([start]);
    while let Some(node) = queue.pop_front() {
        for nb in g.neighbours(node) {
            if seen.insert(nb) {
                queue.push_back(nb);
            }
        }
    }
    assert_eq!(seen.len(), g.star_count(), "every node must be reachable");
}

// --- determinism ---------------------------------------------------------

#[test]
fn repeated_calls_are_identical() {
    let region = bulge_region(SEED);
    let (a, b) = (graph(SEED, &region), graph(SEED, &region));
    assert_eq!(fold_graph(&a), fold_graph(&b));
    assert_eq!(a.lanes(), b.lanes());
    assert_eq!(a, b);
}

#[test]
fn input_order_independent() {
    let region = bulge_region(SEED);
    let mut reversed = region.clone();
    reversed.reverse();
    assert_eq!(
        fold_graph(&graph(SEED, &region)),
        fold_graph(&graph(SEED, &reversed))
    );
}

#[test]
fn no_hidden_state() {
    let clean = fold_graph(&bulge_graph(SEED));
    let mut acc = 0;
    for i in 0..20 {
        acc ^= fold_graph(&bulge_graph(GameSeed::new(SEED.get() ^ i)));
    }
    std::hint::black_box(acc);
    assert_eq!(clean, fold_graph(&bulge_graph(SEED)));
}

/// A symmetric cross whose centre is equidistant from more stars than it may
/// link: only the seeded tiebreak can decide which lanes exist.
#[test]
fn seed_breaks_distance_ties() {
    let d = LANE_MAX_RADIUS * 0.4;
    let cross = [
        star(0, 0.0, 0.0),
        star(1, d, 0.0),
        star(2, -d, 0.0),
        star(3, 0.0, d),
        star(4, 0.0, -d),
        star(5, d, d),
        star(6, -d, -d),
        star(7, d, -d),
        star(8, -d, d),
    ];
    let base = fold_graph(&graph(GameSeed::new(1), &cross));
    assert!(
        (2..=40).any(|s| fold_graph(&graph(GameSeed::new(s), &cross)) != base),
        "seed must influence the graph when distances tie"
    );
}

#[test]
fn golden_graph_hash() {
    assert_eq!(
        fold_graph(&bulge_graph(SEED)),
        GOLDEN_GRAPH_HASH,
        "lane graph output changed; this breaks replay of existing matches"
    );
}

// --- structure -----------------------------------------------------------

#[test]
fn nodes_match_region() {
    let region = bulge_region(SEED);
    let g = graph(SEED, &region);
    let ids: BTreeSet<StarId> = region.iter().map(|s| s.id).collect();
    assert_eq!(ids.len(), g.star_count());
    assert!(ids.iter().all(|&id| g.contains(id)));
    // Canonical node order: ascending (signed) id.
    assert!(g.star_ids().windows(2).all(|w| w[0] < w[1]));
    assert_eq!(g.star_ids(), ids.into_iter().collect::<Vec<_>>().as_slice());
}

#[test]
fn lanes_undirected() {
    let g = bulge_graph(SEED);
    for lane in g.lanes() {
        assert!(
            lane.a() < lane.b(),
            "lanes stored canonically a<b: {lane:?}"
        );
        assert!(g.lanes_from(lane.a()).contains(lane), "missing from a-side");
        assert!(g.lanes_from(lane.b()).contains(lane), "missing from b-side");
        assert_eq!(lane.other(lane.a()), Some(lane.b()));
        assert_eq!(lane.other(lane.b()), Some(lane.a()));
    }
    let degree_sum: usize = g.star_ids().iter().map(|&id| g.lanes_from(id).len()).sum();
    assert_eq!(degree_sum, 2 * g.lane_count());
    let distinct: BTreeSet<(StarId, StarId)> = g.lanes().iter().map(|l| (l.a(), l.b())).collect();
    assert_eq!(distinct.len(), g.lane_count(), "no duplicate lanes");
}

#[test]
fn neighbours_follow_adjacency_order() {
    let g = bulge_graph(SEED);
    for &id in g.star_ids() {
        let via_lanes: Vec<StarId> = g
            .lanes_from(id)
            .iter()
            .filter_map(|l| l.other(id))
            .collect();
        assert_eq!(g.neighbours(id).collect::<Vec<_>>(), via_lanes);
    }
    let unknown = StarId::new(42);
    assert!(!g.contains(unknown));
    assert!(g.lanes_from(unknown).is_empty());
    assert_eq!(g.neighbours(unknown).count(), 0);
}

#[test]
fn degree_bounded() {
    let g = bulge_graph(SEED);
    for &id in g.star_ids() {
        let deg = g.lanes_from(id).len();
        assert!(deg >= 1, "no isolated node allowed; {id} deg={deg}");
        assert!(
            deg <= LANE_MAX_NEIGHBOURS * 4,
            "degree implausibly high for {id}: {deg}"
        );
    }
}

// --- connectivity --------------------------------------------------------

#[test]
fn region_is_connected() {
    assert_connected(&bulge_graph(SEED));
}

#[test]
fn connectivity_robust_across_seeds() {
    for s in 1..=12 {
        let seed = GameSeed::new(s);
        let region = bulge_region(seed);
        if region.len() >= 2 {
            assert_connected(&graph(seed, &region));
        }
    }
}

/// Stars spaced far beyond the lane radius get no proximity lanes; the
/// connectivity pass must still join them, with a spanning tree and no more.
#[test]
fn sparse_region_bridged() {
    let gap = LANE_MAX_RADIUS * 3.0;
    let sparse: Vec<Star> = (0..6)
        .map(|i| star(1000 + i, i as f64 * gap, 0.0))
        .collect();
    let g = graph(SEED, &sparse);
    assert_connected(&g);
    assert_eq!(g.lane_count(), 5);
    // The minimum spanning tree of a line is the chain of consecutive stars.
    for (i, lane) in g.lanes().iter().enumerate() {
        assert_eq!(
            lane.b().get() - lane.a().get(),
            1,
            "lane #{i} links neighbours: {lane:?}"
        );
        assert_eq!(lane.length_ticks(), lane::travel_ticks(gap));
    }
}

#[test]
fn degenerate_regions() {
    let empty = graph(SEED, &[]);
    assert_eq!((empty.star_count(), empty.lane_count()), (0, 0));
    let single = graph(SEED, &[star(7, 1.0, 2.0)]);
    assert_eq!((single.star_count(), single.lane_count()), (1, 0));
    assert!(single.lanes_from(StarId::new(7)).is_empty());
    // Coincident stars: zero distance still costs the minimum tick.
    let twins = graph(SEED, &[star(1, 5.0, 5.0), star(2, 5.0, 5.0)]);
    assert_eq!(twins.lanes().len(), 1);
    assert_eq!(twins.lanes()[0].length_ticks(), LANE_MIN_TICKS);
}

#[test]
fn duplicate_star_ids_are_rejected() {
    let region = [star(1, 0.0, 0.0), star(2, 10.0, 0.0), star(1, 20.0, 0.0)];
    assert_eq!(
        lane::generate(SEED, &region),
        Err(LaneGraphError::DuplicateStar(StarId::new(1)))
    );
}

/// Non-finite and astronomically large coordinates must not panic, loop or
/// break connectivity (they bypass the spatial grid).
#[test]
fn hostile_coordinates_are_handled() {
    let region = [
        star(1, 0.0, 0.0),
        star(2, 10.0, 0.0),
        star(3, f64::NAN, 0.0),
        star(4, f64::INFINITY, f64::NEG_INFINITY),
        star(5, 1e300, -1e300),
        star(6, 20.0, 5.0),
    ];
    let g = graph(SEED, &region);
    assert_eq!(g.star_count(), 6);
    assert_connected(&g);
    assert!(g.lanes().iter().all(|l| l.length_ticks() >= LANE_MIN_TICKS));
    assert_eq!(g, graph(SEED, &region));
}

/// The grid-accelerated proximity pass must give the same graph whether or
/// not the grid is in play: shifting every star by a huge offset that is
/// exactly representable disables the grid without changing any distance.
#[test]
fn grid_and_exhaustive_scans_agree() {
    let seed = GameSeed::new(9);
    let near = bulge_region(seed);
    let offset = 2f64.powi(31); // above the grid's coordinate limit
    let far: Vec<Star> = near
        .iter()
        .map(|s| {
            // Snap to a grid coarse enough that adding the offset is exact.
            let snap = |w: f64| (w * 1024.0).round() / 1024.0;
            Star::new(
                s.id,
                StarCoords::new(snap(s.pos.x) + offset, snap(s.pos.y) + offset),
            )
        })
        .collect();
    let snapped: Vec<Star> = far
        .iter()
        .map(|s| Star::new(s.id, StarCoords::new(s.pos.x - offset, s.pos.y - offset)))
        .collect();
    assert_eq!(graph(seed, &snapped), graph(seed, &far));
}

// --- lane length ---------------------------------------------------------

#[test]
fn travel_ticks_monotonic() {
    let mut prev = lane::travel_ticks(0.0);
    assert_eq!(prev, LANE_MIN_TICKS, "zero distance floors to min ticks");
    for half_units in 0..=1000 {
        let d = f64::from(half_units) * 0.5;
        let t = lane::travel_ticks(d);
        assert!(t >= LANE_MIN_TICKS, "below min at d={d}");
        assert!(
            t >= prev,
            "ticks must be non-decreasing in distance at d={d}"
        );
        prev = t;
    }
    assert_eq!(lane::travel_ticks(200.0), 10);
    assert_eq!(lane::travel_ticks(30.0), 2, "1.5 rounds half up");
    assert_eq!(lane::travel_ticks(50.0), 3, "2.5 rounds half up");
    assert_eq!(lane::travel_ticks(f64::NAN), LANE_MIN_TICKS);
    assert_eq!(lane::travel_ticks(f64::INFINITY), i32::MAX as u32);
}

#[test]
fn lane_lengths_derived_from_distance() {
    let region = bulge_region(SEED);
    let g = graph(SEED, &region);
    let pos = |id: StarId| {
        region
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.pos)
            .expect("lane endpoints are region stars")
    };
    for lane in g.lanes() {
        let (pa, pb) = (pos(lane.a()), pos(lane.b()));
        let (dx, dy) = (pa.x - pb.x, pa.y - pb.y);
        let dist = (dx * dx + dy * dy).sqrt();
        assert_eq!(lane.length_ticks(), lane::travel_ticks(dist), "{lane:?}");
    }
}

// --- value types ---------------------------------------------------------

#[test]
fn lane_validation() {
    let (a, b) = (StarId::new(1), StarId::new(2));
    assert_eq!(Lane::new(a, a, 3), Err(LaneError::SelfLoop(a)));
    assert_eq!(Lane::new(a, b, 0), Err(LaneError::TooShort(0)));
    let lane = Lane::new(b, a, 3).expect("valid lane");
    assert_eq!((lane.a(), lane.b(), lane.length_ticks()), (b, a, 3));
    assert!(lane.touches(a) && lane.touches(b) && !lane.touches(StarId::new(3)));
    assert_eq!(lane.other(StarId::new(3)), None);
    assert_eq!(
        serde_json::to_string(&lane).expect("serialisable"),
        r#"{"a":2,"b":1,"lengthTicks":3}"#
    );
}

#[test]
fn from_parts_validates_and_preserves_order() {
    let ids: Vec<StarId> = [5, 1, 9].map(StarId::new).to_vec();
    let lanes = vec![
        Lane::new(ids[2], ids[0], 2).expect("valid lane"),
        Lane::new(ids[0], ids[1], 4).expect("valid lane"),
    ];
    let g = LaneGraph::from_parts(ids.clone(), lanes.clone()).expect("valid graph");
    assert_eq!(g.star_ids(), ids.as_slice());
    assert_eq!(g.lanes(), lanes.as_slice());
    assert_eq!(g.lanes_from(ids[0]), lanes.as_slice());
    assert_eq!(
        g.neighbours(ids[0]).collect::<Vec<_>>(),
        vec![ids[2], ids[1]]
    );

    assert_eq!(
        LaneGraph::from_parts(vec![ids[0], ids[0]], Vec::new()),
        Err(LaneGraphError::DuplicateStar(ids[0]))
    );
    let stray = Lane::new(ids[0], StarId::new(77), 1).expect("valid lane");
    assert_eq!(
        LaneGraph::from_parts(ids, vec![stray]),
        Err(LaneGraphError::UnknownEndpoint(StarId::new(77)))
    );
}
