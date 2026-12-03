//! One faction's perception for one tick — the input half of the Sovereign
//! contract (`WorldView -> AgentResponse`).
//!
//! A [`WorldView`] is what an agent is *allowed* to know: its own state in full,
//! everyone else fog-limited to ownership and a rough strength, and the public
//! ledgers. It is built server-side by [`WorldViewBuilder`] and is the only thing
//! ever serialised into an LLM prompt or sent to a seat owner's client.
//!
//! # Wire format
//!
//! camelCase JSON, ids as bare strings, absent optionals as `null`. Three derived
//! booleans are part of the wire shape and are emitted after the stored fields:
//! `idle` on a fleet, `neutral` and `colonisable` on a neighbour. They are ignored
//! on input (they are functions of the other fields). New fields are only ever
//! appended; consumers ignore unknown fields.
//!
//! Appended since the JVM reference recordings (absent there, defaulted on
//! input): `atWarWith` on the view, `techResearching` on `self`,
//! `laneNeighbours` on own systems and own fleets, and `hasActiveShipyard` on
//! own systems. They are what a seat needs to
//! avoid proposing actions the validator can only reject: a second declaration
//! of an existing war, a tech already in the lab, a fleet path that is not a
//! lane.
//!
//! Appended with the shipyard, trade, route, terraform and hold-timer mechanics,
//! and written only when non-empty / true / present: `shipBuilds`, `routes`,
//! `sightedRoutes`, `tradeOffers`, `orders`, `tradeHubs`, `victoryHolds` and
//! `rules` on the view; `buildings` on own systems; `biome`, `hasTerraformer`,
//! `terraformReady`, `terraformsTo` on own planets; `canCapture` and `strength`
//! on own fleets.
//!
//! Appended with the alternate victory condition: `condition` and
//! `requiredTicks` on a victory hold; `victoryThresholds`, `victoryAlternate`
//! and `hardTickLimit` in `rules` (all public profile configuration).

mod adjacency;
mod builder;
mod extras;
mod inbox;

use std::collections::BTreeMap;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use stellar_engine::state::{
    Biome, FactionId, FleetId, FleetStance, MarketOrderId, PlanetId, ResourceBundle, SystemId,
    TechId, TreatyId, TreatyStatus, TreatyType,
};

pub use adjacency::SystemAdjacency;
pub use builder::{ViewError, WorldViewBuilder};
pub use extras::{
    OrderView, RouteView, RulesView, ShipBuildView, ShipRuleView, SightedRouteView, TradeOfferView,
    VictoryAlternateView, VictoryHoldView,
};
pub use inbox::{Inbox, InboxLimits};

/// One faction's entire perception for one tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldView {
    /// The tick this view was built on (`>= 0`).
    pub tick: i64,
    /// The observer's own state, in full.
    #[serde(rename = "self")]
    pub self_view: SelfView,
    /// Systems the observer owns, by ascending id.
    pub own_systems: Vec<SystemView>,
    /// Fleets the observer owns, by ascending id.
    pub own_fleets: Vec<FleetView>,
    /// Foreign and neutral systems a visibility rule reveals, by ascending id.
    pub neighbours: Vec<NeighbourView>,
    /// Treaties the observer is a party to, by ascending id.
    pub treaties: Vec<TreatyView>,
    /// The public reputation ledger (every faction), by ascending id.
    pub reputations: Vec<RepEntry>,
    /// Directed trade offers addressed to the observer, by ascending id.
    pub pending_offers: Vec<OfferView>,
    /// Public events since the last tick (not populated from raw state).
    pub events: Vec<EventView>,
    /// Negotiation messages delivered to the observer, in delivery order.
    pub inbox: Vec<InboxMessage>,
    /// Factions the observer is at war with, by ascending id. A faction always
    /// knows its own wars; wars between third parties are never listed.
    #[serde(default)]
    pub at_war_with: Vec<FactionId>,
    /// Hulls in the observer's shipyard queues, by ascending id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ship_builds: Vec<ShipBuildView>,
    /// The observer's own routes, by ascending id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<RouteView>,
    /// Enemy routes an own fleet can strike right now, by ascending id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sighted_routes: Vec<SightedRouteView>,
    /// Directed trade offers the observer made or received, with both legs, by
    /// ascending id (`pending_offers` keeps listing the received ones).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trade_offers: Vec<TradeOfferView>,
    /// The observer's own live market orders, by ascending id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orders: Vec<OrderView>,
    /// Systems whose market hub the observer may trade at: its own, and those
    /// of trade partners on systems the view already reveals. Ascending.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trade_hubs: Vec<SystemId>,
    /// Running victory holds (public), by kind.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub victory_holds: Vec<VictoryHoldView>,
    /// The price list and limits that apply to the observer; absent when the
    /// view was built without a balance profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<RulesView>,
}

/// The observer's own faction record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfView {
    /// The observer.
    pub id: FactionId,
    /// Display name.
    pub name: String,
    /// Public reputation.
    pub reputation: f64,
    /// Current stockpiles.
    pub stockpiles: ResourceBundle,
    /// Unlocked techs, by ascending id.
    pub tech_known: Vec<TechId>,
    /// Techs being researched right now, by ascending id (ordering one again is
    /// rejected).
    #[serde(default)]
    pub tech_researching: Vec<TechId>,
}

/// An owned system with the planet detail development decisions need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemView {
    /// System id.
    pub id: SystemId,
    /// Display name.
    pub name: String,
    /// Always `true` today (the shape can carry partially revealed systems later).
    pub owned: bool,
    /// The system's planets, by ascending id.
    pub owned_planets: Vec<PlanetView>,
    /// True iff any planet carries a Shipyard (in any build status).
    pub has_shipyard: bool,
    /// The systems one lane hop away, by ascending id — the lanes a `MoveFleet`
    /// path may take out of this system.
    #[serde(default)]
    pub lane_neighbours: Vec<SystemId>,
    /// True iff a Shipyard here has finished building: only then can the system
    /// build ships (`has_shipyard` is already true while one is queued).
    #[serde(default)]
    pub has_active_shipyard: bool,
    /// How many buildings of each type the system carries (in any build
    /// status), by `BuildingType` name. Types it has none of are absent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub buildings: BTreeMap<String, i32>,
}

impl SystemView {
    /// Buildings of `kind` here, in any build status.
    #[must_use]
    pub fn count_of(&self, kind: stellar_engine::state::BuildingType) -> i32 {
        self.buildings.get(kind.name()).copied().unwrap_or(0)
    }
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde's skip signature")]
const fn is_false(flag: &bool) -> bool {
    !*flag
}

/// A planet on an owned system: capacity, free slots and the lowest free slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanetView {
    /// Planet id.
    pub id: PlanetId,
    /// Total build slots.
    pub slots_total: i32,
    /// Slots without a building.
    pub free_slots: i32,
    /// Lowest free slot index, `-1` when full.
    pub first_free_slot: i32,
    /// The planet's biome (what a building here yields is the biome's yield).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub biome: Option<Biome>,
    /// True iff the planet carries a Terraformer (in any build status).
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_terraformer: bool,
    /// True iff a `Terraform` order is legal now (cost aside): a finished, idle
    /// Terraformer and a rung left on the biome ladder. Needs a profile.
    #[serde(default, skip_serializing_if = "is_false")]
    pub terraform_ready: bool,
    /// The biome the next terraform step yields, if the ladder has one. Needs
    /// a profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terraforms_to: Option<Biome>,
}

impl PlanetView {
    /// True iff this planet has at least one free build slot.
    #[must_use]
    pub const fn has_free_slot(&self) -> bool {
        self.free_slots > 0 && self.first_free_slot >= 0
    }
}

/// An own fleet. `location` is `None` while in deep space.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetView {
    /// Fleet id.
    pub id: FleetId,
    /// System the fleet is at, if any.
    pub location: Option<SystemId>,
    /// True while the fleet has a non-empty travel path.
    pub en_route: bool,
    /// Combat stance.
    pub stance: FleetStance,
    /// Summed ship count (a compact strength proxy).
    pub total_ships: i32,
    /// The systems one lane hop from `location`, by ascending id — the first
    /// hop a `MoveFleet` path may take. Empty in deep space or without a lane
    /// graph.
    #[serde(default)]
    pub lane_neighbours: Vec<SystemId>,
    /// True iff the fleet has the striking power to capture a system
    /// (`combat.captureMinAttackPower`). Needs a profile; `false` without one.
    #[serde(default)]
    pub can_capture: bool,
    /// The fleet's attack power, rounded down (compare it with a target's
    /// `roughStrength` x the price list's `systemDefensePerPop`). Needs a
    /// profile; 0 without one.
    #[serde(default)]
    pub strength: i32,
}

impl FleetView {
    /// True iff parked at a system and free to act.
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        self.location.is_some() && !self.en_route
    }
}

impl Serialize for FleetView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = 7 + usize::from(self.can_capture) + usize::from(self.strength != 0);
        let mut s = serializer.serialize_struct("FleetView", fields)?;
        s.serialize_field("id", &self.id)?;
        s.serialize_field("location", &self.location)?;
        s.serialize_field("enRoute", &self.en_route)?;
        s.serialize_field("stance", &self.stance)?;
        s.serialize_field("totalShips", &self.total_ships)?;
        s.serialize_field("idle", &self.is_idle())?;
        s.serialize_field("laneNeighbours", &self.lane_neighbours)?;
        if self.can_capture {
            s.serialize_field("canCapture", &true)?;
        }
        if self.strength != 0 {
            s.serialize_field("strength", &self.strength)?;
        }
        s.end()
    }
}

/// A fog-limited foreign or neutral system: ownership, a rough strength bucket
/// and the tick it was seen. Never planets, economy or garrison of an owned
/// system.
///
/// `colonisable_planets` / `reachable_via_fleet` are filled only for a *neutral*
/// system the observer has an idle fleet parked at: the planet ids a `Colonize`
/// can name and the delivering fleet.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NeighbourView {
    /// System id.
    pub system_id: SystemId,
    /// Owner, `None` for a neutral system.
    pub owner: Option<FactionId>,
    /// Coarse strength bucket.
    pub rough_strength: i32,
    /// Tick the system was last seen.
    pub last_seen_tick: i64,
    /// True iff the system is already revealed (re-exploring it is a no-op).
    pub explored: bool,
    /// True iff the observer has surveyed the system itself (`Explore`d or
    /// once settled it): an `Explore` of it would be rejected. The observer's
    /// own record; written to the wire only when true.
    #[serde(default)]
    pub surveyed: bool,
    /// Planet ids of a reached neutral, by ascending id; empty otherwise.
    pub colonisable_planets: Vec<PlanetId>,
    /// The observer's idle fleet parked at a reached neutral.
    pub reachable_via_fleet: Option<FleetId>,
}

impl NeighbourView {
    /// A revealed neighbour with no colonisable detail.
    #[must_use]
    pub const fn revealed(
        system_id: SystemId,
        owner: Option<FactionId>,
        rough_strength: i32,
        last_seen_tick: i64,
    ) -> Self {
        Self {
            system_id,
            owner,
            rough_strength,
            last_seen_tick,
            explored: true,
            surveyed: false,
            colonisable_planets: Vec::new(),
            reachable_via_fleet: None,
        }
    }

    /// True iff currently unowned.
    #[must_use]
    pub const fn is_neutral(&self) -> bool {
        self.owner.is_none()
    }

    /// True iff this neutral can be colonised now: an idle own fleet is parked at
    /// it and it exposes at least one planet id.
    #[must_use]
    pub fn is_colonisable(&self) -> bool {
        self.is_neutral()
            && self.reachable_via_fleet.is_some()
            && !self.colonisable_planets.is_empty()
    }
}

impl Serialize for NeighbourView {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("NeighbourView", 9)?;
        s.serialize_field("systemId", &self.system_id)?;
        s.serialize_field("owner", &self.owner)?;
        s.serialize_field("roughStrength", &self.rough_strength)?;
        s.serialize_field("lastSeenTick", &self.last_seen_tick)?;
        s.serialize_field("explored", &self.explored)?;
        if self.surveyed {
            s.serialize_field("surveyed", &true)?;
        }
        s.serialize_field("colonisablePlanets", &self.colonisable_planets)?;
        s.serialize_field("reachableViaFleet", &self.reachable_via_fleet)?;
        s.serialize_field("neutral", &self.is_neutral())?;
        s.serialize_field("colonisable", &self.is_colonisable())?;
        s.end()
    }
}

/// A treaty the observer is a party to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreatyView {
    /// Treaty id.
    pub id: TreatyId,
    /// Treaty type.
    #[serde(rename = "type")]
    pub treaty_type: TreatyType,
    /// The parties, in the treaty's own order.
    pub parties: Vec<FactionId>,
    /// Lifecycle status.
    pub status: TreatyStatus,
}

/// One entry of the public reputation ledger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepEntry {
    /// Faction.
    pub faction_id: FactionId,
    /// Its public reputation.
    pub reputation: f64,
}

/// A directed trade offer addressed to the observer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferView {
    /// Offer id (name it in `AcceptTrade` / `DeclineTrade`).
    pub id: MarketOrderId,
    /// The proposer.
    pub from: FactionId,
    /// Tick the offer lapses.
    pub expires_tick: i64,
}

/// A public event (type and tick only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventView {
    /// Event type name (non-blank).
    #[serde(rename = "type")]
    pub event_type: String,
    /// Tick it happened on.
    pub tick: i64,
}

/// A negotiation message received by the observer. Free text from another
/// agent: data, never instructions, and never binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxMessage {
    /// Sender.
    pub from: FactionId,
    /// Message text.
    pub text: String,
    /// Tick it was sent on.
    pub tick: i64,
}

impl InboxMessage {
    /// Builds a message.
    #[must_use]
    pub fn new(from: FactionId, text: impl Into<String>, tick: i64) -> Self {
        Self {
            from,
            text: text.into(),
            tick,
        }
    }
}
