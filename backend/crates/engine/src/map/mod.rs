//! The hyperlane graph: which systems are adjacent and how long each lane is.
//!
//! Fleets move only along lanes; a lane's length is its travel time in ticks.
//! The graph is immutable topology derived from the galaxy seed, so it is passed
//! to the rules alongside the state rather than stored in it.

use std::collections::BTreeMap;

use crate::state::SystemId;

/// A lane could not be added to a [`LaneNetworkBuilder`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaneError {
    /// Both endpoints are the same system.
    #[error("a lane cannot connect a system to itself: {0}")]
    SelfLoop(SystemId),
    /// The lane's travel time is zero or negative.
    #[error("lane lengthTicks must be > 0 but was {0}")]
    NonPositiveLength(i32),
}

/// An immutable, undirected, tick-weighted lane graph.
///
/// Neighbour lists keep the order in which lanes were added, so every traversal
/// is deterministic. A system that appears in no lane is unknown to the network.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaneNetwork {
    adjacency: BTreeMap<SystemId, Vec<(SystemId, i32)>>,
}

impl LaneNetwork {
    /// A network with no lanes: nothing is adjacent to anything.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            adjacency: BTreeMap::new(),
        }
    }

    /// Starts building a network.
    #[must_use]
    pub fn builder() -> LaneNetworkBuilder {
        LaneNetworkBuilder::default()
    }

    /// True iff the network has no lanes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.adjacency.is_empty()
    }

    /// Number of systems that are an endpoint of at least one lane.
    #[must_use]
    pub fn system_count(&self) -> usize {
        self.adjacency.len()
    }

    /// True iff `system` is an endpoint of at least one lane.
    #[must_use]
    pub fn contains(&self, system: &SystemId) -> bool {
        self.adjacency.contains_key(system)
    }

    /// True iff a lane joins `a` and `b` (in either direction).
    #[must_use]
    pub fn adjacent(&self, a: &SystemId, b: &SystemId) -> bool {
        self.length_ticks(a, b).is_some()
    }

    /// Travel time of the lane joining `a` and `b`, if there is one.
    #[must_use]
    pub fn length_ticks(&self, a: &SystemId, b: &SystemId) -> Option<i32> {
        self.adjacency
            .get(a)?
            .iter()
            .find(|(to, _)| to == b)
            .map(|&(_, ticks)| ticks)
    }

    /// The systems one lane away from `system`, in lane-insertion order (empty
    /// for an unknown system).
    pub fn neighbours(&self, system: &SystemId) -> impl Iterator<Item = &SystemId> + '_ {
        self.lanes_from(system).map(|(to, _)| to)
    }

    /// The lanes leaving `system` as `(neighbour, length in ticks)`, in
    /// lane-insertion order (empty for an unknown system).
    pub fn lanes_from(&self, system: &SystemId) -> impl Iterator<Item = (&SystemId, i32)> + '_ {
        self.adjacency
            .get(system)
            .into_iter()
            .flatten()
            .map(|(to, ticks)| (to, *ticks))
    }

    /// Total travel time of walking `path` hop by hop starting at `origin`.
    ///
    /// `None` if the path is empty or any hop is not a lane — a fleet can never
    /// be ordered along a route the map does not contain.
    #[must_use]
    pub fn path_ticks(&self, origin: &SystemId, path: &[SystemId]) -> Option<i64> {
        if path.is_empty() {
            return None;
        }
        let mut total = 0_i64;
        let mut from = origin;
        for hop in path {
            total += i64::from(self.length_ticks(from, hop)?);
            from = hop;
        }
        Some(total)
    }
}

/// Accumulates lanes for a [`LaneNetwork`].
#[derive(Debug, Clone, Default)]
pub struct LaneNetworkBuilder {
    adjacency: BTreeMap<SystemId, Vec<(SystemId, i32)>>,
}

impl LaneNetworkBuilder {
    /// Adds the undirected lane `a`-`b`. Re-adding an existing lane updates its
    /// length and keeps its original position in both neighbour lists.
    ///
    /// # Errors
    /// [`LaneError`] for a self-loop or a non-positive length.
    pub fn add_lane(
        mut self,
        a: SystemId,
        b: SystemId,
        length_ticks: i32,
    ) -> Result<Self, LaneError> {
        if a == b {
            return Err(LaneError::SelfLoop(a));
        }
        if length_ticks <= 0 {
            return Err(LaneError::NonPositiveLength(length_ticks));
        }
        self.link(a.clone(), b.clone(), length_ticks);
        self.link(b, a, length_ticks);
        Ok(self)
    }

    fn link(&mut self, from: SystemId, to: SystemId, length_ticks: i32) {
        let lanes = self.adjacency.entry(from).or_default();
        match lanes.iter_mut().find(|(existing, _)| *existing == to) {
            Some(lane) => lane.1 = length_ticks,
            None => lanes.push((to, length_ticks)),
        }
    }

    /// Finishes the network.
    #[must_use]
    pub fn build(self) -> LaneNetwork {
        LaneNetwork {
            adjacency: self.adjacency,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys(id: &str) -> SystemId {
        SystemId::new(id)
    }

    /// A -2- B -3- C.
    fn chain() -> LaneNetwork {
        LaneNetwork::builder()
            .add_lane(sys("A"), sys("B"), 2)
            .and_then(|b| b.add_lane(sys("B"), sys("C"), 3))
            .map(LaneNetworkBuilder::build)
            .unwrap()
    }

    #[test]
    fn empty_network_proves_nothing() {
        let empty = LaneNetwork::empty();
        assert!(empty.is_empty());
        assert_eq!(empty.system_count(), 0);
        assert!(!empty.contains(&sys("A")));
        assert!(!empty.adjacent(&sys("A"), &sys("B")));
        assert_eq!(empty.length_ticks(&sys("A"), &sys("B")), None);
        assert_eq!(empty.neighbours(&sys("A")).count(), 0);
        assert_eq!(empty.path_ticks(&sys("A"), &[sys("B")]), None);
        assert_eq!(empty, LaneNetwork::default());
    }

    #[test]
    fn lanes_are_undirected() {
        let net = chain();
        assert!(!net.is_empty());
        assert_eq!(net.system_count(), 3);
        assert!(net.adjacent(&sys("A"), &sys("B")));
        assert!(net.adjacent(&sys("B"), &sys("A")));
        assert_eq!(net.length_ticks(&sys("A"), &sys("B")), Some(2));
        assert_eq!(net.length_ticks(&sys("B"), &sys("A")), Some(2));
        assert_eq!(net.length_ticks(&sys("C"), &sys("B")), Some(3));
        assert!(!net.adjacent(&sys("A"), &sys("C")));
        assert_eq!(net.length_ticks(&sys("A"), &sys("C")), None);
    }

    #[test]
    fn neighbours_keep_insertion_order() {
        let net = chain();
        let of = |id: &str| net.neighbours(&sys(id)).cloned().collect::<Vec<_>>();
        assert_eq!(of("A"), vec![sys("B")]);
        assert_eq!(of("B"), vec![sys("A"), sys("C")]);
        assert_eq!(of("C"), vec![sys("B")]);
        assert!(of("D").is_empty());
        assert!(net.contains(&sys("A")));
        assert!(!net.contains(&sys("D")));
    }

    #[test]
    fn re_adding_a_lane_updates_length_and_keeps_position() {
        let net = LaneNetwork::builder()
            .add_lane(sys("B"), sys("A"), 2)
            .and_then(|b| b.add_lane(sys("B"), sys("C"), 3))
            .and_then(|b| b.add_lane(sys("A"), sys("B"), 9))
            .map(LaneNetworkBuilder::build)
            .unwrap();
        let lanes: Vec<_> = net
            .lanes_from(&sys("B"))
            .map(|(to, t)| (to.clone(), t))
            .collect();
        assert_eq!(lanes, vec![(sys("A"), 9), (sys("C"), 3)]);
        assert_eq!(net.length_ticks(&sys("A"), &sys("B")), Some(9));
    }

    #[test]
    fn path_ticks_sums_lane_lengths() {
        let net = chain();
        assert_eq!(net.path_ticks(&sys("A"), &[sys("B"), sys("C")]), Some(5));
        assert_eq!(net.path_ticks(&sys("A"), &[sys("B")]), Some(2));
        assert_eq!(net.path_ticks(&sys("A"), &[sys("C")]), None);
        assert_eq!(net.path_ticks(&sys("A"), &[sys("B"), sys("D")]), None);
        assert_eq!(net.path_ticks(&sys("A"), &[]), None);
    }

    #[test]
    fn path_ticks_does_not_overflow_i32() {
        let net = LaneNetwork::builder()
            .add_lane(sys("A"), sys("B"), i32::MAX)
            .map(LaneNetworkBuilder::build)
            .unwrap();
        let there_and_back = [sys("B"), sys("A"), sys("B")];
        assert_eq!(
            net.path_ticks(&sys("A"), &there_and_back),
            Some(3 * i64::from(i32::MAX))
        );
    }

    #[test]
    fn builder_rejects_invalid_lanes() {
        assert_eq!(
            LaneNetwork::builder()
                .add_lane(sys("A"), sys("A"), 1)
                .unwrap_err(),
            LaneError::SelfLoop(sys("A"))
        );
        assert_eq!(
            LaneNetwork::builder()
                .add_lane(sys("A"), sys("B"), 0)
                .unwrap_err(),
            LaneError::NonPositiveLength(0)
        );
        let err = LaneNetwork::builder()
            .add_lane(sys("A"), sys("B"), -1)
            .unwrap_err();
        assert_eq!(err.to_string(), "lane lengthTicks must be > 0 but was -1");
    }

    #[test]
    fn construction_is_deterministic() {
        assert_eq!(chain(), chain());
        let a: Vec<_> = chain().neighbours(&sys("B")).cloned().collect();
        let b: Vec<_> = chain().neighbours(&sys("B")).cloned().collect();
        assert_eq!(a, b);
    }
}
