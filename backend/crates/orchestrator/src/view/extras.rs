//! View sections appended for the mechanics added after the JVM recordings:
//! the shipyard queue, trade offers and orders, routes, victory holds and the
//! price list. Every one is left off the wire while empty, so a view of a
//! state that uses none of them keeps its earlier byte shape.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use stellar_engine::state::{
    FactionId, FleetId, MarketOrderId, MarketSide, PhysicalResource, ResourceBundle, RouteId,
    RouteStatus, ShipBuildId, SystemId, TechId,
};

/// A hull in one of the observer's shipyard queues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShipBuildView {
    /// Build order id.
    pub id: ShipBuildId,
    /// The shipyard system.
    pub system: SystemId,
    /// The hull being built.
    pub ship_spec: String,
    /// Ticks until it launches (0: docked, waiting for a fleet slot).
    pub remaining_ticks: i32,
}

/// One of the observer's own routes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteView {
    /// Route id.
    pub id: RouteId,
    /// One endpoint.
    pub system_a: SystemId,
    /// The other endpoint.
    pub system_b: SystemId,
    /// Working, blockaded or suspended.
    pub status: RouteStatus,
    /// Configured volume.
    pub volume: f64,
}

/// An enemy route one of the observer's fleets can strike: the route's id and
/// owner and the endpoint the fleet is watching. Never its volume or cargo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SightedRouteView {
    /// Route id (name it in `Raid` / `Blockade`).
    pub id: RouteId,
    /// The enemy running it.
    pub owner: FactionId,
    /// The endpoint in strike range.
    pub at: SystemId,
    /// Working, blockaded or suspended.
    pub status: RouteStatus,
    /// The own fleet in range (lowest id).
    pub via_fleet: FleetId,
}

/// A directed trade offer the observer made or received, with both legs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeOfferView {
    /// Offer id (`AcceptTrade` / `DeclineTrade` / `WithdrawTrade`).
    pub id: MarketOrderId,
    /// The proposer.
    pub from: FactionId,
    /// The addressee.
    pub to: FactionId,
    /// What the proposer hands over.
    pub give: ResourceBundle,
    /// What the proposer wants back.
    pub receive: ResourceBundle,
    /// Tick the offer lapses.
    pub expires_tick: i64,
}

/// One of the observer's own live market orders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderView {
    /// Order id (`WithdrawTrade` cancels it).
    pub id: MarketOrderId,
    /// The hub whose book holds it.
    pub hub: SystemId,
    /// Buy or sell.
    pub side: MarketSide,
    /// Resource traded.
    pub resource: PhysicalResource,
    /// Units still open.
    pub quantity: f64,
    /// Limit price per unit.
    pub price: f64,
    /// Tick the order lapses.
    pub expires_tick: i64,
}

/// A running victory hold: who is on course to win and since when. Public.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VictoryHoldView {
    /// `CONDITION` (the active victory condition) or `INFLUENCE_TOP`.
    pub kind: String,
    /// The factions holding it.
    pub holders: Vec<FactionId>,
    /// The tick the hold started on.
    pub since_tick: i64,
}

/// Cost and build time of one hull.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShipRuleView {
    /// Paid up front when the hull is ordered.
    pub cost: ResourceBundle,
    /// Ticks in the yard.
    pub build_ticks: i32,
}

/// The price list and limits that apply to the observer right now, from the
/// match's balance profile (public configuration) and the observer's own
/// unlocks. Present only when the view was built with a profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RulesView {
    /// What founding a colony costs.
    pub colony_cost: ResourceBundle,
    /// What one terraform step costs.
    pub terraform_step_cost: ResourceBundle,
    /// What every owned system yields per tick with nothing built.
    pub system_base_yield: ResourceBundle,
    /// The per-tick base yield of each biome found on the observer's planets,
    /// by `Biome` name: what one producer building there yields before
    /// population and tech bonuses (a Mine the Minerals, a Farm the Food...).
    pub biome_yields: BTreeMap<String, ResourceBundle>,
    /// Energy, Minerals and Food the observer can store (each); production
    /// above it is lost. 0: unlimited.
    pub storage_cap: f64,
    /// Defence a defended system musters per unit of its `roughStrength`
    /// (population), before garrison fleets and a defence platform.
    pub system_defense_per_pop: f64,
    /// The hulls the observer can order, by spec.
    pub ships: BTreeMap<String, ShipRuleView>,
    /// The buildings the observer can order, by `BuildingType` name.
    pub buildings: BTreeMap<String, ResourceBundle>,
    /// The techs the observer can start now, with their Tech cost.
    pub research: BTreeMap<TechId, f64>,
    /// The cost of each espionage operation, by operation name.
    pub espionage: BTreeMap<String, ResourceBundle>,
    /// Hulls one shipyard system can have queued.
    pub ship_queue_per_system: i32,
    /// Fleets the observer may still found.
    pub fleet_slots_free: i32,
    /// Route setup cost per unit of volume.
    pub route_setup_cost_per_volume: ResourceBundle,
    /// The largest volume a route may have.
    pub route_max_volume: f64,
    /// Routes the observer may still found.
    pub route_slots_free: i32,
    /// Directed offers the observer may still open.
    pub offer_slots_free: i32,
    /// Market orders the observer may still open.
    pub order_slots_free: i32,
    /// The resource market orders are priced in.
    pub market_currency: PhysicalResource,
    /// The active victory condition.
    pub victory_condition: String,
    /// Ticks the victory condition must be held for.
    pub victory_hold_ticks: i64,
}
