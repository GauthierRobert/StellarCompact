//! Polymorphic targets of the kinetic actions, tagged by `kind`.

use serde::{Deserialize, Serialize};

use crate::hash::{Canonical, RecordWriter};
use crate::state::{FleetId, RouteId, SystemId};

/// What an `Attack` strikes: `{"kind":"system","system":..}` or
/// `{"kind":"fleet","fleet":..}`. An unknown `kind` is an error (never guessed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum AttackTarget {
    /// Assault a system.
    System {
        /// System attacked.
        system: SystemId,
    },
    /// Engage a fleet.
    Fleet {
        /// Fleet attacked.
        fleet: FleetId,
    },
}

impl AttackTarget {
    /// The wire `kind` discriminator.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::System { .. } => "system",
            Self::Fleet { .. } => "fleet",
        }
    }
}

impl Canonical for AttackTarget {
    fn write_canonical(&self, out: &mut String) {
        match self {
            Self::System { system } => RecordWriter::new(out, "OnSystem")
                .field("system", system)
                .finish(),
            Self::Fleet { fleet } => RecordWriter::new(out, "OnFleet")
                .field("fleet", fleet)
                .finish(),
        }
    }
}

/// What a `Blockade` chokes: `{"kind":"route","route":..}` or
/// `{"kind":"system","system":..}`. An unknown `kind` is an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum BlockadeTarget {
    /// Choke a route.
    Route {
        /// Route blockaded.
        route: RouteId,
    },
    /// Blockade a whole system.
    System {
        /// System blockaded.
        system: SystemId,
    },
}

impl BlockadeTarget {
    /// The wire `kind` discriminator.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Route { .. } => "route",
            Self::System { .. } => "system",
        }
    }
}

impl Canonical for BlockadeTarget {
    fn write_canonical(&self, out: &mut String) {
        match self {
            Self::Route { route } => RecordWriter::new(out, "OnRoute")
                .field("route", route)
                .finish(),
            Self::System { system } => RecordWriter::new(out, "OnSystem")
                .field("system", system)
                .finish(),
        }
    }
}
