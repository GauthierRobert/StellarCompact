//! Fleets and ship stacks.

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::compat::is_blank;
use crate::macros::validated_serde;

use super::error::ensure;
use super::{FactionId, FleetId, FleetStance, StateError, SystemId};

/// A homogeneous group of ships of one spec within a fleet.
///
/// Modelled as `(spec, count)` so a 200-ship stack is one record. `spec` is a
/// config-defined archetype key (`"scout"`, `"cruiser"`, ...); its combat
/// numbers and upkeep live in the balance profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Ship {
    /// Archetype key into the balance profile (non-blank).
    pub spec: String,
    /// Number of ships (`>= 0`).
    #[serde(default)]
    pub count: i32,
}

validated_serde!(Ship);
canonical_record!(Ship as "Ship" { spec => "spec", count => "count" });

impl Ship {
    /// Builds a ship stack.
    #[must_use]
    pub fn new(spec: impl Into<String>, count: i32) -> Self {
        Self {
            spec: spec.into(),
            count,
        }
    }

    /// Checks the record's invariants.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(!is_blank(&self.spec), "Ship.spec must be non-blank")?;
        ensure(self.count >= 0, "Ship.count must be >= 0")
    }
}

/// A stack of ships under one faction, parked at a system or travelling a lane.
///
/// **Stationary:** `location` is the system it is parked at, `enroute_path` and
/// `eta_ticks` are `None`.
///
/// **En route** (`eta_ticks` is `Some`, the single source of truth): `location`
/// holds the *lane origin* it is flying away from, the head of `enroute_path` is
/// the *lane target*, the rest of the path is the onward route, and `eta_ticks`
/// counts down the ticks left on the current lane. On reaching zero the fleet
/// arrives at the lane target, pops it from the path, and either starts the next
/// lane or parks. Keeping the ETA on the fleet makes multi-tick travel a pure
/// function of state.
///
/// An empty ship stack is legal (a fleet can be annihilated before the resolver
/// removes it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Fleet {
    /// Fleet id.
    pub id: FleetId,
    /// Owning faction.
    pub owner: FactionId,
    /// Parked system, or the lane origin while en route.
    #[serde(default)]
    pub location: Option<SystemId>,
    /// Remaining path while travelling (head = current lane target).
    #[serde(default)]
    pub enroute_path: Option<Vec<SystemId>>,
    /// Combat posture.
    pub stance: FleetStance,
    /// Ship stacks.
    pub ships: Vec<Ship>,
    /// Ticks left on the current lane; `Some` iff en route (`>= 0`).
    #[serde(default)]
    pub eta_ticks: Option<i32>,
}

validated_serde!(Fleet);
canonical_record!(Fleet as "Fleet" {
    id => "id",
    owner => "owner",
    location => "location",
    enroute_path => "enroutePath",
    stance => "stance",
    ships => "ships",
    eta_ticks => "etaTicks",
});

impl Fleet {
    /// Builds a stationary fleet parked at `location`.
    #[must_use]
    pub fn stationed(
        id: FleetId,
        owner: FactionId,
        location: SystemId,
        stance: FleetStance,
        ships: Vec<Ship>,
    ) -> Self {
        Self {
            id,
            owner,
            location: Some(location),
            enroute_path: None,
            stance,
            ships,
            eta_ticks: None,
        }
    }

    /// Checks the record's invariants, including its ships'.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(
            self.eta_ticks.is_none_or(|eta| eta >= 0),
            "Fleet.etaTicks must be >= 0 when present",
        )?;
        self.ships.iter().try_for_each(Ship::validate)
    }

    /// This fleet relocated or launched: replaces location, remaining path and
    /// ETA together (the movement step's single write).
    #[must_use]
    pub fn with_travel(
        mut self,
        location: Option<SystemId>,
        enroute_path: Option<Vec<SystemId>>,
        eta_ticks: Option<i32>,
    ) -> Self {
        self.location = location;
        self.enroute_path = enroute_path;
        self.eta_ticks = eta_ticks;
        self
    }

    /// This fleet with a different ship stack (combat attrition).
    #[must_use]
    pub fn with_ships(mut self, ships: Vec<Ship>) -> Self {
        self.ships = ships;
        self
    }

    /// True iff the fleet is currently traversing a lane.
    #[must_use]
    pub fn en_route(&self) -> bool {
        self.eta_ticks.is_some()
    }
}
