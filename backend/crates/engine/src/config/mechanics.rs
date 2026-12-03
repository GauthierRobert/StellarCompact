//! Balance groups of the mechanics added after the Java-parity port:
//! shipyards, directed trade and market orders, trade routes, colonisation.
//!
//! Each group is optional in a profile. An absent group takes the defaults
//! below, so a profile written before these mechanics existed still loads and
//! plays; the shipped profiles spell every number out.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::macros::null_as_default;
use crate::state::ResourceBundle;

fn non_negative_bundle(b: ResourceBundle) -> bool {
    [b.energy, b.minerals, b.food, b.tech, b.influence]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
}

/// `shipyard` — what a ship costs and how long it takes to build
/// (`BuildFleet`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Shipyard {
    /// Cost of one hull, per ship spec. A spec without an entry costs
    /// [`fallback_cost`](Self::fallback_cost).
    #[serde(default, deserialize_with = "null_as_default")]
    pub costs: BTreeMap<String, ResourceBundle>,
    /// Ticks to build one hull, per ship spec (`> 0`). A spec without an entry
    /// takes [`fallback_build_ticks`](Self::fallback_build_ticks).
    #[serde(default, deserialize_with = "null_as_default")]
    pub build_times: BTreeMap<String, i32>,
    /// Cost of a spec absent from `costs`.
    #[serde(default = "Shipyard::default_fallback_cost")]
    pub fallback_cost: ResourceBundle,
    /// Build time of a spec absent from `build_times` (`> 0`).
    #[serde(default = "Shipyard::default_fallback_build_ticks")]
    pub fallback_build_ticks: i32,
    /// Hulls one system's shipyard works on at once (`>= 1`).
    #[serde(default = "Shipyard::default_max_queue")]
    pub max_queue_per_system: i32,
    /// Fleets one faction may field (`>= 1`). At the cap a finished hull can
    /// only join a fleet parked at its shipyard; otherwise it waits in dock.
    #[serde(default = "Shipyard::default_max_fleets")]
    pub max_fleets_per_faction: i32,
}

canonical_record!(Shipyard as "Shipyard" {
    costs => "costs",
    build_times => "buildTimes",
    fallback_cost => "fallbackCost",
    fallback_build_ticks => "fallbackBuildTicks",
    max_queue_per_system => "maxQueuePerSystem",
    max_fleets_per_faction => "maxFleetsPerFaction",
});

impl Shipyard {
    const fn default_fallback_cost() -> ResourceBundle {
        ResourceBundle::new(10.0, 50.0, 0.0, 0.0, 0.0)
    }

    const fn default_max_fleets() -> i32 {
        12
    }

    const fn default_fallback_build_ticks() -> i32 {
        4
    }

    const fn default_max_queue() -> i32 {
        3
    }

    /// The cost of one hull of `spec`.
    #[must_use]
    pub fn cost_of(&self, spec: &str) -> ResourceBundle {
        self.costs.get(spec).copied().unwrap_or(self.fallback_cost)
    }

    /// The ticks one hull of `spec` takes (at least 1).
    #[must_use]
    pub fn build_ticks_of(&self, spec: &str) -> i32 {
        self.build_times
            .get(spec)
            .copied()
            .unwrap_or(self.fallback_build_ticks)
            .max(1)
    }

    /// The first broken range rule, if any.
    pub(super) fn problem(&self) -> Option<String> {
        if let Some((spec, _)) = self.costs.iter().find(|(_, c)| !non_negative_bundle(**c)) {
            return Some(format!("shipyard.costs.{spec} must be finite amounts >= 0"));
        }
        if let Some((spec, _)) = self.build_times.iter().find(|(_, t)| **t <= 0) {
            return Some(format!("shipyard.buildTimes.{spec} must be > 0"));
        }
        if !non_negative_bundle(self.fallback_cost) {
            return Some("shipyard.fallbackCost must be finite amounts >= 0".to_owned());
        }
        if self.fallback_build_ticks <= 0 {
            return Some("shipyard.fallbackBuildTicks must be > 0".to_owned());
        }
        if self.max_queue_per_system < 1 {
            return Some("shipyard.maxQueuePerSystem must be >= 1".to_owned());
        }
        if self.max_fleets_per_faction < 1 {
            return Some("shipyard.maxFleetsPerFaction must be >= 1".to_owned());
        }
        None
    }
}

impl Default for Shipyard {
    fn default() -> Self {
        Self {
            costs: BTreeMap::new(),
            build_times: BTreeMap::new(),
            fallback_cost: Self::default_fallback_cost(),
            fallback_build_ticks: Self::default_fallback_build_ticks(),
            max_queue_per_system: Self::default_max_queue(),
            max_fleets_per_faction: Self::default_max_fleets(),
        }
    }
}

/// `trade` — directed offers (`ProposeTrade`) and book orders (`PlaceOrder`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Trade {
    /// Ticks an offer stays open when `expiresIn` is not given (`> 0`).
    #[serde(default = "Trade::default_offer_ticks")]
    pub offer_default_ticks: i32,
    /// Longest an offer may stay open; a longer `expiresIn` is shortened to it.
    #[serde(default = "Trade::default_offer_max_ticks")]
    pub offer_max_ticks: i32,
    /// Open offers one faction may have outstanding (`>= 1`).
    #[serde(default = "Trade::default_max_open")]
    pub max_open_offers_per_faction: i32,
    /// Reputation each side gains when a directed trade completes (`>= 0`).
    #[serde(default = "Trade::default_gain")]
    pub reputation_gain_per_trade: f64,
    /// Trade gains never lift a reputation above this value.
    #[serde(default = "Trade::default_gain_cap")]
    pub reputation_gain_cap: f64,
    /// Reputation the proposer loses when its accepted offer cannot be
    /// delivered (`>= 0`).
    #[serde(default = "Trade::default_penalty")]
    pub reputation_penalty_failed_delivery: f64,
    /// Ticks a book order rests when `expiresIn` is not given (`> 0`).
    #[serde(default = "Trade::default_order_ticks")]
    pub order_default_ticks: i32,
    /// Live book orders one faction may have (`>= 1`).
    #[serde(default = "Trade::default_max_open")]
    pub max_open_orders_per_faction: i32,
    /// Size of a trade's smaller leg (summed physical units) that earns the
    /// full `reputation_gain_per_trade`; a smaller trade earns in proportion
    /// (`>= 0`; 0: every trade earns the full gain whatever its size).
    #[serde(default)]
    pub reputation_full_value: f64,
}

canonical_record!(Trade as "Trade" {
    offer_default_ticks => "offerDefaultTicks",
    offer_max_ticks => "offerMaxTicks",
    max_open_offers_per_faction => "maxOpenOffersPerFaction",
    reputation_gain_per_trade => "reputationGainPerTrade",
    reputation_gain_cap => "reputationGainCap",
    reputation_penalty_failed_delivery => "reputationPenaltyFailedDelivery",
    order_default_ticks => "orderDefaultTicks",
    max_open_orders_per_faction => "maxOpenOrdersPerFaction",
    reputation_full_value => "reputationFullValue",
});

impl Trade {
    const fn default_offer_ticks() -> i32 {
        10
    }

    const fn default_offer_max_ticks() -> i32 {
        50
    }

    const fn default_max_open() -> i32 {
        8
    }

    const fn default_gain() -> f64 {
        0.5
    }

    const fn default_gain_cap() -> f64 {
        25.0
    }

    const fn default_penalty() -> f64 {
        2.0
    }

    const fn default_order_ticks() -> i32 {
        20
    }

    pub(super) fn problem(&self) -> Option<String> {
        if self.offer_default_ticks <= 0 || self.offer_max_ticks < self.offer_default_ticks {
            return Some(
                "trade.offerDefaultTicks must be > 0 and <= trade.offerMaxTicks".to_owned(),
            );
        }
        if self.max_open_offers_per_faction < 1 || self.max_open_orders_per_faction < 1 {
            return Some(
                "trade.maxOpenOffersPerFaction and trade.maxOpenOrdersPerFaction must be >= 1"
                    .to_owned(),
            );
        }
        if !self.reputation_gain_cap.is_finite() {
            return Some("trade.reputationGainCap must be finite".to_owned());
        }
        let rep_ok = |v: f64| v.is_finite() && v >= 0.0;
        if !rep_ok(self.reputation_gain_per_trade)
            || !rep_ok(self.reputation_penalty_failed_delivery)
        {
            return Some("trade reputation effects must be finite and >= 0".to_owned());
        }
        if self.order_default_ticks <= 0 {
            return Some("trade.orderDefaultTicks must be > 0".to_owned());
        }
        if !rep_ok(self.reputation_full_value) {
            return Some("trade.reputationFullValue must be finite and >= 0".to_owned());
        }
        None
    }
}

impl Default for Trade {
    fn default() -> Self {
        Self {
            offer_default_ticks: Self::default_offer_ticks(),
            offer_max_ticks: Self::default_offer_max_ticks(),
            max_open_offers_per_faction: Self::default_max_open(),
            reputation_gain_per_trade: Self::default_gain(),
            reputation_gain_cap: Self::default_gain_cap(),
            reputation_penalty_failed_delivery: Self::default_penalty(),
            order_default_ticks: Self::default_order_ticks(),
            max_open_orders_per_faction: Self::default_max_open(),
            reputation_full_value: 0.0,
        }
    }
}

/// `routes` — what an established route costs and yields (`EstablishRoute`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Routes {
    /// Resource units an active route yields per tick per unit of volume,
    /// split evenly over the resources it hauls (`>= 0`).
    #[serde(default = "Routes::default_yield")]
    pub yield_per_volume: f64,
    /// Largest volume one route may carry (`> 0`).
    #[serde(default = "Routes::default_max_volume")]
    pub max_volume: f64,
    /// Routes a faction may own without any Market Hub (`>= 0`).
    #[serde(default = "Routes::default_base_routes")]
    pub base_routes_per_faction: i32,
    /// Further routes per active Market Hub the faction owns (`>= 0`).
    #[serde(default = "Routes::default_routes_per_hub")]
    pub routes_per_market_hub: i32,
    /// One-off cost per unit of volume, paid when the route is established.
    #[serde(default = "Routes::default_setup_cost")]
    pub setup_cost_per_volume: ResourceBundle,
    /// Upkeep per unit of volume per tick while the route is not suspended.
    #[serde(default = "Routes::default_upkeep")]
    pub upkeep_per_volume: ResourceBundle,
    /// Share of the owner's yield the partner at the far end of a
    /// cross-faction route also receives (`[0, 1]`).
    #[serde(default = "Routes::default_partner_share")]
    pub partner_share: f64,
    /// Ticks a route is immune to a further raid after one lands (`>= 0`;
    /// 0: it can be raided every tick).
    #[serde(default)]
    pub raid_cooldown_ticks: i32,
}

canonical_record!(Routes as "Routes" {
    yield_per_volume => "yieldPerVolume",
    max_volume => "maxVolume",
    base_routes_per_faction => "baseRoutesPerFaction",
    routes_per_market_hub => "routesPerMarketHub",
    setup_cost_per_volume => "setupCostPerVolume",
    upkeep_per_volume => "upkeepPerVolume",
    partner_share => "partnerShare",
    raid_cooldown_ticks => "raidCooldownTicks",
});

impl Routes {
    const fn default_yield() -> f64 {
        0.5
    }

    const fn default_max_volume() -> f64 {
        10.0
    }

    const fn default_base_routes() -> i32 {
        1
    }

    const fn default_routes_per_hub() -> i32 {
        2
    }

    const fn default_setup_cost() -> ResourceBundle {
        ResourceBundle::new(2.0, 6.0, 0.0, 0.0, 0.0)
    }

    const fn default_upkeep() -> ResourceBundle {
        ResourceBundle::new(0.1, 0.0, 0.0, 0.0, 0.0)
    }

    const fn default_partner_share() -> f64 {
        0.5
    }

    pub(super) fn problem(&self) -> Option<String> {
        if !self.yield_per_volume.is_finite() || self.yield_per_volume < 0.0 {
            return Some("routes.yieldPerVolume must be finite and >= 0".to_owned());
        }
        if !self.max_volume.is_finite() || self.max_volume <= 0.0 {
            return Some("routes.maxVolume must be finite and > 0".to_owned());
        }
        if self.base_routes_per_faction < 0 || self.routes_per_market_hub < 0 {
            return Some(
                "routes.baseRoutesPerFaction and routes.routesPerMarketHub must be >= 0".to_owned(),
            );
        }
        if !non_negative_bundle(self.setup_cost_per_volume)
            || !non_negative_bundle(self.upkeep_per_volume)
        {
            return Some(
                "routes.setupCostPerVolume and routes.upkeepPerVolume must be finite amounts >= 0"
                    .to_owned(),
            );
        }
        if !(0.0..=1.0).contains(&self.partner_share) {
            return Some("routes.partnerShare must be in [0,1]".to_owned());
        }
        if self.raid_cooldown_ticks < 0 {
            return Some("routes.raidCooldownTicks must be >= 0".to_owned());
        }
        None
    }
}

impl Default for Routes {
    fn default() -> Self {
        Self {
            yield_per_volume: Self::default_yield(),
            max_volume: Self::default_max_volume(),
            base_routes_per_faction: Self::default_base_routes(),
            routes_per_market_hub: Self::default_routes_per_hub(),
            setup_cost_per_volume: Self::default_setup_cost(),
            upkeep_per_volume: Self::default_upkeep(),
            partner_share: Self::default_partner_share(),
            raid_cooldown_ticks: 0,
        }
    }
}

/// `war` — how a war ends by itself: one nobody fights, and one that has
/// cost its two sides too many ships.
///
/// A war with no battle and no raid between its two parties for
/// `white_peace_quiet_ticks` ticks ends in a *white peace*: the war is
/// removed and the two are bound by a Ceasefire for
/// `white_peace_ceasefire_ticks` ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct War {
    /// Quiet ticks after which a war ends by itself (`>= 0`; 0: never).
    #[serde(default)]
    pub white_peace_quiet_ticks: i32,
    /// Duration of the Ceasefire a white peace leaves behind (`>= 0`).
    #[serde(default)]
    pub white_peace_ceasefire_ticks: i32,
    /// War exhaustion at which a war ends in a white peace whether or not it
    /// is still being fought (`>= 0`; 0: wars never end of exhaustion and
    /// none is accrued). A war's exhaustion is the ships its two sides have
    /// lost to each other, times `combat.warExhaustionPerLoss`.
    #[serde(default)]
    pub exhaustion_peace_threshold: i32,
}

canonical_record!(War as "War" {
    white_peace_quiet_ticks => "whitePeaceQuietTicks",
    white_peace_ceasefire_ticks => "whitePeaceCeasefireTicks",
    exhaustion_peace_threshold => "exhaustionPeaceThreshold",
});

impl War {
    pub(super) fn problem(&self) -> Option<String> {
        if self.white_peace_quiet_ticks < 0 || self.white_peace_ceasefire_ticks < 0 {
            return Some(
                "war.whitePeaceQuietTicks and war.whitePeaceCeasefireTicks must be >= 0".to_owned(),
            );
        }
        if self.exhaustion_peace_threshold < 0 {
            return Some("war.exhaustionPeaceThreshold must be >= 0".to_owned());
        }
        None
    }
}

/// `colonisation` — what founding a colony costs and how it starts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Colonisation {
    /// Paid by the coloniser when the colony is founded.
    #[serde(default = "Colonisation::default_cost")]
    pub cost: ResourceBundle,
    /// Population the settled planet starts with (`>= 0`, capped at the
    /// planet's population cap).
    #[serde(default = "Colonisation::default_starter_population")]
    pub starter_population: i64,
    /// Least population a planet of an owned, fed system gains per tick until
    /// it reaches its cap (`>= 0`; 0 restores the proportional-only growth).
    #[serde(default = "Colonisation::default_min_growth")]
    pub min_growth_per_tick: i64,
    /// What every owned system yields per tick whatever is built there: the
    /// settlers' subsistence output (zero when omitted). It is what lets a
    /// faction with no building yet afford its first one.
    #[serde(default)]
    pub system_base_yield: ResourceBundle,
    /// Energy, Minerals and Food a faction can store per owned system
    /// (`>= 0`; 0, the default when omitted, means unlimited). Production
    /// that would lift a stockpile above `storagePerSystem x owned systems`
    /// is lost; trade, tribute and plunder are never capped.
    #[serde(default)]
    pub storage_per_system: f64,
    /// How much dearer each further colony is: founding one costs
    /// `cost x (1 + costGrowthPerSystem x (owned systems - 1))` (`>= 0`; 0,
    /// the default when omitted, keeps the flat cost).
    #[serde(default)]
    pub cost_growth_per_system: f64,
}

canonical_record!(Colonisation as "Colonisation" {
    cost => "cost",
    starter_population => "starterPopulation",
    min_growth_per_tick => "minGrowthPerTick",
    system_base_yield => "systemBaseYield",
    storage_per_system => "storagePerSystem",
    cost_growth_per_system => "costGrowthPerSystem",
});

impl Colonisation {
    const fn default_cost() -> ResourceBundle {
        ResourceBundle::new(20.0, 40.0, 20.0, 0.0, 0.0)
    }

    const fn default_starter_population() -> i64 {
        2
    }

    const fn default_min_growth() -> i64 {
        1
    }

    pub(super) fn problem(&self) -> Option<String> {
        if !non_negative_bundle(self.cost) {
            return Some("colonisation.cost must be finite amounts >= 0".to_owned());
        }
        if !non_negative_bundle(self.system_base_yield) {
            return Some("colonisation.systemBaseYield must be finite amounts >= 0".to_owned());
        }
        if !self.storage_per_system.is_finite() || self.storage_per_system < 0.0 {
            return Some("colonisation.storagePerSystem must be finite and >= 0".to_owned());
        }
        if !self.cost_growth_per_system.is_finite() || self.cost_growth_per_system < 0.0 {
            return Some("colonisation.costGrowthPerSystem must be finite and >= 0".to_owned());
        }
        if self.starter_population < 0 || self.min_growth_per_tick < 0 {
            return Some(
                "colonisation.starterPopulation and colonisation.minGrowthPerTick must be >= 0"
                    .to_owned(),
            );
        }
        None
    }
}

impl Colonisation {
    /// What founding a colony costs a faction that already owns
    /// `owned_systems` systems.
    #[must_use]
    pub fn cost_for(&self, owned_systems: usize) -> ResourceBundle {
        let further = u32::try_from(owned_systems.saturating_sub(1)).unwrap_or(u32::MAX);
        self.cost
            .scale(1.0 + self.cost_growth_per_system * f64::from(further))
    }
}

impl Colonisation {
    /// Colonisation with every number at zero: free, no starter population,
    /// no growth floor. The behaviour before the group existed; used by
    /// fixtures that isolate another rule.
    #[must_use]
    pub const fn inert() -> Self {
        Self {
            cost: ResourceBundle::ZERO,
            starter_population: 0,
            min_growth_per_tick: 0,
            system_base_yield: ResourceBundle::ZERO,
            storage_per_system: 0.0,
            cost_growth_per_system: 0.0,
        }
    }
}

impl Default for Colonisation {
    fn default() -> Self {
        Self {
            cost: Self::default_cost(),
            starter_population: Self::default_starter_population(),
            min_growth_per_tick: Self::default_min_growth(),
            system_base_yield: ResourceBundle::ZERO,
            storage_per_system: 0.0,
            cost_growth_per_system: 0.0,
        }
    }
}

/// `bootstrap` — how a match is laid out before tick 0: how much neutral
/// space each match size deals, what every faction starts with in orbit, and
/// the bounds of the region the map is cut from.
///
/// Read by the match bootstrap only (never by resolution). An absent group
/// takes the historical layout: 1 / 2 / 3 neutral systems per faction and
/// one scout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchBootstrap {
    /// Neutral systems dealt per faction, by match size (`small`, `medium`,
    /// `large`; each `>= 0`, non-decreasing in that order).
    #[serde(default = "MatchBootstrap::default_neutrals")]
    pub neutrals_per_faction: BTreeMap<String, i32>,
    /// The fleets every faction starts with at its home, in order: each is
    /// ship spec → count (`>= 1`). At least one fleet.
    #[serde(default = "MatchBootstrap::default_fleets")]
    pub starter_fleets: Vec<BTreeMap<String, i32>>,
    /// Stars the region must hold per faction before neutrals are dealt
    /// (`>= 1`): the home and room for the fairness guard to choose.
    #[serde(default = "MatchBootstrap::default_region_stars")]
    pub region_stars_per_faction: i32,
    /// Further stars the region must hold whatever the faction count (`>= 0`).
    #[serde(default = "MatchBootstrap::default_region_spare")]
    pub region_spare_stars: i32,
    /// Travel time of a bridge between two parts of the region that the lane
    /// graph does not connect at all (`>= 1`).
    #[serde(default = "MatchBootstrap::default_bridge_ticks")]
    pub unreachable_bridge_ticks: i32,
}

canonical_record!(MatchBootstrap as "MatchBootstrap" {
    neutrals_per_faction => "neutralsPerFaction",
    starter_fleets => "starterFleets",
    region_stars_per_faction => "regionStarsPerFaction",
    region_spare_stars => "regionSpareStars",
    unreachable_bridge_ticks => "unreachableBridgeTicks",
});

impl MatchBootstrap {
    /// The match-size keys of [`neutrals_per_faction`](Self::neutrals_per_faction),
    /// smallest first.
    pub const SIZE_KEYS: [&'static str; 3] = ["small", "medium", "large"];
    /// Most neutral systems a size may deal per faction: keeps the active
    /// region in the dozens of systems whatever a profile asks for.
    pub const MAX_NEUTRALS_PER_FACTION: i32 = 12;

    fn default_neutrals() -> BTreeMap<String, i32> {
        Self::SIZE_KEYS
            .iter()
            .zip([1, 2, 3])
            .map(|(key, n)| ((*key).to_owned(), n))
            .collect()
    }

    fn default_fleets() -> Vec<BTreeMap<String, i32>> {
        vec![BTreeMap::from([("scout".to_owned(), 1)])]
    }

    const fn default_region_stars() -> i32 {
        2
    }

    const fn default_region_spare() -> i32 {
        4
    }

    const fn default_bridge_ticks() -> i32 {
        32
    }

    /// Neutral systems dealt per faction for the size key `size`
    /// (one of [`SIZE_KEYS`](Self::SIZE_KEYS)); 0 for an unknown key.
    #[must_use]
    pub fn neutrals_for(&self, size: &str) -> usize {
        self.neutrals_per_faction
            .get(size)
            .and_then(|n| usize::try_from(*n).ok())
            .unwrap_or(0)
    }

    pub(super) fn problem(&self) -> Option<String> {
        let mut previous = 0;
        for key in Self::SIZE_KEYS {
            let Some(n) = self.neutrals_per_faction.get(key).copied() else {
                return Some(format!("bootstrap.neutralsPerFaction is missing '{key}'"));
            };
            if !(previous..=Self::MAX_NEUTRALS_PER_FACTION).contains(&n) {
                return Some(format!(
                    "bootstrap.neutralsPerFaction must be non-decreasing from small to large, \
                     within 0..={}",
                    Self::MAX_NEUTRALS_PER_FACTION
                ));
            }
            previous = n;
        }
        if self.neutrals_per_faction.len() != Self::SIZE_KEYS.len() {
            return Some(
                "bootstrap.neutralsPerFaction has an unknown key (expected small, medium, large)"
                    .to_owned(),
            );
        }
        if self.starter_fleets.is_empty() {
            return Some("bootstrap.starterFleets must name at least one fleet".to_owned());
        }
        for fleet in &self.starter_fleets {
            if fleet.is_empty() || fleet.values().any(|count| *count < 1) {
                return Some(
                    "bootstrap.starterFleets: every fleet needs at least one ship, counts >= 1"
                        .to_owned(),
                );
            }
        }
        if self.region_stars_per_faction < 1 || self.region_spare_stars < 0 {
            return Some(
                "bootstrap.regionStarsPerFaction must be >= 1 and regionSpareStars >= 0".to_owned(),
            );
        }
        if self.unreachable_bridge_ticks < 1 {
            return Some("bootstrap.unreachableBridgeTicks must be >= 1".to_owned());
        }
        None
    }
}

impl Default for MatchBootstrap {
    fn default() -> Self {
        Self {
            neutrals_per_faction: Self::default_neutrals(),
            starter_fleets: Self::default_fleets(),
            region_stars_per_faction: Self::default_region_stars(),
            region_spare_stars: Self::default_region_spare(),
            unreachable_bridge_ticks: Self::default_bridge_ticks(),
        }
    }
}
