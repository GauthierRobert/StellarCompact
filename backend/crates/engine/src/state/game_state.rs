//! The authoritative match snapshot.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::compat::is_blank;
use crate::macros::{null_as_default, validated_serde};

use super::error::ensure;
use super::{
    ActiveSystem, Faction, FactionId, Fleet, FleetId, GameStatus, MarketOrder, MarketOrderId,
    Route, RouteId, StateError, SystemId, Treaty, TreatyId, WarState,
};

/// The complete authoritative snapshot of a match at one tick — the single value
/// the deterministic resolver reads and from which it produces the next snapshot.
///
/// * Every collection is a `BTreeMap`/`BTreeSet` keyed by a typed id, so
///   iteration is always in id order and no insertion order can leak into
///   resolution or the state hash.
/// * The balance profile is *referenced* (`balance_profile_name` + version), not
///   embedded: the heavy static config is passed to the resolver separately.
/// * `game_seed` is the root of all seeded RNG and never changes for a match.
///
/// # Updating
/// The snapshot is a plain owned value with public fields. Resolver steps either
/// own it and chain the consuming `with_*` builders (the shape of the original
/// copy-on-write code: `state = state.with_faction(f)`), or hold `&mut GameState`
/// and use the `put_*` / `remove_*` methods or the fields directly. Both are
/// equivalent; neither can reorder effects because every collection is ordered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct GameState {
    /// Root seed of the match.
    #[serde(default)]
    pub game_seed: i64,
    /// Current tick number (`>= 0`).
    #[serde(default)]
    pub tick: i64,
    /// Lifecycle status.
    pub status: GameStatus,
    /// Name of the active balance profile (non-blank).
    pub balance_profile_name: String,
    /// Version of the active balance profile (`> 0`).
    #[serde(default)]
    pub balance_profile_version: i32,
    /// Factions by id.
    pub factions: BTreeMap<FactionId, Faction>,
    /// Active systems by id.
    pub systems: BTreeMap<SystemId, ActiveSystem>,
    /// Fleets by id.
    pub fleets: BTreeMap<FleetId, Fleet>,
    /// Treaties (proposed, active and ended) by id.
    pub treaties: BTreeMap<TreatyId, Treaty>,
    /// Routes by id.
    pub routes: BTreeMap<RouteId, Route>,
    /// Market orders and directed offers by id.
    pub market_orders: BTreeMap<MarketOrderId, MarketOrder>,
    /// Active wars.
    #[serde(default, deserialize_with = "null_as_default")]
    pub wars: BTreeSet<WarState>,
}

validated_serde!(GameState);
canonical_record!(GameState as "GameState" {
    game_seed => "gameSeed",
    tick => "tick",
    status => "status",
    balance_profile_name => "balanceProfileName",
    balance_profile_version => "balanceProfileVersion",
    factions => "factions",
    systems => "systems",
    fleets => "fleets",
    treaties => "treaties",
    routes => "routes",
    market_orders => "marketOrders",
    wars => "wars",
});

impl GameState {
    /// An empty snapshot (no factions, systems, ...) to be filled with `with_*`.
    #[must_use]
    pub fn new(
        game_seed: i64,
        tick: i64,
        status: GameStatus,
        balance_profile_name: impl Into<String>,
        balance_profile_version: i32,
    ) -> Self {
        Self {
            game_seed,
            tick,
            status,
            balance_profile_name: balance_profile_name.into(),
            balance_profile_version,
            factions: BTreeMap::new(),
            systems: BTreeMap::new(),
            fleets: BTreeMap::new(),
            treaties: BTreeMap::new(),
            routes: BTreeMap::new(),
            market_orders: BTreeMap::new(),
            wars: BTreeSet::new(),
        }
    }

    /// Checks the snapshot's own invariants and those of everything it contains.
    /// Deserialisation runs this automatically.
    pub fn validate(&self) -> Result<(), StateError> {
        ensure(
            !is_blank(&self.balance_profile_name),
            "GameState.balanceProfileName must be non-blank",
        )?;
        ensure(
            self.balance_profile_version > 0,
            "GameState.balanceProfileVersion must be > 0",
        )?;
        ensure(self.tick >= 0, "GameState.tick must be >= 0")?;
        self.factions.values().try_for_each(Faction::validate)?;
        self.systems.values().try_for_each(ActiveSystem::validate)?;
        self.fleets.values().try_for_each(Fleet::validate)?;
        self.treaties.values().try_for_each(Treaty::validate)?;
        self.routes.values().try_for_each(Route::validate)?;
        self.market_orders
            .values()
            .try_for_each(MarketOrder::validate)
    }

    /// [`validate`](Self::validate), plus the numeric invariants the resolver
    /// maintains and `validate` (which mirrors the original engine and lets
    /// NaN through) does not check: every stockpile component is finite and
    /// `>= 0`, every reputation and loyalty is finite, every order quantity,
    /// order price and route volume is finite, and no fleet is without ships.
    ///
    /// A state loaded from outside may fail this without being unusable; a
    /// state the resolver produced from a strictly valid one never does.
    ///
    /// # Errors
    /// [`StateError`] naming the first broken invariant.
    pub fn validate_strict(&self) -> Result<(), StateError> {
        self.validate()?;
        for faction in self.factions.values() {
            let s = faction.stockpiles;
            ensure(
                [s.energy, s.minerals, s.food, s.tech, s.influence]
                    .iter()
                    .all(|v| v.is_finite() && *v >= 0.0),
                "Faction.stockpiles must be finite and >= 0",
            )?;
            ensure(
                faction.reputation.is_finite(),
                "Faction.reputation must be finite",
            )?;
        }
        ensure(
            self.systems.values().all(|s| s.loyalty.is_finite()),
            "ActiveSystem.loyalty must be finite",
        )?;
        ensure(
            self.market_orders
                .values()
                .all(|o| o.quantity.is_finite() && o.price.is_finite()),
            "MarketOrder.quantity and price must be finite",
        )?;
        ensure(
            self.routes.values().all(|r| r.volume.is_finite()),
            "Route.volume must be finite",
        )?;
        ensure(
            self.fleets
                .values()
                .all(|f| f.ships.iter().any(|ship| ship.count > 0)),
            "Fleet must have at least one ship",
        )
    }

    // ---- consuming builders (copy-on-write style) ---------------------------

    /// This snapshot at the given tick.
    #[must_use]
    pub fn with_tick(mut self, tick: i64) -> Self {
        self.tick = tick;
        self
    }

    /// This snapshot with the given lifecycle status. Does not check legality —
    /// use [`super::lifecycle::transition`] for guarded moves.
    #[must_use]
    pub fn with_status(mut self, status: GameStatus) -> Self {
        self.status = status;
        self
    }

    /// This snapshot with `faction` inserted/replaced by its id.
    #[must_use]
    pub fn with_faction(mut self, faction: Faction) -> Self {
        self.put_faction(faction);
        self
    }

    /// This snapshot with `system` inserted/replaced by its id.
    #[must_use]
    pub fn with_system(mut self, system: ActiveSystem) -> Self {
        self.put_system(system);
        self
    }

    /// This snapshot with the system `id` removed from the active set — the
    /// demotion seam: the star reverts to procedural scenery, and its planets and
    /// buildings go with it. Removing an absent id is a no-op.
    #[must_use]
    pub fn without_system(mut self, id: &SystemId) -> Self {
        self.systems.remove(id);
        self
    }

    /// This snapshot with `fleet` inserted/replaced by its id.
    #[must_use]
    pub fn with_fleet(mut self, fleet: Fleet) -> Self {
        self.put_fleet(fleet);
        self
    }

    /// This snapshot with `route` inserted/replaced by its id.
    #[must_use]
    pub fn with_route(mut self, route: Route) -> Self {
        self.put_route(route);
        self
    }

    /// This snapshot with `treaty` inserted/replaced by its id.
    #[must_use]
    pub fn with_treaty(mut self, treaty: Treaty) -> Self {
        self.put_treaty(treaty);
        self
    }

    /// This snapshot with `order` inserted/replaced by its id.
    #[must_use]
    pub fn with_market_order(mut self, order: MarketOrder) -> Self {
        self.put_market_order(order);
        self
    }

    /// This snapshot with its whole order book replaced (the market step rebuilds
    /// the book once per tick).
    #[must_use]
    pub fn with_market_orders(mut self, orders: BTreeMap<MarketOrderId, MarketOrder>) -> Self {
        self.market_orders = orders;
        self
    }

    /// This snapshot with its set of active wars replaced.
    #[must_use]
    pub fn with_wars(mut self, wars: BTreeSet<WarState>) -> Self {
        self.wars = wars;
        self
    }

    /// This snapshot plus a war between `x` and `y` begun at `since_tick`.
    /// Idempotent: re-declaring an existing war keeps the original start tick.
    ///
    /// # Errors
    /// If `x == y` or `since_tick < 0` (see [`WarState::between`]).
    pub fn with_war(
        mut self,
        x: FactionId,
        y: FactionId,
        since_tick: i64,
    ) -> Result<Self, StateError> {
        self.declare_war(x, y, since_tick)?;
        Ok(self)
    }

    // ---- in-place updates ---------------------------------------------------

    /// Inserts/replaces `faction` by its id.
    pub fn put_faction(&mut self, faction: Faction) {
        self.factions.insert(faction.id.clone(), faction);
    }

    /// Inserts/replaces `system` by its id.
    pub fn put_system(&mut self, system: ActiveSystem) {
        self.systems.insert(system.id.clone(), system);
    }

    /// Inserts/replaces `fleet` by its id.
    pub fn put_fleet(&mut self, fleet: Fleet) {
        self.fleets.insert(fleet.id.clone(), fleet);
    }

    /// Inserts/replaces `route` by its id.
    pub fn put_route(&mut self, route: Route) {
        self.routes.insert(route.id.clone(), route);
    }

    /// Inserts/replaces `treaty` by its id.
    pub fn put_treaty(&mut self, treaty: Treaty) {
        self.treaties.insert(treaty.id.clone(), treaty);
    }

    /// Inserts/replaces `order` by its id.
    pub fn put_market_order(&mut self, order: MarketOrder) {
        self.market_orders.insert(order.id.clone(), order);
    }

    /// Records a war between `x` and `y` begun at `since_tick`. Returns `true`
    /// if the war is new, `false` if it already existed (left untouched).
    ///
    /// # Errors
    /// If `x == y` or `since_tick < 0`.
    pub fn declare_war(
        &mut self,
        x: FactionId,
        y: FactionId,
        since_tick: i64,
    ) -> Result<bool, StateError> {
        Ok(self.wars.insert(WarState::between(x, y, since_tick)?))
    }

    // ---- queries ------------------------------------------------------------

    /// True iff a war currently exists between `x` and `y` (either orientation)
    /// — the positive gate the validator uses for kinetic actions.
    #[must_use]
    pub fn at_war(&self, x: &FactionId, y: &FactionId) -> bool {
        self.wars.iter().any(|war| war.is_between(x, y))
    }
}
