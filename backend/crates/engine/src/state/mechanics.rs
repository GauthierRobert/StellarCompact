//! State of the mechanics added after the Java-parity port: shipyard build
//! orders, directed trade offers and victory hold timers.
//!
//! All three live in [`GameState`](super::GameState) collections that default
//! to empty and are left out of the JSON form and of the canonical hash while
//! empty, so snapshots and hashes recorded before they existed are unchanged.

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::compat::is_blank;
use crate::macros::validated_serde;

use super::error::ensure;
use super::{FactionId, MarketOrderId, ResourceBundle, ShipBuildId, StateError, SystemId};

/// One hull under construction at a shipyard.
///
/// Queued by `BuildFleet`, paid for in full when queued. `remaining_ticks`
/// counts down once per tick; at zero the ship joins the owner's fleet parked
/// at `system` (or founds a new fleet there). An order whose system is no
/// longer the owner's is cancelled without refund.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct ShipBuild {
    /// Order id (`ship:<owner>:<tick>:<submissionOrder>`).
    pub id: ShipBuildId,
    /// Faction that ordered (and paid for) the hull.
    pub owner: FactionId,
    /// System whose shipyard builds it.
    pub system: SystemId,
    /// Ship archetype key (non-blank).
    pub spec: String,
    /// Ticks left until delivery (`>= 0`).
    #[serde(default)]
    pub remaining_ticks: i32,
    /// Tick the order was queued.
    #[serde(default)]
    pub queued_tick: i64,
}

validated_serde!(ShipBuild);
canonical_record!(ShipBuild as "ShipBuild" {
    id => "id",
    owner => "owner",
    system => "system",
    spec => "spec",
    remaining_ticks => "remainingTicks",
    queued_tick => "queuedTick",
});

impl ShipBuild {
    /// Checks the record's invariants.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(!is_blank(&self.spec), "ShipBuild.spec must be non-blank")?;
        ensure(
            self.remaining_ticks >= 0,
            "ShipBuild.remainingTicks must be >= 0",
        )
    }
}

/// An open directed trade offer: `from` gives `give` and receives `receive`
/// if `to` accepts before `expires_tick`.
///
/// Nothing is reserved while the offer is open; acceptance settles both legs
/// atomically through the tick ledger or not at all. Only open offers are
/// stored: an accepted, declined, withdrawn or expired offer is removed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct TradeOffer {
    /// Offer id (`offer:<from>:<to>:<tick>:<submissionOrder>`).
    pub id: MarketOrderId,
    /// The proposer.
    pub from: FactionId,
    /// The only faction that may accept or decline.
    pub to: FactionId,
    /// What the proposer hands over.
    pub give: ResourceBundle,
    /// What the proposer gets in return.
    pub receive: ResourceBundle,
    /// Tick the offer was made.
    #[serde(default)]
    pub placed_tick: i64,
    /// Last tick on which the offer can be accepted.
    #[serde(default)]
    pub expires_tick: i64,
}

validated_serde!(TradeOffer);
canonical_record!(TradeOffer as "TradeOffer" {
    id => "id",
    from => "from",
    to => "to",
    give => "give",
    receive => "receive",
    placed_tick => "placedTick",
    expires_tick => "expiresTick",
});

impl TradeOffer {
    /// Checks the record's invariants.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(self.from != self.to, "TradeOffer parties must differ")
    }

    /// True iff `current_tick` is past [`Self::expires_tick`].
    #[must_use]
    pub const fn is_expired(&self, current_tick: i64) -> bool {
        current_tick > self.expires_tick
    }
}

/// A running victory hold timer: `holders` have satisfied a victory
/// condition on every tick since `since_tick`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VictoryHold {
    /// The qualifying faction or alliance bloc, in id order.
    pub holders: Vec<FactionId>,
    /// First tick of the unbroken qualifying streak.
    #[serde(default)]
    pub since_tick: i64,
}

canonical_record!(VictoryHold as "VictoryHold" {
    holders => "holders",
    since_tick => "sinceTick",
});

impl VictoryHold {
    /// Key of the hold on the match's active victory condition.
    pub const CONDITION: &'static str = "CONDITION";
    /// Key of the hold on the profile's alternate victory condition
    /// (`victory.alternate`).
    pub const ALTERNATE: &'static str = "ALTERNATE";
    /// Key of the "top Influence for N ticks" streak of the economic victory.
    pub const INFLUENCE_TOP: &'static str = "INFLUENCE_TOP";
}

/// Keys of [`GameState::marks`](super::GameState::marks).
pub mod marks {
    use super::super::{FactionId, RouteId};

    /// The last tick `x` and `y` fought each other (either order gives the
    /// same key).
    #[must_use]
    pub fn war(x: &FactionId, y: &FactionId) -> String {
        let (a, b) = if x > y { (y, x) } else { (x, y) };
        format!("war:{a}|{b}")
    }

    /// The ships `x` and `y` have lost to each other in their current war
    /// (either order gives the same key): the war's exhaustion, before
    /// `combat.warExhaustionPerLoss`.
    #[must_use]
    pub fn exhaustion(x: &FactionId, y: &FactionId) -> String {
        let (a, b) = if x > y { (y, x) } else { (x, y) };
        format!("exhaustion:{a}|{b}")
    }

    /// The last tick `route` was raided.
    #[must_use]
    pub fn raid(route: &RouteId) -> String {
        format!("raid:{route}")
    }
}
