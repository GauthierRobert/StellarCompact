//! Parsing, validation and the embedded profiles.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::action::EspionageOperation;
use crate::compat::{is_blank, java_trim};
use crate::state::{Biome, BuildingType, FleetStance, TreatyType};

use super::{
    BalanceProfile, Colonisation, Combat, Construction, Diplomacy, Diplomatic, Domination,
    Economic, Espionage, HomePlacement, Influence, Kardashev, Market, MatchBootstrap, Movement,
    Population, Production, Progression, Reputation, Resources, Routes, ScoreWeights, Season,
    Shipyard, Survival, Tech, Tick, Trade, Victory, VictoryKind, War, Wonder,
};

/// The shipped `small-default` profile (seconds-scale ticks, open-entry funnel).
pub const SMALL_DEFAULT_JSON: &str = include_str!("../../balance/small-default.json");

/// The shipped `large-persistent` profile (minutes-scale ticks, gated campaign).
pub const LARGE_PERSISTENT_JSON: &str = include_str!("../../balance/large-persistent.json");

/// A balance profile could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BalanceError {
    /// The JSON text was empty or whitespace.
    #[error("balance profile JSON is null/blank")]
    Blank,
    /// The JSON was malformed, had an unknown key or a missing required field.
    #[error("balance profile JSON is invalid: {0}")]
    Parse(String),
    /// The profile parsed but a group is missing or a value is out of range.
    #[error("{0}")]
    Invalid(String),
    /// No embedded profile has this name.
    #[error("unknown embedded balance profile '{0}'")]
    UnknownProfile(String),
}

type Checked<T = ()> = Result<T, BalanceError>;

fn require(ok: bool, message: impl FnOnce() -> String) -> Checked {
    if ok {
        Ok(())
    } else {
        Err(BalanceError::Invalid(message()))
    }
}

fn check(ok: bool, message: &'static str) -> Checked {
    require(ok, || message.to_owned())
}

fn req<T>(value: Option<T>, what: &str) -> Checked<T> {
    value.ok_or_else(|| BalanceError::Invalid(format!("missing required group: {what}")))
}

fn prob(x: f64) -> bool {
    (0.0..=1.0).contains(&x)
}

fn pct(x: f64) -> bool {
    x > 0.0 && x <= 1.0
}

/// True iff `name` is one of the four tradeable physical resources (Influence is
/// never market-traded).
fn is_physical_resource(name: &str) -> bool {
    let upper = java_trim(name).to_uppercase();
    matches!(upper.as_str(), "ENERGY" | "MINERALS" | "FOOD" | "TECH")
}

// ---- wire shapes: groups whose presence is checked by validation, not parsing ----

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawProfile {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: i32,
    #[serde(default)]
    resources: Option<Resources>,
    #[serde(default)]
    population: Option<Population>,
    #[serde(default)]
    market: Option<Market>,
    #[serde(default)]
    construction: Option<Construction>,
    #[serde(default)]
    combat: Option<Combat>,
    #[serde(default)]
    movement: Option<Movement>,
    #[serde(default)]
    tech: Option<Tech>,
    #[serde(default)]
    diplomacy: Option<RawDiplomacy>,
    #[serde(default)]
    victory: Option<RawVictory>,
    #[serde(default)]
    tick: Option<Tick>,
    #[serde(default)]
    home_placement: Option<HomePlacement>,
    #[serde(default)]
    espionage: Option<Espionage>,
    #[serde(default)]
    influence: Option<Influence>,
    #[serde(default)]
    progression: Option<Progression>,
    #[serde(default)]
    season: Option<Season>,
    #[serde(default)]
    production: Option<Production>,
    #[serde(default)]
    kardashev: Option<Kardashev>,
    #[serde(default)]
    shipyard: Option<Shipyard>,
    #[serde(default)]
    trade: Option<Trade>,
    #[serde(default)]
    routes: Option<Routes>,
    #[serde(default)]
    colonisation: Option<Colonisation>,
    #[serde(default)]
    war: Option<War>,
    #[serde(default)]
    bootstrap: Option<MatchBootstrap>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawDiplomacy {
    #[serde(default)]
    reputation: Option<Reputation>,
    treaty_enforcement: BTreeMap<String, f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawVictory {
    #[serde(default)]
    active: Option<VictoryKind>,
    #[serde(default)]
    condition_enabled: bool,
    #[serde(default)]
    elimination_enabled: bool,
    #[serde(default)]
    domination: Option<Domination>,
    #[serde(default)]
    economic: Option<Economic>,
    #[serde(default)]
    diplomatic: Option<Diplomatic>,
    #[serde(default)]
    survival: Option<Survival>,
    #[serde(default)]
    wonder: Option<Wonder>,
    #[serde(default)]
    score_weights: Option<ScoreWeights>,
    #[serde(default)]
    hard_tick_limit: i32,
    #[serde(default)]
    alternate: Option<VictoryKind>,
}

// ---- per-group range checks, shared by loading and `BalanceProfile::validate` ----

fn check_identity(name: &str, version: i32) -> Checked {
    check(!is_blank(name), "name must be non-blank")?;
    check(version > 0, "version must be positive")
}

fn check_resources(r: &Resources) -> Checked {
    check(
        !r.biome_yields.is_empty(),
        "resources.biomeYields must be non-empty",
    )?;
    check(!r.upkeep.is_empty(), "resources.upkeep must be non-empty")?;
    check(
        r.deficit_attrition_rate > 0.0 && r.deficit_attrition_rate <= 1.0,
        "resources.deficitAttritionRate must be in (0,1]",
    )
}

fn check_population(p: &Population) -> Checked {
    check(
        p.growth_per_food_surplus > 0.0,
        "population.growthPerFoodSurplus must be > 0",
    )?;
    check(
        p.decline_per_food_deficit >= 0.0,
        "population.declinePerFoodDeficit must be >= 0",
    )?;
    check(
        p.production_per_pop >= 0.0,
        "population.productionPerPop must be >= 0",
    )?;
    check(p.base_cap >= 0, "population.baseCap must be >= 0")?;
    check(
        !p.cap_by_building.is_empty(),
        "population.capByBuilding must be non-empty",
    )
}

fn check_production(p: &Production) -> Checked {
    check(
        p.mine_soft_cap_per_planet >= 0,
        "production.mineSoftCapPerPlanet must be >= 0",
    )?;
    check(
        prob(p.mine_taper_factor),
        "production.mineTaperFactor must be in [0,1]",
    )?;
    check(
        prob(p.energy_brownout_factor),
        "production.energyBrownoutFactor must be in [0,1]",
    )
}

fn check_market(m: &Market) -> Checked {
    check(!is_blank(&m.match_policy), "market.matchPolicy must be set")?;
    check(
        m.route_influence_per_volume > 0.0,
        "market.routeInfluencePerVolume must be > 0",
    )?;
    check(!is_blank(&m.currency), "market.currency must be set")?;
    require(is_physical_resource(&m.currency), || {
        format!(
            "market.currency must be a physical resource (ENERGY|MINERALS|FOOD|TECH), was '{}'",
            m.currency
        )
    })
}

fn check_construction(c: &Construction) -> Checked {
    check(
        !c.build_times.is_empty(),
        "construction.buildTimes must be non-empty",
    )?;
    check(!c.costs.is_empty(), "construction.costs must be non-empty")?;
    c.build_times.iter().try_for_each(|(key, ticks)| {
        require(*ticks > 0, || {
            format!("construction.buildTimes.{key} must be > 0")
        })
    })
}

fn check_combat(c: &Combat) -> Checked {
    check(
        !c.tier_multipliers.is_empty(),
        "combat.tierMultipliers must be non-empty",
    )?;
    let &[lo, hi] = c.variance_band.as_slice() else {
        return Err(BalanceError::Invalid(
            "combat.varianceBand must be [lo, hi]".to_owned(),
        ));
    };
    check(
        lo >= 0.0 && lo < hi && hi <= 1.0,
        "combat.varianceBand must satisfy 0 <= lo < hi <= 1",
    )?;
    check(
        c.defense_platform_bonus >= 1.0,
        "combat.defensePlatformBonus must be >= 1",
    )?;
    check(
        prob(c.occupation_loyalty_penalty),
        "combat.occupationLoyaltyPenalty must be in [0,1]",
    )?;
    check(
        c.war_exhaustion_per_loss > 0.0,
        "combat.warExhaustionPerLoss must be > 0",
    )
}

fn check_tech(t: &Tech) -> Checked {
    check(!t.costs.is_empty(), "tech.costs must be non-empty")?;
    check(!t.times.is_empty(), "tech.times must be non-empty")?;
    check(
        !t.multipliers.is_empty(),
        "tech.multipliers must be non-empty",
    )?;
    t.times.iter().try_for_each(|(key, ticks)| {
        require(*ticks > 0, || format!("tech.times.{key} must be > 0"))
    })
}

fn check_reputation(r: &Reputation) -> Checked {
    check(
        r.gain_honour_treaty > 0.0,
        "diplomacy.reputation.gainHonourTreaty must be > 0",
    )?;
    check(
        r.penalty_break_treaty > 0.0,
        "diplomacy.reputation.penaltyBreakTreaty must be > 0",
    )?;
    check(
        r.penalty_unprovoked_war > 0.0,
        "diplomacy.reputation.penaltyUnprovokedWar must be > 0",
    )?;
    check(
        r.espionage_detected_penalty > 0.0,
        "diplomacy.reputation.espionageDetectedPenalty must be > 0",
    )
}

fn check_treaty_enforcement(weights: &BTreeMap<String, f64>) -> Checked {
    check(
        !weights.is_empty(),
        "diplomacy.treatyEnforcement must be non-empty",
    )
}

fn check_domination(d: Domination) -> Checked {
    check(
        pct(d.system_pct),
        "victory.domination.systemPct must be in (0,1]",
    )?;
    check(
        d.hold_ticks >= 0,
        "victory.domination.holdTicks must be >= 0",
    )?;
    check(
        d.seat_discount >= 0.0 && d.seat_discount < 1.0,
        "victory.domination.seatDiscount must be in [0,1)",
    )?;
    check(
        prob(d.min_system_pct) && d.min_system_pct <= d.system_pct,
        "victory.domination.minSystemPct must be in [0,1] and at most systemPct",
    )
}

/// The range rules of the groups added after the Java-parity port.
fn check_mechanics(
    shipyard: &Shipyard,
    trade: &Trade,
    routes: &Routes,
    colonisation: &Colonisation,
    war: &War,
    bootstrap: &MatchBootstrap,
) -> Checked {
    let problems = [
        shipyard.problem(),
        trade.problem(),
        routes.problem(),
        colonisation.problem(),
        war.problem(),
        bootstrap.problem(),
    ];
    match problems.into_iter().flatten().next() {
        Some(problem) => Err(BalanceError::Invalid(problem)),
        None => Ok(()),
    }
}

/// The range rules of the numbers added to the pre-existing groups.
fn check_additions(
    construction: &Construction,
    combat: &Combat,
    reputation: &Reputation,
    espionage: &Espionage,
) -> Checked {
    let c = construction.terraform_step_cost;
    check(
        [c.energy, c.minerals, c.food, c.tech, c.influence]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0),
        "construction.terraformStepCost must be finite amounts >= 0",
    )?;
    check(
        combat.capture_min_attack_power.is_finite() && combat.capture_min_attack_power >= 0.0,
        "combat.captureMinAttackPower must be finite and >= 0",
    )?;
    check(
        combat.militia_defense_per_pop.is_finite() && combat.militia_defense_per_pop >= 0.0,
        "combat.militiaDefensePerPop must be finite and >= 0",
    )?;
    check(
        combat.last_stand_militia_mod.is_finite() && combat.last_stand_militia_mod >= 1.0,
        "combat.lastStandMilitiaMod must be finite and >= 1",
    )?;
    check(
        reputation.break_penalty_max_ticks >= 0,
        "diplomacy.reputation.breakPenaltyMaxTicks must be >= 0",
    )?;
    check(
        espionage.sabotage_repair_ticks >= 0,
        "espionage.sabotageRepairTicks must be >= 0",
    )
}

fn check_economic(e: Economic) -> Checked {
    check(
        e.influence_target > 0.0,
        "victory.economic.influenceTarget must be > 0",
    )?;
    check(
        e.or_top_for_ticks > 0,
        "victory.economic.orTopForTicks must be > 0",
    )?;
    check(
        prob(e.or_top_min_share),
        "victory.economic.orTopMinShare must be in [0,1]",
    )
}

fn check_diplomatic(d: Diplomatic) -> Checked {
    check(
        pct(d.alliance_majority_pct),
        "victory.diplomatic.allianceMajorityPct must be in (0,1]",
    )?;
    check(
        d.hold_ticks >= 0,
        "victory.diplomatic.holdTicks must be >= 0",
    )
}

fn check_survival(s: Survival) -> Checked {
    check(s.tick_limit > 0, "victory.survival.tickLimit must be > 0")
}

fn check_wonder(w: Wonder) -> Checked {
    check(w.stages > 0, "victory.wonder.stages must be > 0")?;
    check(w.hold_ticks > 0, "victory.wonder.holdTicks must be > 0")
}

fn check_hard_tick_limit(limit: i32) -> Checked {
    check(
        limit >= 0,
        "victory.hardTickLimit must be >= 0 (0 disables it)",
    )
}

fn check_tick(t: Tick) -> Checked {
    check(t.interval_ms > 0, "tick.intervalMs must be > 0")?;
    check(
        t.negotiation_rounds > 0,
        "tick.negotiationRounds must be > 0",
    )?;
    check(t.phase_timeout_ms > 0, "tick.phaseTimeoutMs must be > 0")
}

fn check_espionage(e: &Espionage) -> Checked {
    e.success_base.iter().try_for_each(|(key, odds)| {
        require(prob(*odds), || {
            format!("espionage.successBase.{key} must be in [0,1]")
        })
    })?;
    e.detection_base.iter().try_for_each(|(key, odds)| {
        require(prob(*odds), || {
            format!("espionage.detectionBase.{key} must be in [0,1]")
        })
    })?;
    check(
        e.counter_intel_success_penalty >= 0.0,
        "espionage.counterIntelSuccessPenalty must be >= 0",
    )?;
    check(
        e.counter_intel_detection_bonus >= 0.0,
        "espionage.counterIntelDetectionBonus must be >= 0",
    )?;
    check(
        prob(e.steal_resource_fraction),
        "espionage.stealResourceFraction must be in [0,1]",
    )?;
    check(
        e.unrest_population_loss >= 0,
        "espionage.unrestPopulationLoss must be >= 0",
    )?;
    check(
        prob(e.unrest_loyalty_loss),
        "espionage.unrestLoyaltyLoss must be in [0,1]",
    )
}

fn check_progression(p: &Progression) -> Checked {
    require(p.size_class == "SMALL" || p.size_class == "LARGE", || {
        format!(
            "progression.sizeClass must be SMALL or LARGE, was '{}'",
            p.size_class
        )
    })?;
    check(
        p.seat_threshold_score >= 0.0,
        "progression.seatThresholdScore must be >= 0",
    )?;
    check(
        prob(p.reputation_carry_weight),
        "progression.reputationCarryWeight must be in [0,1]",
    )
}

fn check_home_placement(h: &HomePlacement) -> Checked {
    check(
        h.faction_count >= 1,
        "homePlacement.factionCount must be >= 1",
    )?;
    check(
        h.min_separation_hops >= 1,
        "homePlacement.minSeparationHops must be >= 1",
    )?;
    check(
        h.neighbourhood_hops >= 0,
        "homePlacement.neighbourhoodHops must be >= 0",
    )?;
    check(
        prob(h.quality_tolerance_fraction),
        "homePlacement.qualityToleranceFraction must be in [0,1]",
    )?;
    check(
        !is_blank(&h.home_biome),
        "homePlacement.homeBiome must be set",
    )?;
    check(
        h.min_home_planet_count >= 1,
        "homePlacement.minHomePlanetCount must be >= 1",
    )?;
    check(
        h.min_home_biome_yield >= 0.0,
        "homePlacement.minHomeBiomeYield must be >= 0",
    )
}

// ---- enum-keyed tables ----
//
// Every table whose keys name a member of a closed set (a biome, a building, a
// ship spec, a stance, a treaty type, an espionage operation, a tech of this
// profile) is checked against that set. A mistyped key used to be read as "no
// entry" — a silent zero yield, free building or ungated ship — so it is an
// error, and so is a biome with no yield row at all.

/// The canonical keys of the biomes, in declaration order.
fn biome_keys() -> Vec<&'static str> {
    Biome::ALL.iter().map(|b| b.config_key()).collect()
}

/// The canonical keys of the building types, in declaration order.
fn building_keys() -> Vec<&'static str> {
    BuildingType::ALL.iter().map(|b| b.config_key()).collect()
}

/// `construction.buildTimes` key for one rung of a terraform (not a building).
const TERRAFORMER_STEP: &str = "terraformerStep";

/// Fails on the first key of `keys` (in table order) that `known` rejects.
fn known_keys<'a>(
    table: &str,
    keys: impl IntoIterator<Item = &'a String>,
    known: impl Fn(&str) -> bool,
    expected: &str,
) -> Checked {
    keys.into_iter().try_for_each(|key| {
        require(known(key), || {
            format!("{table} has unknown key '{key}' (expected {expected})")
        })
    })
}

/// Everything [`check_tables`] reads, borrowed from wherever the groups live.
struct Tables<'a> {
    resources: &'a Resources,
    population: &'a Population,
    construction: &'a Construction,
    combat: &'a Combat,
    tech: &'a Tech,
    treaty_enforcement: &'a BTreeMap<String, f64>,
    espionage: &'a Espionage,
    kardashev: &'a Kardashev,
    home_placement: &'a HomePlacement,
    shipyard: &'a Shipyard,
    bootstrap: &'a MatchBootstrap,
}

fn check_tables(t: &Tables<'_>) -> Checked {
    let biomes = biome_keys();
    let buildings = building_keys();
    let is_biome = |k: &str| biomes.contains(&k);
    let is_building = |k: &str| buildings.contains(&k);
    // The ship specs of a profile are the tiers its combat model rates.
    let is_ship = |k: &str| t.combat.tier_multipliers.contains_key(k);
    let is_tech = |k: &str| t.tech.costs.contains_key(k);
    let is_stance = |k: &str| FleetStance::from_name(k).is_some();
    let is_treaty = |k: &str| TreatyType::ALL.iter().any(|x| x.config_key() == k);
    let is_operation = |k: &str| EspionageOperation::ALL.iter().any(|x| x.config_key() == k);

    known_keys(
        "resources.biomeYields",
        t.resources.biome_yields.keys(),
        is_biome,
        "a biome key; the gas giant is 'gasGiant'",
    )?;
    biomes.iter().try_for_each(|biome| {
        require(t.resources.biome_yields.contains_key(*biome), || {
            format!("resources.biomeYields is missing biome '{biome}'")
        })
    })?;
    known_keys(
        "resources.upkeep",
        t.resources.upkeep.keys(),
        |k| is_building(k) || is_ship(k),
        "a building key or a ship spec of combat.tierMultipliers",
    )?;
    known_keys(
        "population.capByBuilding",
        t.population.cap_by_building.keys(),
        is_building,
        "a building key",
    )?;
    known_keys(
        "construction.buildTimes",
        t.construction.build_times.keys(),
        |k| is_building(k) || k == TERRAFORMER_STEP,
        "a building key or 'terraformerStep'",
    )?;
    known_keys(
        "construction.costs",
        t.construction.costs.keys(),
        is_building,
        "a building key",
    )?;
    known_keys(
        "construction.terraformChain",
        t.construction.terraform_chain.keys(),
        is_biome,
        "a biome key",
    )?;
    t.construction
        .terraform_chain
        .iter()
        .try_for_each(|(from, to)| {
            require(is_biome(to), || {
                format!("construction.terraformChain.{from} names unknown biome '{to}'")
            })
        })?;
    for (table, keys) in [
        ("combat.shipAttack", &t.combat.ship_attack),
        ("combat.shipDefense", &t.combat.ship_defense),
    ] {
        known_keys(
            table,
            keys.keys(),
            is_ship,
            "a ship spec of combat.tierMultipliers",
        )?;
    }
    for (table, keys) in [
        ("combat.stanceAttackMod", &t.combat.stance_attack_mod),
        ("combat.stanceDefenseMod", &t.combat.stance_defense_mod),
    ] {
        known_keys(table, keys.keys(), is_stance, "a fleet stance name")?;
    }

    t.tech.costs.iter().try_for_each(|(key, cost)| {
        require(cost.is_finite() && *cost >= 0.0, || {
            format!("tech.costs.{key} must be a finite number >= 0")
        })
    })?;
    let a_tech = "a tech of tech.costs";
    known_keys("tech.times", t.tech.times.keys(), is_tech, a_tech)?;
    known_keys(
        "tech.multipliers",
        t.tech.multipliers.keys(),
        is_tech,
        a_tech,
    )?;
    known_keys("tech.prereqs", t.tech.prereqs.keys(), is_tech, a_tech)?;
    t.tech.prereqs.iter().try_for_each(|(tech, required)| {
        required.iter().try_for_each(|name| {
            require(is_tech(name), || {
                format!("tech.prereqs.{tech} names unknown tech '{name}'")
            })
        })
    })?;
    known_keys("tech.unlocks", t.tech.unlocks.keys(), is_tech, a_tech)?;
    t.tech.unlocks.iter().try_for_each(|(tech, unlocked)| {
        unlocked.iter().try_for_each(|name| {
            require(is_building(name) || is_ship(name), || {
                format!(
                    "tech.unlocks.{tech} names '{name}', which is neither a building key nor a \
                     ship spec"
                )
            })
        })
    })?;

    known_keys(
        "diplomacy.treatyEnforcement",
        t.treaty_enforcement.keys(),
        is_treaty,
        "a treaty type key",
    )?;
    known_keys(
        "espionage.successBase",
        t.espionage.success_base.keys(),
        is_operation,
        "an espionage operation key",
    )?;
    known_keys(
        "espionage.detectionBase",
        t.espionage.detection_base.keys(),
        is_operation,
        "an espionage operation key",
    )?;
    known_keys(
        "espionage.cost",
        t.espionage.cost.keys(),
        is_operation,
        "an espionage operation key",
    )?;
    let counter_intel = &t.espionage.counter_intel_tech;
    require(is_blank(counter_intel) || is_tech(counter_intel), || {
        format!("espionage.counterIntelTech names unknown tech '{counter_intel}'")
    })?;
    known_keys(
        "kardashev.wattsPerBuilding",
        t.kardashev.watts_per_building.keys(),
        is_building,
        "a building key",
    )?;
    known_keys(
        "kardashev.techWattMultipliers",
        t.kardashev.tech_watt_multipliers.keys(),
        is_tech,
        a_tech,
    )?;
    let a_ship = "a ship spec of combat.tierMultipliers";
    known_keys("shipyard.costs", t.shipyard.costs.keys(), is_ship, a_ship)?;
    known_keys(
        "shipyard.buildTimes",
        t.shipyard.build_times.keys(),
        is_ship,
        a_ship,
    )?;
    for fleet in &t.bootstrap.starter_fleets {
        known_keys("bootstrap.starterFleets", fleet.keys(), is_ship, a_ship)?;
    }
    let home_biome = &t.home_placement.home_biome;
    require(is_blank(home_biome) || is_biome(home_biome), || {
        format!("homePlacement.homeBiome names unknown biome '{home_biome}'")
    })
}

impl TryFrom<RawProfile> for BalanceProfile {
    type Error = BalanceError;

    /// Normalises and validates group by group, in the documented order, so the
    /// first problem reported is the same whichever way a profile is checked.
    fn try_from(raw: RawProfile) -> Checked<Self> {
        let name = raw.name.unwrap_or_default();
        check_identity(&name, raw.version)?;

        let resources = req(raw.resources, "resources")?;
        check_resources(&resources)?;

        let population = req(raw.population, "population")?;
        check_population(&population)?;

        let production = raw.production.unwrap_or_default().normalized();
        check_production(&production)?;

        let market = req(raw.market, "market")?.normalized();
        check_market(&market)?;

        let construction = req(raw.construction, "construction")?;
        check_construction(&construction)?;

        let combat = req(raw.combat, "combat")?.normalized();
        check_combat(&combat)?;

        let tech = req(raw.tech, "tech")?;
        check_tech(&tech)?;

        let raw_diplomacy = req(raw.diplomacy, "diplomacy")?;
        let reputation = req(raw_diplomacy.reputation, "diplomacy.reputation")?;
        check_reputation(&reputation)?;
        check_treaty_enforcement(&raw_diplomacy.treaty_enforcement)?;
        let diplomacy = Diplomacy::new(reputation, raw_diplomacy.treaty_enforcement);

        let v = req(raw.victory, "victory")?;
        let domination = req(v.domination, "victory.domination")?;
        check_domination(domination)?;
        let economic = req(v.economic, "victory.economic")?;
        check_economic(economic)?;
        let diplomatic = req(v.diplomatic, "victory.diplomatic")?;
        check_diplomatic(diplomatic)?;
        let survival = req(v.survival, "victory.survival")?;
        check_survival(survival)?;
        let wonder = req(v.wonder, "victory.wonder")?;
        check_wonder(wonder)?;
        let score_weights = req(v.score_weights, "victory.scoreWeights")?;
        check_hard_tick_limit(v.hard_tick_limit)?;
        let victory = Victory {
            active: v.active.unwrap_or(VictoryKind::Survival),
            condition_enabled: v.condition_enabled,
            elimination_enabled: v.elimination_enabled,
            domination,
            economic,
            diplomatic,
            survival,
            wonder,
            score_weights,
            hard_tick_limit: v.hard_tick_limit,
            alternate: v.alternate,
        };
        check(
            victory.alternate != Some(victory.active),
            "victory.alternate must differ from victory.active",
        )?;

        let tick = req(raw.tick, "tick")?;
        check_tick(tick)?;

        let espionage = raw.espionage.unwrap_or_default().normalized();
        check_espionage(&espionage)?;

        let progression = raw.progression.unwrap_or_default().normalized();
        check_progression(&progression)?;

        let home_placement = raw.home_placement.unwrap_or_default().normalized();
        check_home_placement(&home_placement)?;

        let kardashev = raw.kardashev.unwrap_or_default().normalized();
        let shipyard = raw.shipyard.unwrap_or_default();
        let trade = raw.trade.unwrap_or_default();
        let routes = raw.routes.unwrap_or_default();
        let colonisation = raw.colonisation.unwrap_or_default();
        let war = raw.war.unwrap_or_default();
        let bootstrap = raw.bootstrap.unwrap_or_default();
        check_additions(&construction, &combat, &diplomacy.reputation, &espionage)?;
        check_mechanics(&shipyard, &trade, &routes, &colonisation, &war, &bootstrap)?;
        // Last, so the range problems above are still the first reported.
        check_tables(&Tables {
            resources: &resources,
            population: &population,
            construction: &construction,
            combat: &combat,
            tech: &tech,
            treaty_enforcement: &diplomacy.treaty_enforcement,
            espionage: &espionage,
            kardashev: &kardashev,
            home_placement: &home_placement,
            shipyard: &shipyard,
            bootstrap: &bootstrap,
        })?;

        Ok(Self {
            name,
            version: raw.version,
            resources,
            population,
            market,
            construction,
            combat,
            movement: raw.movement.unwrap_or_default(),
            tech,
            diplomacy,
            victory,
            tick,
            home_placement,
            espionage,
            influence: raw.influence.unwrap_or_default().normalized(),
            progression,
            season: raw.season.unwrap_or_default().normalized(),
            production,
            kardashev,
            shipyard,
            trade,
            routes,
            colonisation,
            war,
            bootstrap,
        })
    }
}

impl<'de> Deserialize<'de> for BalanceProfile {
    /// Deserialising always normalises and validates (see
    /// [`BalanceProfile::from_json`] for the error-typed entry point).
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawProfile::deserialize(deserializer)?;
        Self::try_from(raw).map_err(serde::de::Error::custom)
    }
}

impl BalanceProfile {
    /// Parses and validates a profile from JSON text.
    ///
    /// # Errors
    /// * [`BalanceError::Blank`] — empty/whitespace input;
    /// * [`BalanceError::Parse`] — malformed JSON, an unknown key (a mistyped or
    ///   stale key is never silently ignored) or a missing required table;
    /// * [`BalanceError::Invalid`] — a missing group or an out-of-range value,
    ///   named in the message.
    pub fn from_json(json: &str) -> Result<Self, BalanceError> {
        if is_blank(json) {
            return Err(BalanceError::Blank);
        }
        let raw: RawProfile =
            serde_json::from_str(json).map_err(|e| BalanceError::Parse(e.to_string()))?;
        Self::try_from(raw)
    }

    /// Parses and validates a profile from raw bytes (UTF-8 JSON).
    ///
    /// The engine performs no I/O: a host that keeps profiles in files reads
    /// the file itself and hands the bytes over (the server does so in
    /// `stellar_server::profiles`).
    ///
    /// # Errors
    /// [`BalanceError::Parse`] when the bytes are not UTF-8, otherwise as
    /// [`Self::from_json`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, BalanceError> {
        let json = std::str::from_utf8(bytes)
            .map_err(|e| BalanceError::Parse(format!("the profile is not UTF-8: {e}")))?;
        Self::from_json(json)
    }

    /// Names of the profiles embedded in the crate.
    pub const EMBEDDED_NAMES: [&'static str; 2] = ["small-default", "large-persistent"];

    /// Loads an embedded profile by name.
    ///
    /// # Errors
    /// [`BalanceError::UnknownProfile`] for a name not in
    /// [`Self::EMBEDDED_NAMES`].
    pub fn embedded(name: &str) -> Result<Self, BalanceError> {
        match name {
            "small-default" => Self::from_json(SMALL_DEFAULT_JSON),
            "large-persistent" => Self::from_json(LARGE_PERSISTENT_JSON),
            other => Err(BalanceError::UnknownProfile(other.to_owned())),
        }
    }

    /// The embedded `small-default` profile.
    ///
    /// # Panics
    /// Never in a released build: the embedded JSON is validated by the crate's
    /// tests.
    #[must_use]
    pub fn small_default() -> Self {
        Self::from_json(SMALL_DEFAULT_JSON).expect("embedded small-default profile is valid")
    }

    /// The embedded `large-persistent` profile.
    ///
    /// # Panics
    /// Never in a released build: the embedded JSON is validated by the crate's
    /// tests.
    #[must_use]
    pub fn large_persistent() -> Self {
        Self::from_json(LARGE_PERSISTENT_JSON).expect("embedded large-persistent profile is valid")
    }

    /// Asserts the presence and sanity of every tunable group of a profile built
    /// in code (loading already does this).
    ///
    /// # Errors
    /// [`BalanceError::Invalid`] naming the first offending value.
    pub fn validate(&self) -> Result<(), BalanceError> {
        check_identity(&self.name, self.version)?;
        check_resources(&self.resources)?;
        check_population(&self.population)?;
        check_production(&self.production)?;
        check_market(&self.market)?;
        check_construction(&self.construction)?;
        check_combat(&self.combat)?;
        check_tech(&self.tech)?;
        check_reputation(&self.diplomacy.reputation)?;
        check_treaty_enforcement(&self.diplomacy.treaty_enforcement)?;
        check_domination(self.victory.domination)?;
        check_economic(self.victory.economic)?;
        check_diplomatic(self.victory.diplomatic)?;
        check_survival(self.victory.survival)?;
        check_wonder(self.victory.wonder)?;
        check_hard_tick_limit(self.victory.hard_tick_limit)?;
        check_tick(self.tick)?;
        check_espionage(&self.espionage)?;
        check_progression(&self.progression)?;
        check_home_placement(&self.home_placement)?;
        check_additions(
            &self.construction,
            &self.combat,
            &self.diplomacy.reputation,
            &self.espionage,
        )?;
        check_mechanics(
            &self.shipyard,
            &self.trade,
            &self.routes,
            &self.colonisation,
            &self.war,
            &self.bootstrap,
        )?;
        check(
            self.victory.alternate != Some(self.victory.active),
            "victory.alternate must differ from victory.active",
        )?;
        check_tables(&Tables {
            resources: &self.resources,
            population: &self.population,
            construction: &self.construction,
            combat: &self.combat,
            tech: &self.tech,
            treaty_enforcement: &self.diplomacy.treaty_enforcement,
            espionage: &self.espionage,
            kardashev: &self.kardashev,
            home_placement: &self.home_placement,
            shipyard: &self.shipyard,
            bootstrap: &self.bootstrap,
        })
    }
}
