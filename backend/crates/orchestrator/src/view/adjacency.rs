//! One-hop lane adjacency for sensor-range visibility.

use std::collections::BTreeMap;
use std::sync::Arc;

use stellar_engine::map::LaneNetwork;
use stellar_engine::state::SystemId;

/// Which systems are one lane hop from which — the only map knowledge the fog
/// builder consults.
///
/// The lane graph is static per match and is never part of
/// [`GameState`](stellar_engine::state::GameState); the match owner projects the
/// active region into this small read-only lookup once and shares it (cloning is
/// an `Arc` bump). A system missing from the lookup has no neighbours, so an
/// absent or partial graph can only ever reveal *less*.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemAdjacency {
    neighbours: Arc<BTreeMap<SystemId, Vec<SystemId>>>,
}

impl SystemAdjacency {
    /// No lane graph: every system is isolated and adjacency reveals nothing.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// An adjacency over an explicit map. Lanes are undirected, but the map is
    /// taken literally: list both directions.
    #[must_use]
    pub fn of(adjacency: BTreeMap<SystemId, Vec<SystemId>>) -> Self {
        Self {
            neighbours: Arc::new(adjacency),
        }
    }

    /// The adjacency of `systems` within `network`: each listed system maps to
    /// its lane neighbours, in the network's own order.
    #[must_use]
    pub fn from_network<'a>(
        network: &LaneNetwork,
        systems: impl IntoIterator<Item = &'a SystemId>,
    ) -> Self {
        Self::of(
            systems
                .into_iter()
                .map(|id| (id.clone(), network.neighbours(id).cloned().collect()))
                .collect(),
        )
    }

    /// The systems one lane hop from `system` (empty when isolated or unknown).
    #[must_use]
    pub fn neighbours(&self, system: &SystemId) -> &[SystemId] {
        self.neighbours.get(system).map_or(&[], Vec::as_slice)
    }

    /// True iff no system has any neighbour.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.neighbours.values().all(Vec::is_empty)
    }
}
