//! Treaties between factions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::macros::validated_serde;

use super::error::ensure;
use super::{FactionId, StateError, TreatyId, TreatyStatus, TreatyType};

/// A treaty between two or more factions.
///
/// `parties` keeps the order the agents agreed (a vassalage's suzerain/vassal
/// order is preserved). `terms` is a free-form, type-specific term map.
/// `signed_tick`/`expires_tick` bound the active window: the resolver expires a
/// treaty when `tick >= expires_tick`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct Treaty {
    /// Treaty id.
    pub id: TreatyId,
    /// Treaty type.
    #[serde(rename = "type")]
    pub treaty_type: TreatyType,
    /// Signatories, in agreed order (at least two).
    pub parties: Vec<FactionId>,
    /// Type-specific terms.
    pub terms: BTreeMap<String, String>,
    /// Tick it was signed/proposed.
    #[serde(default)]
    pub signed_tick: i64,
    /// Tick at which it expires.
    #[serde(default)]
    pub expires_tick: i64,
    /// Lifecycle status.
    pub status: TreatyStatus,
}

validated_serde!(Treaty);
canonical_record!(Treaty as "Treaty" {
    id => "id",
    treaty_type => "type",
    parties => "parties",
    terms => "terms",
    signed_tick => "signedTick",
    expires_tick => "expiresTick",
    status => "status",
});

impl Treaty {
    /// Checks the record's invariants.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(
            self.parties.len() >= 2,
            "Treaty.parties must have >= 2 signatories",
        )
    }

    /// This treaty in `status` (PROPOSED -> ACTIVE on accept, ACTIVE -> BROKEN on
    /// break, EXPIRED on expiry/decline).
    #[must_use]
    pub fn with_status(mut self, status: TreatyStatus) -> Self {
        self.status = status;
        self
    }

    /// True iff `faction` is a signatory.
    #[must_use]
    pub fn involves(&self, faction: &FactionId) -> bool {
        self.parties.contains(faction)
    }

    /// The first signatory other than `me`, if any (the counterparty of a
    /// two-party treaty).
    #[must_use]
    pub fn counterparty_of(&self, me: &FactionId) -> Option<&FactionId> {
        self.parties.iter().find(|p| *p != me)
    }
}
