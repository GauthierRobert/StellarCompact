//! Factions and their tech progress.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::compat::is_blank;
use crate::macros::{null_as_default, validated_serde};

use super::error::ensure;
use super::{FactionId, ResourceBundle, StateError, SystemId, TechId, TechStatus};

/// A faction's progress on a single tech node.
///
/// `progress` is ticks accrued toward the node's research time (config) while
/// `RESEARCHING`; the resolver flips it to `UNLOCKED` on completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct TechProgress {
    /// The node.
    pub tech_id: TechId,
    /// Research state.
    pub status: TechStatus,
    /// Ticks accrued (`>= 0`).
    #[serde(default)]
    pub progress: i32,
}

validated_serde!(TechProgress);
canonical_record!(TechProgress as "TechProgress" {
    tech_id => "techId",
    status => "status",
    progress => "progress",
});

impl TechProgress {
    /// Builds a tech-progress record.
    #[must_use]
    pub fn new(tech_id: TechId, status: TechStatus, progress: i32) -> Self {
        Self {
            tech_id,
            status,
            progress,
        }
    }

    /// Checks the record's invariants.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(self.progress >= 0, "TechProgress.progress must be >= 0")
    }
}

/// A Sovereign faction's authoritative game state.
///
/// Persona, goals and model tier are agent-runtime inputs, not engine state, and
/// are deliberately absent.
///
/// * `revealed_intel` — rival factions that successfully scouted *this* faction
///   (they now see its hidden details). Monotone within a match.
/// * `explored_systems` — systems this faction has revealed through `Explore`;
///   the validator reads it to reject a redundant re-explore. Monotone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Faction {
    /// Faction id.
    pub id: FactionId,
    /// Display name (non-blank).
    pub name: String,
    /// Public reputation ledger value.
    #[serde(default)]
    pub reputation: f64,
    /// Stockpiles of the four physical resources plus accrued Influence.
    pub stockpiles: ResourceBundle,
    /// This faction's view of the tech tree.
    pub tech_progress: BTreeMap<TechId, TechProgress>,
    /// Factions this one has been revealed to by espionage.
    #[serde(default, deserialize_with = "null_as_default")]
    pub revealed_intel: BTreeSet<FactionId>,
    /// Systems this faction has already explored.
    #[serde(default, deserialize_with = "null_as_default")]
    pub explored_systems: BTreeSet<SystemId>,
}

validated_serde!(Faction);
canonical_record!(Faction as "Faction" {
    id => "id",
    name => "name",
    reputation => "reputation",
    stockpiles => "stockpiles",
    tech_progress => "techProgress",
    revealed_intel => "revealedIntel",
    explored_systems => "exploredSystems",
});

impl Faction {
    /// Builds a faction with no revealed intel and nothing explored.
    #[must_use]
    pub fn new(
        id: FactionId,
        name: impl Into<String>,
        reputation: f64,
        stockpiles: ResourceBundle,
        tech_progress: BTreeMap<TechId, TechProgress>,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            reputation,
            stockpiles,
            tech_progress,
            revealed_intel: BTreeSet::new(),
            explored_systems: BTreeSet::new(),
        }
    }

    /// Checks the record's invariants, including its tech nodes'.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(!is_blank(&self.name), "Faction.name must be non-blank")?;
        self.tech_progress
            .values()
            .try_for_each(TechProgress::validate)
    }

    /// This faction with the given stockpiles.
    #[must_use]
    pub fn with_stockpiles(mut self, stockpiles: ResourceBundle) -> Self {
        self.stockpiles = stockpiles;
        self
    }

    /// This faction with the given tech-tree view.
    #[must_use]
    pub fn with_tech_progress(mut self, tech_progress: BTreeMap<TechId, TechProgress>) -> Self {
        self.tech_progress = tech_progress;
        self
    }

    /// This faction with the given public reputation.
    #[must_use]
    pub fn with_reputation(mut self, reputation: f64) -> Self {
        self.reputation = reputation;
        self
    }

    /// This faction with `spy` recorded as having scouted it (idempotent).
    #[must_use]
    pub fn with_revealed_to(mut self, spy: FactionId) -> Self {
        self.revealed_intel.insert(spy);
        self
    }

    /// This faction with `system` added to its known map (idempotent).
    #[must_use]
    pub fn with_explored(mut self, system: SystemId) -> Self {
        self.explored_systems.insert(system);
        self
    }

    /// True iff this faction has already explored `system`.
    #[must_use]
    pub fn has_explored(&self, system: &SystemId) -> bool {
        self.explored_systems.contains(system)
    }

    /// True iff `tech` is unlocked for this faction.
    #[must_use]
    pub fn has_unlocked(&self, tech: &TechId) -> bool {
        self.tech_progress
            .get(tech)
            .is_some_and(|p| p.status == TechStatus::Unlocked)
    }
}
