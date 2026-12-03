//! Balance profiles: every gameplay number the engine uses.
//!
//! No gameplay constant is hardcoded in the rules — the resolver reads them from
//! the [`BalanceProfile`] passed alongside the state (the state only references
//! the profile by name and version). Two profiles ship embedded in the crate
//! ([`SMALL_DEFAULT_JSON`], [`LARGE_PERSISTENT_JSON`]); others load from a string
//! or a path. Loading is strict: unknown keys, missing groups and out-of-range
//! values fail loudly at load time rather than corrupting a match mid-tick (see
//! [`BalanceProfile::from_json`]).
//!
//! # Shape rules
//! * Maps are keyed by config keys (`BuildingType::config_key()`, ship spec,
//!   tech id, ...).
//! * The *additive* groups (`movement`, `homePlacement`, `espionage`,
//!   `influence`, `progression`, `season`, `production`, `kardashev`) may be
//!   omitted from a profile; they then take their inert [`Default`]. Inside a
//!   group that *is* present, an omitted number is `0` (not the inert default).
//! * Several groups clamp out-of-range numbers into a safe range (`normalized`);
//!   loading applies this, and the positional constructors do too. A struct
//!   literal does not — call `.normalized()` yourself.

mod loader;
mod mechanics;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::canonical_record;
use crate::compat::{is_blank, java_trim};
use crate::macros::{java_enum, null_as_default};

pub use crate::state::ResourceBundle;
pub use loader::{BalanceError, LARGE_PERSISTENT_JSON, SMALL_DEFAULT_JSON};
pub use mechanics::{Colonisation, MatchBootstrap, Routes, Shipyard, Trade, War};

/// Clamps into `[0, 1]`; NaN is passed through (and rejected by validation).
fn clamp_unit(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn non_negative(v: f64) -> f64 {
    if v < 0.0 { 0.0 } else { v }
}

/// A complete set of gameplay tunables. See the [module docs](self).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BalanceProfile {
    /// Profile name (matches `GameState::balance_profile_name`).
    pub name: String,
    /// Profile version (`> 0`).
    pub version: i32,
    /// Yields, upkeep and deficit attrition.
    pub resources: Resources,
    /// Population growth, decline and caps.
    pub population: Population,
    /// Order-book policy, currency, blockade and raid factors.
    pub market: Market,
    /// Build times, costs and the terraform chain.
    pub construction: Construction,
    /// The combat model's coefficients.
    pub combat: Combat,
    /// Lane-travel cost and interception switch.
    pub movement: Movement,
    /// The tech tree: costs, times, multipliers, prerequisites, unlocks.
    pub tech: Tech,
    /// Reputation coefficients and treaty enforcement weights.
    pub diplomacy: Diplomacy,
    /// Victory conditions and score weights.
    pub victory: Victory,
    /// Real-time pacing (orchestration only; never read by resolution).
    pub tick: Tick,
    /// Fair home-system placement constraints.
    pub home_placement: HomePlacement,
    /// Espionage odds, costs and effect magnitudes.
    pub espionage: Espionage,
    /// Influence accrual and decay.
    pub influence: Influence,
    /// Cross-match progression (galaxy tier, seat gating, starter loadout).
    pub progression: Progression,
    /// Season aggregation weights.
    pub season: Season,
    /// Mine taper and energy brownout.
    pub production: Production,
    /// Kardashev energy-capture scale.
    pub kardashev: Kardashev,
    /// Ship costs and build times (`BuildFleet`).
    pub shipyard: Shipyard,
    /// Directed offers and book orders.
    pub trade: Trade,
    /// Trade-route costs and yields.
    pub routes: Routes,
    /// Colony cost, starter population and minimum growth.
    pub colonisation: Colonisation,
    /// White peace: how a war nobody fights ends.
    pub war: War,
    /// Match layout before tick 0: neutral space per size, starter fleets.
    pub bootstrap: MatchBootstrap,
}

canonical_record!(BalanceProfile as "BalanceProfile" {
    name => "name",
    version => "version",
    resources => "resources",
    population => "population",
    market => "market",
    construction => "construction",
    combat => "combat",
    movement => "movement",
    tech => "tech",
    diplomacy => "diplomacy",
    victory => "victory",
    tick => "tick",
    home_placement => "homePlacement",
    espionage => "espionage",
    influence => "influence",
    progression => "progression",
    season => "season",
    production => "production",
    kardashev => "kardashev",
    shipyard => "shipyard",
    trade => "trade",
    routes => "routes",
    colonisation => "colonisation",
    war => "war",
    bootstrap => "bootstrap",
});

/// Base yields, upkeep and deficit handling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resources {
    /// Base per-tick yield of a planet, by biome key.
    pub biome_yields: BTreeMap<String, ResourceBundle>,
    /// Per-tick upkeep, by building key or ship spec.
    pub upkeep: BTreeMap<String, ResourceBundle>,
    /// Fraction in `(0, 1]` lost per tick to attrition while in deficit.
    #[serde(default)]
    pub deficit_attrition_rate: f64,
}

canonical_record!(Resources as "Resources" {
    biome_yields => "biomeYields",
    upkeep => "upkeep",
    deficit_attrition_rate => "deficitAttritionRate",
});

impl Resources {
    /// Builds the group.
    #[must_use]
    pub fn new(
        biome_yields: BTreeMap<String, ResourceBundle>,
        upkeep: BTreeMap<String, ResourceBundle>,
        deficit_attrition_rate: f64,
    ) -> Self {
        Self {
            biome_yields,
            upkeep,
            deficit_attrition_rate,
        }
    }
}

/// Population dynamics.
///
/// The production formula's population factor is
/// `1 + population x productionPerPop`; a colony's cap is `baseCap` plus the
/// `capByBuilding` contribution of each of the planet's active buildings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Population {
    /// Population gained per unit of Food surplus per tick.
    #[serde(default)]
    pub growth_per_food_surplus: f64,
    /// Population lost per unit of Food shortfall per tick (famine).
    #[serde(default)]
    pub decline_per_food_deficit: f64,
    /// Production multiplier added per unit of population.
    #[serde(default)]
    pub production_per_pop: f64,
    /// Population cap before cap-raising buildings.
    #[serde(default)]
    pub base_cap: i64,
    /// Population-cap contribution per building key.
    pub cap_by_building: BTreeMap<String, i32>,
}

canonical_record!(Population as "Population" {
    growth_per_food_surplus => "growthPerFoodSurplus",
    decline_per_food_deficit => "declinePerFoodDeficit",
    production_per_pop => "productionPerPop",
    base_cap => "baseCap",
    cap_by_building => "capByBuilding",
});

impl Population {
    /// Builds the group.
    #[must_use]
    pub fn new(
        growth_per_food_surplus: f64,
        decline_per_food_deficit: f64,
        production_per_pop: f64,
        base_cap: i64,
        cap_by_building: BTreeMap<String, i32>,
    ) -> Self {
        Self {
            growth_per_food_surplus,
            decline_per_food_deficit,
            production_per_pop,
            base_cap,
            cap_by_building,
        }
    }
}

/// Mineral sink and energy brownout.
///
/// * **Mine taper.** The first `mine_soft_cap_per_planet` active mines on a
///   planet yield full base; the k-th mine past the cap yields
///   `base x mine_taper_factor^k`. The series converges, so per-planet mine
///   output is bounded however many mines are built.
/// * **Energy brownout.** While a faction is in Energy deficit, *all* its
///   production is scaled by `energy_brownout_factor`.
///
/// The [`Default`] is inert (unreachable cap, no taper, no brownout).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Production {
    /// Active mines per planet at full yield (`>= 0`).
    #[serde(default)]
    pub mine_soft_cap_per_planet: i32,
    /// Geometric decay per mine past the soft cap, in `[0, 1]`.
    #[serde(default)]
    pub mine_taper_factor: f64,
    /// Multiplier on all production while in Energy deficit, in `[0, 1]`.
    #[serde(default)]
    pub energy_brownout_factor: f64,
}

canonical_record!(Production as "Production" {
    mine_soft_cap_per_planet => "mineSoftCapPerPlanet",
    mine_taper_factor => "mineTaperFactor",
    energy_brownout_factor => "energyBrownoutFactor",
});

impl Production {
    /// Builds the group, clamped (see [`Self::normalized`]).
    #[must_use]
    pub fn new(
        mine_soft_cap_per_planet: i32,
        mine_taper_factor: f64,
        energy_brownout_factor: f64,
    ) -> Self {
        Self {
            mine_soft_cap_per_planet,
            mine_taper_factor,
            energy_brownout_factor,
        }
        .normalized()
    }

    /// Floors the soft cap at 0 and clamps both fractions into `[0, 1]`, so a
    /// malformed profile can neither amplify production nor drive it negative.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.mine_soft_cap_per_planet = self.mine_soft_cap_per_planet.max(0);
        self.mine_taper_factor = clamp_unit(self.mine_taper_factor);
        self.energy_brownout_factor = clamp_unit(self.energy_brownout_factor);
        self
    }
}

impl Default for Production {
    fn default() -> Self {
        Self::new(i32::MAX, 1.0, 1.0)
    }
}

/// Kardashev progression — the energy-capture axis.
///
/// A faction's captured power (watts) is derived each tick from its active
/// buildings, megastructures and unlocked techs (see [`crate::kardashev`]). The
/// [`Default`] is inert (0 W captured, Ascension at Type III).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Kardashev {
    /// Baseline planetary-grid watts per owned active system (`>= 0`).
    #[serde(default)]
    pub base_watts_per_system: f64,
    /// Watts per unit of population (`>= 0`).
    #[serde(default)]
    pub population_watt_factor: f64,
    /// Watts per active building, by building key.
    #[serde(default, deserialize_with = "null_as_default")]
    pub watts_per_building: BTreeMap<String, f64>,
    /// Multiplier on planetary-grid watts per unlocked tech id.
    #[serde(default, deserialize_with = "null_as_default")]
    pub tech_watt_multipliers: BTreeMap<String, f64>,
    /// Weight folding K into the ranking score.
    #[serde(default)]
    pub score_weight: f64,
    /// Tier that must be reached for an Ascension victory (`>= 1`).
    #[serde(default)]
    pub ascension_required_tier: i32,
    /// Ticks the tier must be held (`>= 0`; reserved).
    #[serde(default)]
    pub ascension_hold_ticks: i32,
}

canonical_record!(Kardashev as "Kardashev" {
    base_watts_per_system => "baseWattsPerSystem",
    population_watt_factor => "populationWattFactor",
    watts_per_building => "wattsPerBuilding",
    tech_watt_multipliers => "techWattMultipliers",
    score_weight => "scoreWeight",
    ascension_required_tier => "ascensionRequiredTier",
    ascension_hold_ticks => "ascensionHoldTicks",
});

impl Kardashev {
    /// Floors the watt factors at 0, the required tier at 1 and the hold at 0.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.base_watts_per_system = non_negative(self.base_watts_per_system);
        self.population_watt_factor = non_negative(self.population_watt_factor);
        self.ascension_required_tier = self.ascension_required_tier.max(1);
        self.ascension_hold_ticks = self.ascension_hold_ticks.max(0);
        self
    }
}

impl Default for Kardashev {
    fn default() -> Self {
        Self {
            base_watts_per_system: 0.0,
            population_watt_factor: 0.0,
            watts_per_building: BTreeMap::new(),
            tech_watt_multipliers: BTreeMap::new(),
            score_weight: 0.0,
            ascension_required_tier: 3,
            ascension_hold_ticks: 0,
        }
    }
}

/// Market order-book policy and route interdiction factors.
///
/// Order-book prices are scalars denominated in `currency` (a
/// [`PhysicalResource`](crate::state::PhysicalResource) name): the matcher pays
/// `qty x price` of it from buyer to seller. A blockade removes
/// `blockade_throughput_factor` of a route's throughput; a raid steals at most
/// `raid_steal_fraction` of a cycle's cargo, scaled by a seeded roll.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Market {
    /// Matching discipline; the engine implements `"priceTimePriority"`.
    #[serde(default)]
    pub match_policy: String,
    /// Influence generated per unit of route volume.
    #[serde(default)]
    pub route_influence_per_volume: f64,
    /// Physical resource the order book is priced in.
    #[serde(default)]
    pub currency: String,
    /// Fraction of throughput a blockade removes, in `[0, 1]`.
    #[serde(default)]
    pub blockade_throughput_factor: f64,
    /// Maximum fraction of cargo a raid steals, in `[0, 1]`.
    #[serde(default)]
    pub raid_steal_fraction: f64,
}

canonical_record!(Market as "Market" {
    match_policy => "matchPolicy",
    route_influence_per_volume => "routeInfluencePerVolume",
    currency => "currency",
    blockade_throughput_factor => "blockadeThroughputFactor",
    raid_steal_fraction => "raidStealFraction",
});

impl Market {
    /// A market with inert interdiction factors (a blockade removes nothing, a
    /// raid steals nothing).
    #[must_use]
    pub fn new(
        match_policy: impl Into<String>,
        route_influence_per_volume: f64,
        currency: impl Into<String>,
    ) -> Self {
        Self {
            match_policy: match_policy.into(),
            route_influence_per_volume,
            currency: currency.into(),
            blockade_throughput_factor: 0.0,
            raid_steal_fraction: 0.0,
        }
    }

    /// Clamps both interdiction fractions into `[0, 1]`.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.blockade_throughput_factor = clamp_unit(self.blockade_throughput_factor);
        self.raid_steal_fraction = clamp_unit(self.raid_steal_fraction);
        self
    }
}

/// Build times, costs and the terraform chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Construction {
    /// Ticks to finish each building, by building key; also `"terraformerStep"`,
    /// the ticks one terraform step takes.
    pub build_times: BTreeMap<String, i32>,
    /// Cost to queue each building, by building key.
    pub costs: BTreeMap<String, ResourceBundle>,
    /// Biome key -> the biome one terraform step turns it into.
    #[serde(default, deserialize_with = "null_as_default")]
    pub terraform_chain: BTreeMap<String, String>,
    /// Cost of one terraform step, paid when the `Terraform` order is given
    /// (zero when omitted).
    #[serde(default)]
    pub terraform_step_cost: ResourceBundle,
}

canonical_record!(Construction as "Construction" {
    build_times => "buildTimes",
    costs => "costs",
    terraform_chain => "terraformChain",
    terraform_step_cost => "terraformStepCost",
});

impl Construction {
    /// Builds the group.
    #[must_use]
    pub fn new(
        build_times: BTreeMap<String, i32>,
        costs: BTreeMap<String, ResourceBundle>,
        terraform_chain: BTreeMap<String, String>,
    ) -> Self {
        Self {
            build_times,
            costs,
            terraform_chain,
            terraform_step_cost: ResourceBundle::ZERO,
        }
    }
}

/// Coefficients of the combat model.
///
/// Strength is summed per ship spec (`shipAttack`/`shipDefense` x
/// `tierMultipliers`), scaled by the fleet's stance modifier, the defender's
/// terrain and defence-platform multipliers, and a seeded roll drawn uniformly
/// from `varianceBand`. Winner and loser then lose their respective fraction of
/// ships.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Combat {
    /// Tier/tech multiplier per ship spec.
    pub tier_multipliers: BTreeMap<String, f64>,
    /// `[lo, hi]` bounds of the seeded variance roll.
    pub variance_band: Vec<f64>,
    /// Defender multiplier when the system has an active defence platform.
    #[serde(default)]
    pub defense_platform_bonus: f64,
    /// Loyalty lost by a freshly captured system.
    #[serde(default)]
    pub occupation_loyalty_penalty: f64,
    /// War exhaustion accrued per ship lost.
    #[serde(default)]
    pub war_exhaustion_per_loss: f64,
    /// Base attack per ship spec.
    #[serde(default, deserialize_with = "null_as_default")]
    pub ship_attack: BTreeMap<String, f64>,
    /// Base defence per ship spec.
    #[serde(default, deserialize_with = "null_as_default")]
    pub ship_defense: BTreeMap<String, f64>,
    /// Attack multiplier per fleet stance name.
    #[serde(default, deserialize_with = "null_as_default")]
    pub stance_attack_mod: BTreeMap<String, f64>,
    /// Defence multiplier per fleet stance name.
    #[serde(default, deserialize_with = "null_as_default")]
    pub stance_defense_mod: BTreeMap<String, f64>,
    /// Flat defender multiplier for a system assault (`> 0`, else 1).
    #[serde(default)]
    pub terrain_defense_mod: f64,
    /// Fraction of ships the winner loses (`>= 0`).
    #[serde(default)]
    pub loss_fraction_winner: f64,
    /// Fraction of ships the loser loses (`> 0`, else 1).
    #[serde(default)]
    pub loss_fraction_loser: f64,
    /// Attack power an assaulting force needs to take a system it has won
    /// (`>= 0`). Whatever the value, a force with no attack power at all
    /// captures nothing.
    #[serde(default)]
    pub capture_min_attack_power: f64,
    /// Defence an owned system's population contributes to its garrison when
    /// the system is assaulted, per head (`>= 0`; 0, the default when
    /// omitted, means an ungarrisoned system falls to any assault).
    #[serde(default)]
    pub militia_defense_per_pop: f64,
    /// Multiplier on the militia of a faction's **last** system: a people
    /// with nowhere left to go fights harder (`>= 1`; 0, the default when
    /// omitted, is read as 1: no last stand).
    #[serde(default)]
    pub last_stand_militia_mod: f64,
}

canonical_record!(Combat as "Combat" {
    tier_multipliers => "tierMultipliers",
    variance_band => "varianceBand",
    defense_platform_bonus => "defensePlatformBonus",
    occupation_loyalty_penalty => "occupationLoyaltyPenalty",
    war_exhaustion_per_loss => "warExhaustionPerLoss",
    ship_attack => "shipAttack",
    ship_defense => "shipDefense",
    stance_attack_mod => "stanceAttackMod",
    stance_defense_mod => "stanceDefenseMod",
    terrain_defense_mod => "terrainDefenseMod",
    loss_fraction_winner => "lossFractionWinner",
    loss_fraction_loser => "lossFractionLoser",
    capture_min_attack_power => "captureMinAttackPower",
    militia_defense_per_pop => "militiaDefensePerPop",
    last_stand_militia_mod => "lastStandMilitiaMod",
});

impl Combat {
    /// The basic combat block: no per-spec attack/defence tables or stance
    /// modifiers, neutral terrain, the winner loses nothing and the loser
    /// everything.
    #[must_use]
    pub fn basic(
        tier_multipliers: BTreeMap<String, f64>,
        variance_band: Vec<f64>,
        defense_platform_bonus: f64,
        occupation_loyalty_penalty: f64,
        war_exhaustion_per_loss: f64,
    ) -> Self {
        Self {
            tier_multipliers,
            variance_band,
            defense_platform_bonus,
            occupation_loyalty_penalty,
            war_exhaustion_per_loss,
            ship_attack: BTreeMap::new(),
            ship_defense: BTreeMap::new(),
            stance_attack_mod: BTreeMap::new(),
            stance_defense_mod: BTreeMap::new(),
            terrain_defense_mod: 1.0,
            loss_fraction_winner: 0.0,
            loss_fraction_loser: 1.0,
            capture_min_attack_power: 0.0,
            militia_defense_per_pop: 0.0,
            last_stand_militia_mod: 1.0,
        }
    }

    /// Replaces non-positive terrain and loser-loss values with their neutral
    /// `1.0` (so an omitted number is inert) and floors the winner loss at 0.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        if self.terrain_defense_mod <= 0.0 {
            self.terrain_defense_mod = 1.0;
        }
        if self.loss_fraction_loser <= 0.0 {
            self.loss_fraction_loser = 1.0;
        }
        self.loss_fraction_winner = non_negative(self.loss_fraction_winner);
        self.capture_min_attack_power = non_negative(self.capture_min_attack_power);
        self.militia_defense_per_pop = non_negative(self.militia_defense_per_pop);
        if self.last_stand_militia_mod <= 0.0 {
            self.last_stand_militia_mod = 1.0;
        }
        self
    }
}

/// Lane travel. The [`Default`] is free travel with interception off.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Movement {
    /// Energy charged per tick of lane travel.
    #[serde(default)]
    pub energy_cost_per_lane_tick: f64,
    /// Master switch for mid-transit interception.
    #[serde(default)]
    pub interception_enabled: bool,
}

canonical_record!(Movement as "Movement" {
    energy_cost_per_lane_tick => "energyCostPerLaneTick",
    interception_enabled => "interceptionEnabled",
});

impl Movement {
    /// Builds the group.
    #[must_use]
    pub const fn new(energy_cost_per_lane_tick: f64, interception_enabled: bool) -> Self {
        Self {
            energy_cost_per_lane_tick,
            interception_enabled,
        }
    }
}

/// The tech tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tech {
    /// Tech resource needed to research each node, by tech id.
    pub costs: BTreeMap<String, f64>,
    /// Ticks each node takes once research begins.
    pub times: BTreeMap<String, i32>,
    /// Production multiplier an unlocked node applies.
    pub multipliers: BTreeMap<String, f64>,
    /// DAG edges: tech id -> the tech ids that must be unlocked first.
    #[serde(default, deserialize_with = "null_as_default")]
    pub prereqs: BTreeMap<String, Vec<String>>,
    /// What each node gates: tech id -> building keys / ship specs it unlocks.
    #[serde(default, deserialize_with = "null_as_default")]
    pub unlocks: BTreeMap<String, Vec<String>>,
}

canonical_record!(Tech as "Tech" {
    costs => "costs",
    times => "times",
    multipliers => "multipliers",
    prereqs => "prereqs",
    unlocks => "unlocks",
});

impl Tech {
    /// Builds the group.
    #[must_use]
    pub fn new(
        costs: BTreeMap<String, f64>,
        times: BTreeMap<String, i32>,
        multipliers: BTreeMap<String, f64>,
        prereqs: BTreeMap<String, Vec<String>>,
        unlocks: BTreeMap<String, Vec<String>>,
    ) -> Self {
        Self {
            costs,
            times,
            multipliers,
            prereqs,
            unlocks,
        }
    }
}

/// Reputation coefficients.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reputation {
    /// Gained for honouring a treaty to its expiry.
    #[serde(default)]
    pub gain_honour_treaty: f64,
    /// Lost for breaking a treaty (x enforcement weight x remaining ticks).
    #[serde(default)]
    pub penalty_break_treaty: f64,
    /// Lost for declaring a new, unprovoked war.
    #[serde(default)]
    pub penalty_unprovoked_war: f64,
    /// Lost when an espionage operation is detected.
    #[serde(default)]
    pub espionage_detected_penalty: f64,
    /// Cap on the remaining duration, in ticks, that scales the `BreakTreaty`
    /// penalty (`>= 0`; 0 = uncapped, so an open-ended treaty is priced by
    /// its effectively infinite remainder).
    #[serde(default)]
    pub break_penalty_max_ticks: i32,
}

canonical_record!(Reputation as "Reputation" {
    gain_honour_treaty => "gainHonourTreaty",
    penalty_break_treaty => "penaltyBreakTreaty",
    penalty_unprovoked_war => "penaltyUnprovokedWar",
    espionage_detected_penalty => "espionageDetectedPenalty",
    break_penalty_max_ticks => "breakPenaltyMaxTicks",
});

impl Reputation {
    /// Builds the group.
    #[must_use]
    pub const fn new(
        gain_honour_treaty: f64,
        penalty_break_treaty: f64,
        penalty_unprovoked_war: f64,
        espionage_detected_penalty: f64,
    ) -> Self {
        Self {
            gain_honour_treaty,
            penalty_break_treaty,
            penalty_unprovoked_war,
            espionage_detected_penalty,
            break_penalty_max_ticks: 0,
        }
    }
}

/// Diplomacy: reputation and per-treaty-type enforcement weights.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diplomacy {
    /// Reputation coefficients.
    pub reputation: Reputation,
    /// Enforcement weight per `TreatyType::config_key()`.
    pub treaty_enforcement: BTreeMap<String, f64>,
}

canonical_record!(Diplomacy as "Diplomacy" {
    reputation => "reputation",
    treaty_enforcement => "treatyEnforcement",
});

impl Diplomacy {
    /// Builds the group.
    #[must_use]
    pub fn new(reputation: Reputation, treaty_enforcement: BTreeMap<String, f64>) -> Self {
        Self {
            reputation,
            treaty_enforcement,
        }
    }
}

java_enum! {
    /// The victory condition a profile activates.
    pub enum VictoryKind as "VictoryKind" {
        /// Own a share of all active systems.
        Domination => "DOMINATION",
        /// Reach an Influence target or stay top for a number of ticks.
        Economic => "ECONOMIC",
        /// An alliance holds a majority.
        Diplomatic => "DIPLOMATIC",
        /// Highest score when the tick limit is reached.
        Survival => "SURVIVAL",
        /// Complete and hold a multi-stage wonder.
        Wonder => "WONDER",
        /// Reach the configured Kardashev tier.
        Ascension => "ASCENSION",
    }
}

/// Domination: fraction of systems required.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Domination {
    /// Share of all active systems to own, in `(0, 1]`.
    #[serde(default)]
    pub system_pct: f64,
    /// Consecutive ticks the share must be held before the win (`>= 0`;
    /// 0 = wins on the first qualifying tick).
    #[serde(default)]
    pub hold_ticks: i32,
    /// How much the required share falls for every faction beyond two that
    /// started the match, in `[0, 1)` (0: the same share at every table
    /// size). See [`Domination::share_for`].
    #[serde(default)]
    pub seat_discount: f64,
    /// The share the seat discount never goes below, in `[0, 1]` (0: no
    /// floor other than the discount itself).
    #[serde(default)]
    pub min_system_pct: f64,
}
canonical_record!(Domination as "Domination" {
    system_pct => "systemPct",
    hold_ticks => "holdTicks",
    seat_discount => "seatDiscount",
    min_system_pct => "minSystemPct",
});

impl Domination {
    /// The share of the active systems a bloc must own in a match that began
    /// with `factions` factions: `systemPct - seatDiscount x (factions - 2)`,
    /// never below `minSystemPct` and never above `systemPct`. A crowded
    /// galaxy is dominated with a smaller share than a duel.
    #[must_use]
    pub fn share_for(&self, factions: usize) -> f64 {
        let extra = u32::try_from(factions.saturating_sub(2)).unwrap_or(u32::MAX);
        let discounted = self.system_pct - self.seat_discount * f64::from(extra);
        discounted.max(self.min_system_pct).min(self.system_pct)
    }
}

/// Economic: Influence target, or top of the table for a streak.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Economic {
    /// Influence to accumulate (`> 0`).
    #[serde(default)]
    pub influence_target: f64,
    /// Alternatively: ticks to stay top (`> 0`).
    #[serde(default)]
    pub or_top_for_ticks: i32,
    /// The "top Influence for N ticks" streak only counts while the leader
    /// holds at least this share of `influence_target` (`[0, 1]`).
    #[serde(default = "Economic::default_or_top_min_share")]
    pub or_top_min_share: f64,
}

impl Economic {
    const fn default_or_top_min_share() -> f64 {
        0.5
    }
}

canonical_record!(Economic as "Economic" {
    influence_target => "influenceTarget",
    or_top_for_ticks => "orTopForTicks",
    or_top_min_share => "orTopMinShare",
});

/// Diplomatic: alliance majority required.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Diplomatic {
    /// Share of factions the alliance must hold, in `(0, 1]`.
    #[serde(default)]
    pub alliance_majority_pct: f64,
    /// Consecutive ticks the alliance majority must be held (`>= 0`).
    #[serde(default)]
    pub hold_ticks: i32,
}
canonical_record!(Diplomatic as "Diplomatic" {
    alliance_majority_pct => "allianceMajorityPct",
    hold_ticks => "holdTicks",
});

/// Survival: the match ends at the tick limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Survival {
    /// Tick at which the highest score wins (`> 0`).
    #[serde(default)]
    pub tick_limit: i32,
}
canonical_record!(Survival as "Survival" { tick_limit => "tickLimit" });

/// Wonder: stages to build and ticks to hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Wonder {
    /// Number of stages (`> 0`).
    #[serde(default)]
    pub stages: i32,
    /// Ticks the completed wonder must be held (`> 0`).
    #[serde(default)]
    pub hold_ticks: i32,
}
canonical_record!(Wonder as "Wonder" { stages => "stages", hold_ticks => "holdTicks" });

/// Weights of the ranking score's components.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScoreWeights {
    /// Owned systems.
    #[serde(default)]
    pub systems: f64,
    /// Accrued Influence.
    #[serde(default)]
    pub influence: f64,
    /// Economy (stockpiles).
    #[serde(default)]
    pub economy: f64,
    /// Unlocked tech.
    #[serde(default)]
    pub tech: f64,
    /// Reputation.
    #[serde(default)]
    pub reputation: f64,
    /// Military strength.
    #[serde(default)]
    pub military: f64,
    /// Network centrality.
    #[serde(default)]
    pub centrality: f64,
}
canonical_record!(ScoreWeights as "ScoreWeights" {
    systems => "systems",
    influence => "influence",
    economy => "economy",
    tech => "tech",
    reputation => "reputation",
    military => "military",
    centrality => "centrality",
});

/// Victory conditions.
///
/// `active` selects the single primary condition; `condition_enabled` is its
/// master switch and `elimination_enabled` the switch for capital-loss
/// elimination. `hard_tick_limit` (`0` = disabled) guarantees a match always
/// ends: a match still running at that tick is concluded on score.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Victory {
    /// The primary condition (defaults to `SURVIVAL`).
    pub active: VictoryKind,
    /// Whether the primary condition is evaluated.
    pub condition_enabled: bool,
    /// Whether losing the capital eliminates a faction.
    pub elimination_enabled: bool,
    /// Domination parameters.
    pub domination: Domination,
    /// Economic parameters.
    pub economic: Economic,
    /// Diplomatic parameters.
    pub diplomatic: Diplomatic,
    /// Survival parameters.
    pub survival: Survival,
    /// Wonder parameters.
    pub wonder: Wonder,
    /// Ranking-score weights.
    pub score_weights: ScoreWeights,
    /// Hard timeout tick (`>= 0`; `0` disables it).
    pub hard_tick_limit: i32,
    /// A second condition that also wins the match, evaluated after the
    /// primary one with its own hold (`None`: only the primary).
    pub alternate: Option<VictoryKind>,
}

canonical_record!(Victory as "Victory" {
    active => "active",
    condition_enabled => "conditionEnabled",
    elimination_enabled => "eliminationEnabled",
    domination => "domination",
    economic => "economic",
    diplomatic => "diplomatic",
    survival => "survival",
    wonder => "wonder",
    score_weights => "scoreWeights",
    hard_tick_limit => "hardTickLimit",
    alternate => "alternate",
});

impl Victory {
    /// The pre-victory-engine shape: `SURVIVAL` selected, both switches off, no
    /// hard limit — only the per-condition parameters are supplied.
    #[must_use]
    pub const fn parameters_only(
        domination: Domination,
        economic: Economic,
        diplomatic: Diplomatic,
        survival: Survival,
        wonder: Wonder,
        score_weights: ScoreWeights,
    ) -> Self {
        Self {
            active: VictoryKind::Survival,
            condition_enabled: false,
            elimination_enabled: false,
            domination,
            economic,
            diplomatic,
            survival,
            wonder,
            score_weights,
            hard_tick_limit: 0,
            alternate: None,
        }
    }
}

/// Real-time pacing. Orchestration-only wall-clock values: changing them can
/// never change resolved state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tick {
    /// Milliseconds between ticks (`> 0`).
    #[serde(default)]
    pub interval_ms: i64,
    /// Negotiation rounds per tick (`> 0`).
    #[serde(default)]
    pub negotiation_rounds: i32,
    /// Per-phase agent deadline in milliseconds (`> 0`).
    #[serde(default)]
    pub phase_timeout_ms: i64,
}

canonical_record!(Tick as "Tick" {
    interval_ms => "intervalMs",
    negotiation_rounds => "negotiationRounds",
    phase_timeout_ms => "phaseTimeoutMs",
});

impl Tick {
    /// Builds the group.
    #[must_use]
    pub const fn new(interval_ms: i64, negotiation_rounds: i32, phase_timeout_ms: i64) -> Self {
        Self {
            interval_ms,
            negotiation_rounds,
            phase_timeout_ms,
        }
    }
}

/// Fair home placement: where each faction's cradle system may sit.
///
/// Homes are at least `min_separation_hops` lanes apart; each home's
/// neighbourhood (radius `neighbourhood_hops`) must be within
/// `quality_tolerance_fraction` of the others in quality; a home must carry
/// `home_biome` and meet the starting-economy floor (`min_home_planet_count`
/// planets, a cradle yielding at least `min_home_biome_yield`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HomePlacement {
    /// Homes to place, one per faction (`>= 1`).
    #[serde(default)]
    pub faction_count: i32,
    /// Minimum lane hops between any two homes (`>= 1`).
    #[serde(default)]
    pub min_separation_hops: i32,
    /// Hop radius of a home's local neighbourhood (`>= 0`).
    #[serde(default)]
    pub neighbourhood_hops: i32,
    /// Maximum relative spread of neighbourhood quality, in `[0, 1]`.
    #[serde(default)]
    pub quality_tolerance_fraction: f64,
    /// Biome key a home system must carry.
    #[serde(default)]
    pub home_biome: String,
    /// Minimum planets in a home system (`>= 1`).
    #[serde(default)]
    pub min_home_planet_count: i32,
    /// Minimum cradle-biome yield (`>= 0`).
    #[serde(default)]
    pub min_home_biome_yield: f64,
}

canonical_record!(HomePlacement as "HomePlacement" {
    faction_count => "factionCount",
    min_separation_hops => "minSeparationHops",
    neighbourhood_hops => "neighbourhoodHops",
    quality_tolerance_fraction => "qualityToleranceFraction",
    home_biome => "homeBiome",
    min_home_planet_count => "minHomePlanetCount",
    min_home_biome_yield => "minHomeBiomeYield",
});

impl HomePlacement {
    /// Floors the planet count at 1 and the yield floor at 0.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.min_home_planet_count = self.min_home_planet_count.max(1);
        self.min_home_biome_yield = non_negative(self.min_home_biome_yield);
        self
    }
}

impl Default for HomePlacement {
    fn default() -> Self {
        Self {
            faction_count: 1,
            min_separation_hops: 1,
            neighbourhood_hops: 1,
            quality_tolerance_fraction: 0.5,
            home_biome: "oceanic".to_owned(),
            min_home_planet_count: 1,
            min_home_biome_yield: 0.0,
        }
    }
}

/// Espionage odds, costs and effects, keyed by
/// `EspionageOperation::config_key()`.
///
/// A target that has unlocked `counter_intel_tech` subtracts
/// `counter_intel_success_penalty` from the op's success odds and adds
/// `counter_intel_detection_bonus` to its detection odds. The [`Default`] is
/// inert (every op fails silently and costs nothing).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Espionage {
    /// Base success probability per operation.
    #[serde(default, deserialize_with = "null_as_default")]
    pub success_base: BTreeMap<String, f64>,
    /// Base detection probability per operation (success or not).
    #[serde(default, deserialize_with = "null_as_default")]
    pub detection_base: BTreeMap<String, f64>,
    /// Resources escrowed when the operation is launched.
    #[serde(default, deserialize_with = "null_as_default")]
    pub cost: BTreeMap<String, ResourceBundle>,
    /// Tech id that grants the target counter-intelligence.
    #[serde(default)]
    pub counter_intel_tech: String,
    /// Subtracted from success odds against a counter-intel target (`>= 0`).
    #[serde(default)]
    pub counter_intel_success_penalty: f64,
    /// Added to detection odds against a counter-intel target (`>= 0`).
    #[serde(default)]
    pub counter_intel_detection_bonus: f64,
    /// Fraction of the target's stockpile a successful steal takes.
    #[serde(default)]
    pub steal_resource_fraction: f64,
    /// Population removed by a successful incite-unrest (`>= 0`).
    #[serde(default)]
    pub unrest_population_loss: i64,
    /// Loyalty removed by a successful incite-unrest (`>= 0`).
    #[serde(default)]
    pub unrest_loyalty_loss: f64,
    /// Ticks after which a sabotaged (idle) building is back in service
    /// (`>= 0`; 0 = it stays idle for good).
    #[serde(default)]
    pub sabotage_repair_ticks: i32,
}

canonical_record!(Espionage as "Espionage" {
    success_base => "successBase",
    detection_base => "detectionBase",
    cost => "cost",
    counter_intel_tech => "counterIntelTech",
    counter_intel_success_penalty => "counterIntelSuccessPenalty",
    counter_intel_detection_bonus => "counterIntelDetectionBonus",
    steal_resource_fraction => "stealResourceFraction",
    unrest_population_loss => "unrestPopulationLoss",
    unrest_loyalty_loss => "unrestLoyaltyLoss",
    sabotage_repair_ticks => "sabotageRepairTicks",
});

impl Espionage {
    /// Floors the counter-intel adjustments and unrest magnitudes at 0.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.counter_intel_success_penalty = non_negative(self.counter_intel_success_penalty);
        self.counter_intel_detection_bonus = non_negative(self.counter_intel_detection_bonus);
        self.unrest_population_loss = self.unrest_population_loss.max(0);
        self.unrest_loyalty_loss = non_negative(self.unrest_loyalty_loss);
        self
    }
}

/// Influence accrual per tick and its decay. The [`Default`] is inert.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Influence {
    /// Flat Influence per owned capital system (`>= 0`).
    #[serde(default)]
    pub per_capital_system: f64,
    /// Flat Influence per active monument (`>= 0`).
    #[serde(default)]
    pub per_monument: f64,
    /// Influence per unit of route throughput (`>= 0`).
    #[serde(default)]
    pub per_trade_volume: f64,
    /// Flat Influence per active treaty the faction is party to (`>= 0`).
    #[serde(default)]
    pub per_active_treaty: f64,
    /// Fraction of accrued Influence lost per tick, in `[0, 1]`.
    #[serde(default)]
    pub decay_rate: f64,
}

canonical_record!(Influence as "Influence" {
    per_capital_system => "perCapitalSystem",
    per_monument => "perMonument",
    per_trade_volume => "perTradeVolume",
    per_active_treaty => "perActiveTreaty",
    decay_rate => "decayRate",
});

impl Influence {
    /// Builds the group, clamped (see [`Self::normalized`]).
    #[must_use]
    pub fn new(
        per_capital_system: f64,
        per_monument: f64,
        per_trade_volume: f64,
        per_active_treaty: f64,
        decay_rate: f64,
    ) -> Self {
        Self {
            per_capital_system,
            per_monument,
            per_trade_volume,
            per_active_treaty,
            decay_rate,
        }
        .normalized()
    }

    /// Floors the accrual rates at 0 and clamps the decay rate into `[0, 1]`.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.per_capital_system = non_negative(self.per_capital_system);
        self.per_monument = non_negative(self.per_monument);
        self.per_trade_volume = non_negative(self.per_trade_volume);
        self.per_active_treaty = non_negative(self.per_active_treaty);
        self.decay_rate = clamp_unit(self.decay_rate);
        self
    }
}

/// Cross-match progression: which galaxy tier the profile configures and how a
/// Sovereign earns a seat in it.
///
/// `size_class` is `"SMALL"` (the open funnel) or `"LARGE"` (the gated
/// persistent campaign). A seat in a gated galaxy needs a final score of at
/// least `seat_threshold_score` (or a win, if `win_grants_seat`). Only
/// reputation carries over, weighted by `reputation_carry_weight`; every
/// entrant starts from the same `starter_stockpile`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Progression {
    /// Galaxy tier, upper-case (`"SMALL"` when blank).
    #[serde(default)]
    pub size_class: String,
    /// Minimum final score to earn a seat (`>= 0`).
    #[serde(default)]
    pub seat_threshold_score: f64,
    /// Whether winning a small match grants a seat outright.
    #[serde(default)]
    pub win_grants_seat: bool,
    /// Fraction of reputation carried into the next galaxy, in `[0, 1]`.
    #[serde(default)]
    pub reputation_carry_weight: f64,
    /// Loadout every entering faction starts with.
    #[serde(default, deserialize_with = "null_as_default")]
    pub starter_stockpile: ResourceBundle,
}

canonical_record!(Progression as "Progression" {
    size_class => "sizeClass",
    seat_threshold_score => "seatThresholdScore",
    win_grants_seat => "winGrantsSeat",
    reputation_carry_weight => "reputationCarryWeight",
    starter_stockpile => "starterStockpile",
});

impl Progression {
    /// Builds the group, normalised (see [`Self::normalized`]).
    #[must_use]
    pub fn new(
        size_class: impl Into<String>,
        seat_threshold_score: f64,
        win_grants_seat: bool,
        reputation_carry_weight: f64,
        starter_stockpile: ResourceBundle,
    ) -> Self {
        Self {
            size_class: size_class.into(),
            seat_threshold_score,
            win_grants_seat,
            reputation_carry_weight,
            starter_stockpile,
        }
        .normalized()
    }

    /// Trims and upper-cases the tier (blank -> `"SMALL"`), floors the threshold
    /// at 0 and clamps the carry weight into `[0, 1]`.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.size_class = if is_blank(&self.size_class) {
            "SMALL".to_owned()
        } else {
            java_trim(&self.size_class).to_uppercase()
        };
        self.seat_threshold_score = non_negative(self.seat_threshold_score);
        self.reputation_carry_weight = clamp_unit(self.reputation_carry_weight);
        self
    }
}

impl Default for Progression {
    fn default() -> Self {
        Self::new("SMALL", 0.0, false, 0.0, ResourceBundle::ZERO)
    }
}

/// Season aggregation: how per-match results fold into a season standing.
///
/// `aggregate = matchScoreWeight x summed scores + winBonus x wins +
/// participationBonus x matches`; a Sovereign needs `min_matches_for_seat`
/// concluded matches to qualify. The [`Default`] is the plain score sum.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Season {
    /// Weight on the summed match scores (`>= 0`).
    #[serde(default)]
    pub match_score_weight: f64,
    /// Flat bonus per match won (`>= 0`).
    #[serde(default)]
    pub win_bonus: f64,
    /// Flat bonus per concluded match (`>= 0`).
    #[serde(default)]
    pub participation_bonus: f64,
    /// Concluded matches needed to qualify for a seat (`>= 1`).
    #[serde(default)]
    pub min_matches_for_seat: i32,
}

canonical_record!(Season as "Season" {
    match_score_weight => "matchScoreWeight",
    win_bonus => "winBonus",
    participation_bonus => "participationBonus",
    min_matches_for_seat => "minMatchesForSeat",
});

impl Season {
    /// Builds the group, clamped (see [`Self::normalized`]).
    #[must_use]
    pub fn new(
        match_score_weight: f64,
        win_bonus: f64,
        participation_bonus: f64,
        min_matches_for_seat: i32,
    ) -> Self {
        Self {
            match_score_weight,
            win_bonus,
            participation_bonus,
            min_matches_for_seat,
        }
        .normalized()
    }

    /// Floors the weights at 0 and the match minimum at 1.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.match_score_weight = non_negative(self.match_score_weight);
        self.win_bonus = non_negative(self.win_bonus);
        self.participation_bonus = non_negative(self.participation_bonus);
        self.min_matches_for_seat = self.min_matches_for_seat.max(1);
        self
    }
}

impl Default for Season {
    fn default() -> Self {
        Self::new(1.0, 0.0, 0.0, 1)
    }
}
