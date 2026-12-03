//! Deterministic shortest path over a [`LaneGraph`] by summed lane ticks —
//! what movement uses for routes and ETAs.
//!
//! Dijkstra over positive integer lane lengths. The frontier is ordered by
//! `(distance, star id)` and neighbours are relaxed in the graph's adjacency
//! order with strict improvement only, so equal-cost routes resolve the same
//! way on every call: the result is a pure function of `(graph, from, to)`.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use serde::Serialize;

use crate::lane::LaneGraph;
use crate::star::StarId;

/// A shortest route: the stars from origin to destination inclusive, and the
/// summed lane ticks along it (0 when origin and destination coincide).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Path {
    /// Ordered stars `[from, ..., to]`; never empty.
    pub nodes: Vec<StarId>,
    /// Summed lane ticks along the path.
    pub total_ticks: u64,
}

impl Path {
    /// Number of lane hops (edges) along the path.
    #[must_use]
    pub fn hops(&self) -> usize {
        self.nodes.len().saturating_sub(1)
    }
}

/// The minimum-travel-tick path between two stars of `graph`, or `None` if
/// either endpoint is not in the graph or no route exists (which cannot happen
/// on a generated, connected region).
#[must_use]
pub fn shortest_path(graph: &LaneGraph, from: StarId, to: StarId) -> Option<Path> {
    let source = graph.node_index(from)?;
    let target = graph.node_index(to)?;
    if source == target {
        return Some(Path {
            nodes: vec![from],
            total_ticks: 0,
        });
    }

    const UNREACHED: u64 = u64::MAX;
    const NO_PREV: u32 = u32::MAX;
    let ids = graph.star_ids();
    let mut dist = vec![UNREACHED; ids.len()];
    let mut prev = vec![NO_PREV; ids.len()];
    // Min-heap on (tentative distance, star id); the node index rides along.
    let mut frontier = BinaryHeap::new();

    dist[source] = 0;
    frontier.push(Reverse((0u64, from, source)));

    while let Some(Reverse((d, _, node))) = frontier.pop() {
        if d > dist[node] {
            continue; // a stale, superseded entry
        }
        if node == target {
            break; // popped with its final distance
        }
        for (next, ticks) in graph.edges_from(node) {
            let candidate = d.saturating_add(u64::from(ticks));
            if candidate < dist[next] {
                dist[next] = candidate;
                prev[next] = node as u32;
                frontier.push(Reverse((candidate, ids[next], next)));
            }
        }
    }

    if dist[target] == UNREACHED {
        return None;
    }

    // Walk the predecessor chain back to the source, then reverse.
    let mut nodes = vec![to];
    let mut cur = target;
    while cur != source {
        cur = *prev.get(cur).filter(|&&p| p != NO_PREV)? as usize;
        nodes.push(ids[cur]);
    }
    nodes.reverse();
    Some(Path {
        nodes,
        total_ticks: dist[target],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::{BULGE_RADIUS, CELL_SIZE, LANE_MIN_TICKS};
    use crate::lane::{self, Lane};
    use crate::star::{Cell, GameSeed};
    use crate::starfield;

    const SEED: GameSeed = GameSeed::new(0xC0_FFEE);

    fn id(v: i64) -> StarId {
        StarId::new(v)
    }

    fn lane(a: i64, b: i64, ticks: u32) -> Lane {
        Lane::new(id(a), id(b), ticks).expect("valid lane")
    }

    /// A diamond whose lower route is cheaper: top `0-1-2-3` costs 5+2+1 = 8,
    /// bottom `0-4-5-3` costs 1+1+1 = 3.
    fn diamond() -> LaneGraph {
        LaneGraph::from_parts(
            (0..=5).map(id).collect(),
            vec![
                lane(0, 1, 5),
                lane(1, 2, 2),
                lane(2, 3, 1),
                lane(0, 4, 1),
                lane(4, 5, 1),
                lane(3, 5, 1),
            ],
        )
        .expect("valid graph")
    }

    #[test]
    fn picks_cheapest_by_ticks() {
        let p = shortest_path(&diamond(), id(0), id(3)).expect("path");
        assert_eq!(p.nodes, vec![id(0), id(4), id(5), id(3)]);
        assert_eq!(p.total_ticks, 3);
        assert_eq!(p.hops(), 3);
    }

    #[test]
    fn cost_equals_summed_lane_ticks() {
        let g = diamond();
        let p = shortest_path(&g, id(0), id(3)).expect("path");
        let summed: u64 = p
            .nodes
            .windows(2)
            .map(|w| {
                let lane = g
                    .lanes_from(w[0])
                    .iter()
                    .find(|l| l.touches(w[1]))
                    .expect("consecutive path nodes share a lane");
                u64::from(lane.length_ticks())
            })
            .sum();
        assert_eq!(summed, p.total_ticks);
    }

    #[test]
    fn self_path() {
        let p = shortest_path(&diamond(), id(2), id(2)).expect("path");
        assert_eq!(p.nodes, vec![id(2)]);
        assert_eq!(p.total_ticks, 0);
        assert_eq!(p.hops(), 0);
    }

    #[test]
    fn unknown_endpoints() {
        let g = diamond();
        assert!(shortest_path(&g, id(0), id(999)).is_none());
        assert!(shortest_path(&g, id(999), id(0)).is_none());
    }

    #[test]
    fn disconnected_nodes_have_no_path() {
        let g = LaneGraph::from_parts(vec![id(1), id(2), id(3)], vec![lane(1, 2, 4)])
            .expect("valid graph");
        assert!(shortest_path(&g, id(1), id(3)).is_none());
        assert_eq!(
            shortest_path(&g, id(2), id(1)).map(|p| p.total_ticks),
            Some(4)
        );
    }

    #[test]
    fn deterministic() {
        let g = diamond();
        assert_eq!(
            shortest_path(&g, id(0), id(3)),
            shortest_path(&g, id(0), id(3))
        );
    }

    #[test]
    fn equal_cost_routes_resolve_by_frontier_order() {
        // Two 2-tick routes 0-1-3 and 0-2-3: node 1 is popped first (smaller
        // id at equal distance) and claims 3; node 2 cannot strictly improve.
        let g = LaneGraph::from_parts(
            (0..=3).map(id).collect(),
            vec![lane(0, 2, 1), lane(0, 1, 1), lane(2, 3, 1), lane(1, 3, 1)],
        )
        .expect("valid graph");
        let p = shortest_path(&g, id(0), id(3)).expect("path");
        assert_eq!(p.nodes, vec![id(0), id(1), id(3)]);
    }

    #[test]
    fn path_exists_on_region() {
        let span = (BULGE_RADIUS / CELL_SIZE).ceil() as i32;
        let mut region = Vec::new();
        for cx in -span..=span {
            for cy in -span..=span {
                region.extend(starfield::cell_stars(SEED, Cell::new(cx, cy)));
            }
        }
        let g = lane::generate(SEED, &region).expect("unique star ids");
        let ids = g.star_ids();
        let src = ids[0];
        for &dst in ids.iter().step_by((ids.len() / 25).max(1)) {
            let p = shortest_path(&g, src, dst).expect("connected region");
            assert_eq!(p.nodes.first(), Some(&src));
            assert_eq!(p.nodes.last(), Some(&dst));
            if src != dst {
                assert!(p.total_ticks >= u64::from(LANE_MIN_TICKS));
            }
        }
    }
}
