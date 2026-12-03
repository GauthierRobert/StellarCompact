//! Market orders and directed trade offers.

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::macros::validated_serde;

use super::error::{ensure, is_negative};
use super::{
    FactionId, MarketOrderId, MarketSide, OrderStatus, PhysicalResource, StateError, SystemId,
};

/// A resting limit order in a trade hub's order book, or a directed peer offer.
///
/// Matching is price-time priority: `price`, then `placed_tick`, then `id` as the
/// final deterministic tie-break. Trades clear at the resting (maker) order's
/// price. Only physical resources trade.
///
/// * **Open order** (`addressee` is `None`): rests in the public book and may be
///   matched against any crossing counter-order.
/// * **Directed offer** (`addressee` is `Some`): only the named faction may
///   accept or decline it.
///
/// `expires_tick` is the last tick the order is live: it is expired once
/// `current_tick > expires_tick`, and expired orders never settle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct MarketOrder {
    /// Order id.
    pub id: MarketOrderId,
    /// Hub system whose book holds the order.
    pub hub_system: SystemId,
    /// Faction that placed it.
    pub faction: FactionId,
    /// Buy or sell.
    pub side: MarketSide,
    /// Resource traded.
    pub resource: PhysicalResource,
    /// Remaining quantity (`>= 0`).
    #[serde(default)]
    pub quantity: f64,
    /// Limit price (`>= 0`).
    #[serde(default)]
    pub price: f64,
    /// Tick the order was placed (time priority).
    #[serde(default)]
    pub placed_tick: i64,
    /// Last tick on which the order is live.
    #[serde(default)]
    pub expires_tick: i64,
    /// The only faction allowed to accept/decline, for a directed offer.
    #[serde(default)]
    pub addressee: Option<FactionId>,
    /// Fill state.
    pub status: OrderStatus,
}

validated_serde!(MarketOrder);
canonical_record!(MarketOrder as "MarketOrder" {
    id => "id",
    hub_system => "hubSystem",
    faction => "faction",
    side => "side",
    resource => "resource",
    quantity => "quantity",
    price => "price",
    placed_tick => "placedTick",
    expires_tick => "expiresTick",
    addressee => "addressee",
    status => "status",
});

impl MarketOrder {
    /// Checks the record's invariants.
    pub fn validate(&self) -> Result<(), StateError> {
        // `!(x < 0)` rather than `x >= 0`: NaN passes, exactly as it did originally.
        ensure(
            !is_negative(self.quantity),
            "MarketOrder.quantity must be >= 0",
        )?;
        ensure(!is_negative(self.price), "MarketOrder.price must be >= 0")
    }

    /// True iff this is a directed peer offer.
    #[must_use]
    pub fn is_directed(&self) -> bool {
        self.addressee.is_some()
    }

    /// True iff `current_tick` is past [`Self::expires_tick`].
    #[must_use]
    pub fn is_expired(&self, current_tick: i64) -> bool {
        current_tick > self.expires_tick
    }

    /// True iff the order may still match/settle (open or partially filled).
    #[must_use]
    pub fn is_live(&self) -> bool {
        matches!(
            self.status,
            OrderStatus::Open | OrderStatus::PartiallyFilled
        )
    }

    /// This order with a new remaining quantity and status.
    #[must_use]
    pub fn with_fill(mut self, quantity: f64, status: OrderStatus) -> Self {
        self.quantity = quantity;
        self.status = status;
        self
    }
}
