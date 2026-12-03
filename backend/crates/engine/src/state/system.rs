//! Active systems and what they contain: planets and buildings.

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::compat::is_blank;
use crate::macros::validated_serde;

use super::error::ensure;
use super::{Biome, BuildingStatus, BuildingType, FactionId, PlanetId, StateError, SystemId};

/// Integer galaxy coordinates of a star in the procedural catalog: a stable,
/// seed-relative address. Integers keep it exactly reproducible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coords {
    /// X coordinate.
    #[serde(default)]
    pub x: i64,
    /// Y coordinate.
    #[serde(default)]
    pub y: i64,
}

canonical_record!(Coords as "Coords" { x => "x", y => "y" });

impl Coords {
    /// Builds a coordinate pair.
    #[must_use]
    pub const fn new(x: i64, y: i64) -> Self {
        Self { x, y }
    }
}

/// A building occupying one slot on a planet.
///
/// `progress` is ticks accrued toward the type's build time while
/// `UNDER_CONSTRUCTION`; the resolver flips it to `ACTIVE` on completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Building {
    /// Planet-local slot this building sits in (`>= 0`).
    #[serde(default)]
    pub slot_index: i32,
    /// What it is.
    #[serde(rename = "type")]
    pub building_type: BuildingType,
    /// Construction/operation state.
    pub status: BuildingStatus,
    /// Ticks accrued toward completion (`>= 0`).
    #[serde(default)]
    pub progress: i32,
}

validated_serde!(Building);
canonical_record!(Building as "Building" {
    slot_index => "slotIndex",
    building_type => "type",
    status => "status",
    progress => "progress",
});

impl Building {
    /// Builds a building record.
    #[must_use]
    pub const fn new(
        slot_index: i32,
        building_type: BuildingType,
        status: BuildingStatus,
        progress: i32,
    ) -> Self {
        Self {
            slot_index,
            building_type,
            status,
            progress,
        }
    }

    /// Checks the record's invariants.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(self.slot_index >= 0, "Building.slotIndex must be >= 0")?;
        ensure(self.progress >= 0, "Building.progress must be >= 0")
    }
}

/// A colonisable body within an active system.
///
/// `slots_total` caps how many buildings it can host (gas giants have none);
/// `buildings` are kept by the resolver in stable slot order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Planet {
    /// Planet id.
    pub id: PlanetId,
    /// Biome: base yields and colonisation difficulty (config).
    pub biome: Biome,
    /// Number of building slots (`>= 0`).
    #[serde(default)]
    pub slots_total: i32,
    /// Population (`>= 0`); scales production and soft power.
    #[serde(default)]
    pub population: i64,
    /// Buildings, in slot order.
    pub buildings: Vec<Building>,
}

validated_serde!(Planet);
canonical_record!(Planet as "Planet" {
    id => "id",
    biome => "biome",
    slots_total => "slotsTotal",
    population => "population",
    buildings => "buildings",
});

impl Planet {
    /// Builds a planet record.
    #[must_use]
    pub fn new(
        id: PlanetId,
        biome: Biome,
        slots_total: i32,
        population: i64,
        buildings: Vec<Building>,
    ) -> Self {
        Self {
            id,
            biome,
            slots_total,
            population,
            buildings,
        }
    }

    /// Checks the record's invariants, including its buildings'.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(self.slots_total >= 0, "Planet.slotsTotal must be >= 0")?;
        ensure(self.population >= 0, "Planet.population must be >= 0")?;
        self.buildings.iter().try_for_each(Building::validate)
    }
}

/// A system that has diverged from the procedural baseline and is therefore
/// persisted as live game state. Only active systems exist as records — the
/// procedural catalog is never materialised (scale discipline).
///
/// `owner` is `None` for neutral/contested frontier. `loyalty` (0..=1) drops on
/// capture and gates occupation cost and unrest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct ActiveSystem {
    /// System id.
    pub id: SystemId,
    /// Display name (non-blank).
    pub name: String,
    /// Seed-relative address of the procedural star.
    pub coords: Coords,
    /// Owning faction, if any.
    #[serde(default)]
    pub owner: Option<FactionId>,
    /// Planets of the system.
    pub planets: Vec<Planet>,
    /// System population (`>= 0`).
    #[serde(default)]
    pub population: i64,
    /// Loyalty in `[0, 1]`.
    #[serde(default)]
    pub loyalty: f64,
}

validated_serde!(ActiveSystem);
canonical_record!(ActiveSystem as "ActiveSystem" {
    id => "id",
    name => "name",
    coords => "coords",
    owner => "owner",
    planets => "planets",
    population => "population",
    loyalty => "loyalty",
});

impl ActiveSystem {
    /// Checks the record's invariants, including its planets'.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(!is_blank(&self.name), "ActiveSystem.name must be non-blank")?;
        ensure(self.population >= 0, "ActiveSystem.population must be >= 0")?;
        // Written as the original was: NaN is neither < 0 nor > 1, so it passes.
        ensure(
            !(self.loyalty < 0.0 || self.loyalty > 1.0),
            "ActiveSystem.loyalty must be in [0,1]",
        )?;
        self.planets.iter().try_for_each(Planet::validate)
    }

    /// True iff `faction` owns this system.
    #[must_use]
    pub fn is_owned_by(&self, faction: &FactionId) -> bool {
        self.owner.as_ref() == Some(faction)
    }
}
