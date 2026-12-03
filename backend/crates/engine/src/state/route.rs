//! Established trade/military routes.

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::macros::validated_serde;

use super::error::{ensure, is_negative};
use super::{FactionId, PhysicalResource, RouteId, RouteKind, RouteStatus, StateError, SystemId};

/// An established route between two systems — a first-class object that carries
/// throughput and can be raided or blockaded.
///
/// The endpoints are an unordered pair: they are stored as given and must be
/// treated symmetrically. `volume` is the per-tick throughput (it drives
/// Influence accrual at both endpoints).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Route {
    /// Route id.
    pub id: RouteId,
    /// Faction that activated the route.
    pub owner: FactionId,
    /// One endpoint.
    pub system_a: SystemId,
    /// The other endpoint.
    pub system_b: SystemId,
    /// Kind (protection/eligibility rules).
    pub kind: RouteKind,
    /// Physical resources it hauls.
    pub resources: Vec<PhysicalResource>,
    /// Per-tick throughput (`>= 0`).
    #[serde(default)]
    pub volume: f64,
    /// Operational status.
    pub status: RouteStatus,
}

validated_serde!(Route);
canonical_record!(Route as "Route" {
    id => "id",
    owner => "owner",
    system_a => "systemA",
    system_b => "systemB",
    kind => "kind",
    resources => "resources",
    volume => "volume",
    status => "status",
});

impl Route {
    /// Checks the record's invariants.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(!is_negative(self.volume), "Route.volume must be >= 0")
    }

    /// This route with a different status. A blockade is this flag; the
    /// throughput reduction it implies is config (`market.blockadeThroughputFactor`).
    #[must_use]
    pub fn with_status(mut self, status: RouteStatus) -> Self {
        self.status = status;
        self
    }

    /// True iff `system` is one of the two endpoints.
    #[must_use]
    pub fn touches(&self, system: &SystemId) -> bool {
        self.system_a == *system || self.system_b == *system
    }
}
