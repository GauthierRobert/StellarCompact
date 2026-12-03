//! Balance profiles: the shipped profiles load, validate and hash exactly as in
//! the original JVM engine; broken profiles are refused with a message naming
//! the problem.

use stellar_engine::config::{
    BalanceError, BalanceProfile, LARGE_PERSISTENT_JSON, MatchBootstrap, Progression,
    ResourceBundle, SMALL_DEFAULT_JSON,
};
use stellar_engine::hash::sha256_hex;
use stellar_engine::testkit;

fn small() -> BalanceProfile {
    BalanceProfile::small_default()
}

fn large() -> BalanceProfile {
    BalanceProfile::large_persistent()
}

fn invalid_message(json: &str) -> String {
    match BalanceProfile::from_json(json) {
        Err(BalanceError::Invalid(message)) => message,
        other => panic!("expected an Invalid error, got {other:?}"),
    }
}

#[test]
fn both_shipped_profiles_load_and_validate() {
    for json in [SMALL_DEFAULT_JSON, LARGE_PERSISTENT_JSON] {
        let profile = BalanceProfile::from_json(json).unwrap();
        // Loading already validated; re-validating documents the contract.
        assert_eq!(profile.validate(), Ok(()));
    }
    for name in BalanceProfile::EMBEDDED_NAMES {
        assert_eq!(BalanceProfile::embedded(name).unwrap().name, name);
    }
    assert_eq!(
        BalanceProfile::embedded("nope"),
        Err(BalanceError::UnknownProfile("nope".to_owned()))
    );
}

/// Rust-golden hashes of the parsed shipped profiles: a pin against an
/// unintended change of any shipped number or of how one is read, defaulted
/// and normalised.
///
/// They were the JVM engine's hashes while the profiles were the JVM's. The
/// profiles have since gained the groups and knobs of the mechanics completed
/// in Rust (`shipyard`, `trade`, `routes`, `colonisation`, ...) and a balance
/// pass, so every pin here is re-recorded whenever a shipped number changes
/// on purpose (game-design 08, "Measured balance").
#[test]
fn parsed_profiles_hash_like_the_reference() {
    let with_jvm_key = |mut profile: BalanceProfile| {
        let row = profile.resources.biome_yields.remove("gasGiant").unwrap();
        profile.resources.biome_yields.insert("gas".to_owned(), row);
        sha256_hex(&profile)
    };
    assert_eq!(
        with_jvm_key(small()),
        "4ad878cae95072925ba1c3d9984000ea9ab8f20a8fbb24bc4952b3f07eec53dc"
    );
    assert_eq!(
        with_jvm_key(large()),
        "1d43c68c58a6569674434f3fdecd00515b7986d680f1874bd26b015bdf0dabfd"
    );
    assert_eq!(
        sha256_hex(&small()),
        "def0adc181c40dab6934c727185b345b2018aafd3c8d7c7302ecf3ff19023413"
    );
}

#[test]
fn profiles_round_trip_through_json() {
    for profile in [small(), large()] {
        let json = serde_json::to_string(&profile).unwrap();
        let again = BalanceProfile::from_json(&json).unwrap();
        assert_eq!(again, profile);
        assert_eq!(sha256_hex(&again), sha256_hex(&profile));
        let via_serde: BalanceProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(via_serde, profile);
    }
}

#[test]
fn profiles_load_from_bytes_without_the_engine_touching_the_filesystem() {
    let bytes = include_bytes!("../balance/small-default.json");
    assert_eq!(BalanceProfile::from_bytes(bytes).unwrap(), small());
    assert!(matches!(
        BalanceProfile::from_bytes(&[0xff, 0xfe, b'{']),
        Err(BalanceError::Parse(_))
    ));
    assert!(matches!(
        BalanceProfile::from_bytes(b"  "),
        Err(BalanceError::Blank)
    ));
}

#[test]
fn profiles_carry_name_and_positive_version() {
    assert_eq!(small().name, "small-default");
    assert_eq!(large().name, "large-persistent");
    assert!(small().version > 0);
    assert!(large().version > 0);
}

#[test]
fn small_ticks_in_seconds_large_in_minutes() {
    let (small, large) = (small(), large());
    assert!(small.tick.interval_ms < large.tick.interval_ms);
    assert!(large.tick.interval_ms >= 60_000);
    assert!(large.victory.economic.influence_target > small.victory.economic.influence_target);
    assert!(large.victory.survival.tick_limit > small.victory.survival.tick_limit);
}

#[test]
fn every_tunable_group_is_present_and_sane() {
    for p in [small(), large()] {
        assert!(p.resources.biome_yields.len() >= 5);
        assert!(p.resources.upkeep.contains_key("cruiser"));
        assert!(p.resources.deficit_attrition_rate > 0.0);

        assert!(p.population.growth_per_food_surplus > 0.0);
        assert!(p.population.cap_by_building.contains_key("farm"));

        assert_eq!(p.market.match_policy, "priceTimePriority");
        assert!(p.market.route_influence_per_volume > 0.0);
        assert_eq!(p.market.currency, "ENERGY");

        assert!(p.construction.build_times.contains_key("shipyard"));
        assert!(p.construction.build_times.contains_key("terraformerStep"));
        assert!(p.construction.costs.contains_key("mine"));

        assert!(p.combat.tier_multipliers.contains_key("capital"));
        assert_eq!(p.combat.variance_band.len(), 2);
        assert!(p.combat.defense_platform_bonus >= 1.0);
        assert!(p.combat.occupation_loyalty_penalty >= 0.0);
        assert!(p.combat.war_exhaustion_per_loss > 0.0);

        assert!(p.tech.costs.contains_key("capitalDoctrine"));
        assert!(p.tech.times.contains_key("capitalDoctrine"));
        assert!(p.tech.multipliers.contains_key("improvedExtraction"));

        let reputation = p.diplomacy.reputation;
        assert!(reputation.gain_honour_treaty > 0.0);
        assert!(reputation.penalty_break_treaty > 0.0);
        assert!(reputation.penalty_unprovoked_war > 0.0);
        assert!(reputation.espionage_detected_penalty > 0.0);
        assert!(p.diplomacy.treaty_enforcement.contains_key("alliance"));

        assert!(p.victory.domination.system_pct > 0.0);
        assert!(p.victory.economic.influence_target > 0.0);
        assert!(p.victory.economic.or_top_for_ticks > 0);
        assert!(p.victory.diplomatic.alliance_majority_pct > 0.0);
        assert!(p.victory.survival.tick_limit > 0);
        assert!(p.victory.wonder.stages > 0);
        assert!(p.victory.wonder.hold_ticks > 0);
        assert!(p.victory.score_weights.systems > 0.0);

        assert!(p.tick.interval_ms > 0);
        assert!(p.tick.negotiation_rounds > 0);
        assert!(p.tick.phase_timeout_ms > 0);
    }
}

#[test]
fn blank_json_is_rejected() {
    assert_eq!(BalanceProfile::from_json("  "), Err(BalanceError::Blank));
    assert_eq!(BalanceProfile::from_json(""), Err(BalanceError::Blank));
    assert!(matches!(
        BalanceProfile::from_json("{"),
        Err(BalanceError::Parse(_))
    ));
}

#[test]
fn unknown_properties_are_rejected() {
    let top_level = SMALL_DEFAULT_JSON.replacen('{', "{ \"bogusKey\": 1,", 1);
    assert!(matches!(
        BalanceProfile::from_json(&top_level),
        Err(BalanceError::Parse(_))
    ));

    let nested = SMALL_DEFAULT_JSON.replacen("\"tick\": {", "\"tick\": { \"bogusKey\": 1,", 1);
    assert_ne!(nested, SMALL_DEFAULT_JSON);
    let Err(BalanceError::Parse(message)) = BalanceProfile::from_json(&nested) else {
        panic!("a nested unknown key must be a parse error");
    };
    assert!(message.contains("bogusKey"), "{message}");
}

/// A syntactically valid profile whose `combat` group is null.
const NO_COMBAT: &str = r#"{
  "name": "broken",
  "version": 1,
  "resources": { "biomeYields": {
      "oceanic": { "energy":1,"minerals":1,"food":1,"tech":0,"influence":0 },
      "terran": { "energy":1,"minerals":1,"food":1,"tech":0,"influence":0 },
      "arid": { "energy":1,"minerals":1,"food":1,"tech":0,"influence":0 },
      "volcanic": { "energy":1,"minerals":1,"food":1,"tech":0,"influence":0 },
      "desert": { "energy":1,"minerals":1,"food":1,"tech":0,"influence":0 },
      "gasGiant": { "energy":1,"minerals":1,"food":1,"tech":0,"influence":0 },
      "frozen": { "energy":1,"minerals":1,"food":1,"tech":0,"influence":0 },
      "toxic": { "energy":1,"minerals":1,"food":1,"tech":0,"influence":0 } },
    "upkeep": { "mine": { "energy":1,"minerals":0,"food":0,"tech":0,"influence":0 } },
    "deficitAttritionRate": 0.1 },
  "population": { "growthPerFoodSurplus": 0.2, "capByBuilding": { "farm": 1 } },
  "market": { "matchPolicy": "priceTimePriority", "routeInfluencePerVolume": 0.5, "currency": "ENERGY" },
  "construction": { "buildTimes": { "mine": 1 },
    "costs": { "mine": { "energy":0,"minerals":1,"food":0,"tech":0,"influence":0 } } },
  "combat": null,
  "tech": { "costs": { "x": 1 }, "times": { "x": 1 }, "multipliers": { "x": 1 } },
  "diplomacy": { "reputation": { "gainHonourTreaty":1,"penaltyBreakTreaty":1,
    "penaltyUnprovokedWar":1,"espionageDetectedPenalty":1 },
    "treatyEnforcement": { "alliance": 1 } },
  "victory": { "domination": { "systemPct": 0.5 },
    "economic": { "influenceTarget": 1, "orTopForTicks": 1 },
    "diplomatic": { "allianceMajorityPct": 0.5 },
    "survival": { "tickLimit": 1 },
    "wonder": { "stages": 1, "holdTicks": 1 },
    "scoreWeights": { "systems":1,"influence":1,"economy":1,"tech":1,
      "reputation":1,"military":1,"centrality":1 } },
  "tick": { "intervalMs": 1000, "negotiationRounds": 1, "phaseTimeoutMs": 1000 }
}"#;

#[test]
fn a_missing_group_is_named_in_the_error() {
    assert_eq!(invalid_message(NO_COMBAT), "missing required group: combat");

    // The same document with a combat group is a complete minimal profile.
    let combat = r#""combat": { "tierMultipliers": { "scout": 1 }, "varianceBand": [0.1, 0.2],
        "defensePlatformBonus": 1.5, "occupationLoyaltyPenalty": 0.5, "warExhaustionPerLoss": 1 }"#;
    let fixed = NO_COMBAT.replace("\"combat\": null", combat);
    let profile = BalanceProfile::from_json(&fixed).unwrap();
    assert_eq!(profile.name, "broken");
    // Omitted additive numbers take their inert values.
    assert_eq!(profile.combat.terrain_defense_mod, 1.0);
    assert_eq!(profile.combat.loss_fraction_loser, 1.0);
    assert_eq!(profile.movement.energy_cost_per_lane_tick, 0.0);
    assert_eq!(profile.progression, Progression::default());
    assert_eq!(profile.progression.size_class, "SMALL");

    let no_tick = fixed.replacen("\"tick\"", "\"movement\"", 1);
    assert!(matches!(
        BalanceProfile::from_json(&no_tick),
        Err(BalanceError::Parse(_))
    ));
    let no_victory_part = fixed.replace(r#""survival": { "tickLimit": 1 },"#, "");
    assert_eq!(
        invalid_message(&no_victory_part),
        "missing required group: victory.survival"
    );
}

#[test]
fn out_of_range_values_are_named_in_the_error() {
    let edit = |from: &str, to: &str| {
        let edited = SMALL_DEFAULT_JSON.replacen(from, to, 1);
        assert_ne!(edited, SMALL_DEFAULT_JSON, "pattern not found: {from}");
        invalid_message(&edited)
    };
    assert!(
        edit(
            "\"deficitAttritionRate\": 0.1",
            "\"deficitAttritionRate\": 0.0"
        )
        .contains("deficitAttritionRate")
    );
    assert_eq!(
        edit("\"currency\": \"ENERGY\"", "\"currency\": \"influence\""),
        "market.currency must be a physical resource (ENERGY|MINERALS|FOOD|TECH), was 'influence'"
    );
    assert_eq!(
        edit("\"name\": \"small-default\"", "\"name\": \" \""),
        "name must be non-blank"
    );
}

#[test]
fn validate_checks_profiles_built_in_code() {
    let mut profile = small();
    profile.combat.variance_band = vec![0.9, 0.1];
    assert_eq!(
        profile.validate(),
        Err(BalanceError::Invalid(
            "combat.varianceBand must satisfy 0 <= lo < hi <= 1".to_owned()
        ))
    );
    profile.combat.variance_band = vec![0.1];
    assert_eq!(
        profile.validate(),
        Err(BalanceError::Invalid(
            "combat.varianceBand must be [lo, hi]".to_owned()
        ))
    );

    let mut profile = small();
    profile.tech.times.insert("warp".to_owned(), 0);
    assert_eq!(
        profile.validate(),
        Err(BalanceError::Invalid(
            "tech.times.warp must be > 0".to_owned()
        ))
    );

    // The hand-authored fixture profile is intentionally minimal, not shippable.
    assert!(testkit::validation::profile().validate().is_err());
}

// ---- progression group ----

#[test]
fn shipped_profiles_configure_the_progression_funnel() {
    let small = small().progression;
    assert_eq!(small.size_class, "SMALL");
    assert_eq!(small.seat_threshold_score, 0.0);
    assert_eq!(small.reputation_carry_weight, 0.0);

    let large = large().progression;
    assert_eq!(large.size_class, "LARGE");
    assert!(large.seat_threshold_score > 0.0);
    assert!(large.reputation_carry_weight > 0.0);
    assert!(large.starter_stockpile.minerals > 0.0);
}

#[test]
fn progression_is_normalised_on_construction() {
    let stockpile = ResourceBundle::ZERO;
    assert_eq!(
        Progression::new("large", 10.0, false, 0.5, stockpile).size_class,
        "LARGE"
    );
    assert_eq!(
        Progression::new(" ", 10.0, false, 0.5, stockpile).size_class,
        "SMALL"
    );
    assert_eq!(
        Progression::new("SMALL", 0.0, true, 5.0, stockpile).reputation_carry_weight,
        1.0
    );
    assert_eq!(
        Progression::new("SMALL", 0.0, true, -1.0, stockpile).reputation_carry_weight,
        0.0
    );
    // The record keeps an unknown class; the loader is what refuses it.
    assert_eq!(
        Progression::new("MEDIUM", 0.0, true, 0.0, stockpile).size_class,
        "MEDIUM"
    );
}

#[test]
fn the_loader_refuses_an_unknown_size_class() {
    let edited =
        SMALL_DEFAULT_JSON.replacen("\"sizeClass\": \"SMALL\"", "\"sizeClass\": \"HUGE\"", 1);
    assert_ne!(edited, SMALL_DEFAULT_JSON);
    assert_eq!(
        invalid_message(&edited),
        "progression.sizeClass must be SMALL or LARGE, was 'HUGE'"
    );
}

// ===== enum-keyed tables: the loader refuses unknown and missing keys =====

/// The shipped small profile as an editable JSON tree.
fn small_json() -> serde_json::Value {
    serde_json::from_str(SMALL_DEFAULT_JSON).unwrap()
}

fn load_message(tree: &serde_json::Value) -> String {
    invalid_message(&serde_json::to_string(tree).unwrap())
}

/// The gas-giant row is keyed by the canonical biome key, like every other
/// biome; the JVM-era `gas` spelling is refused, not silently read.
#[test]
fn the_gas_giant_yield_is_keyed_gas_giant() {
    for profile in [small(), large()] {
        assert!(profile.resources.biome_yields.contains_key("gasGiant"));
        assert!(!profile.resources.biome_yields.contains_key("gas"));
    }
    let mut tree = small_json();
    let yields = tree["resources"]["biomeYields"].as_object_mut().unwrap();
    let row = yields.remove("gasGiant").unwrap();
    yields.insert("gas".to_owned(), row);
    let message = load_message(&tree);
    assert!(message.contains("resources.biomeYields"), "{message}");
    assert!(message.contains("gas"), "{message}");
}

#[test]
fn a_missing_biome_yield_is_refused() {
    let mut tree = small_json();
    tree["resources"]["biomeYields"]
        .as_object_mut()
        .unwrap()
        .remove("frozen");
    let message = load_message(&tree);
    assert!(
        message.contains("resources.biomeYields") && message.contains("frozen"),
        "{message}"
    );
}

/// One unknown key in each enum-keyed table, and the table the error must name.
#[test]
fn unknown_keys_in_enum_keyed_tables_are_refused() {
    let number = serde_json::json!(1.0);
    let bundle = serde_json::json!({"energy": 0.0, "minerals": 0.0, "food": 0.0, "tech": 0.0, "influence": 0.0});
    let cases: Vec<(&[&str], &str, serde_json::Value)> = vec![
        (&["resources", "upkeep"], "resources.upkeep", bundle.clone()),
        (
            &["population", "capByBuilding"],
            "population.capByBuilding",
            serde_json::json!(5),
        ),
        (
            &["construction", "buildTimes"],
            "construction.buildTimes",
            serde_json::json!(3),
        ),
        (
            &["construction", "costs"],
            "construction.costs",
            bundle.clone(),
        ),
        (
            &["construction", "terraformChain"],
            "construction.terraformChain",
            serde_json::json!("terran"),
        ),
        (
            &["combat", "shipAttack"],
            "combat.shipAttack",
            number.clone(),
        ),
        (
            &["combat", "shipDefense"],
            "combat.shipDefense",
            number.clone(),
        ),
        (
            &["combat", "stanceAttackMod"],
            "combat.stanceAttackMod",
            number.clone(),
        ),
        (
            &["combat", "stanceDefenseMod"],
            "combat.stanceDefenseMod",
            number.clone(),
        ),
        (&["tech", "times"], "tech.times", serde_json::json!(3)),
        (&["tech", "multipliers"], "tech.multipliers", number.clone()),
        (&["tech", "prereqs"], "tech.prereqs", serde_json::json!([])),
        (&["tech", "unlocks"], "tech.unlocks", serde_json::json!([])),
        (
            &["diplomacy", "treatyEnforcement"],
            "diplomacy.treatyEnforcement",
            number.clone(),
        ),
        (
            &["espionage", "successBase"],
            "espionage.successBase",
            serde_json::json!(0.5),
        ),
        (
            &["espionage", "detectionBase"],
            "espionage.detectionBase",
            serde_json::json!(0.5),
        ),
        (&["espionage", "cost"], "espionage.cost", bundle),
        (
            &["kardashev", "wattsPerBuilding"],
            "kardashev.wattsPerBuilding",
            number.clone(),
        ),
        (
            &["kardashev", "techWattMultipliers"],
            "kardashev.techWattMultipliers",
            number,
        ),
    ];
    for (path, named, value) in cases {
        let mut tree = small_json();
        let mut node = &mut tree;
        for key in path {
            node = &mut node[*key];
        }
        node.as_object_mut()
            .unwrap_or_else(|| panic!("{named} is a table"))
            .insert("notAThing".to_owned(), value);
        let message = load_message(&tree);
        assert!(
            message.contains(named) && message.contains("notAThing"),
            "{named}: {message}"
        );
    }
}

/// Values that name an enum member are checked like keys.
#[test]
fn unknown_names_in_table_values_are_refused() {
    let mut tree = small_json();
    tree["construction"]["terraformChain"]["toxic"] = serde_json::json!("swamp");
    assert!(load_message(&tree).contains("swamp"));

    let mut tree = small_json();
    tree["tech"]["unlocks"]["corvetteDoctrine"] = serde_json::json!(["deathStar"]);
    let message = load_message(&tree);
    assert!(
        message.contains("tech.unlocks") && message.contains("deathStar"),
        "{message}"
    );

    let mut tree = small_json();
    tree["tech"]["prereqs"]["shielding"] = serde_json::json!(["alchemy"]);
    let message = load_message(&tree);
    assert!(
        message.contains("tech.prereqs") && message.contains("alchemy"),
        "{message}"
    );

    let mut tree = small_json();
    tree["espionage"]["counterIntelTech"] = serde_json::json!("tinfoil");
    assert!(load_message(&tree).contains("tinfoil"));

    let mut tree = small_json();
    tree["homePlacement"]["homeBiome"] = serde_json::json!("swamp");
    assert!(load_message(&tree).contains("swamp"));
}

#[test]
fn a_tech_cost_must_be_a_real_amount() {
    let mut tree = small_json();
    tree["tech"]["costs"]["shielding"] = serde_json::json!(-1.0);
    let message = load_message(&tree);
    assert!(
        message.contains("tech.costs") && message.contains("shielding"),
        "{message}"
    );
}

/// `validate()` applies the same key rules to a profile assembled in code.
#[test]
fn validate_checks_table_keys_too() {
    let mut profile = small();
    profile
        .resources
        .biome_yields
        .insert("swamp".to_owned(), ResourceBundle::ZERO);
    let Err(BalanceError::Invalid(message)) = profile.validate() else {
        panic!("an unknown biome key must not validate");
    };
    assert!(message.contains("swamp"), "{message}");
}

/// `bootstrap`: the match layout is range-checked, and a profile written
/// before the group existed lays a match out as the server always did.
#[test]
fn the_bootstrap_group_is_range_checked_and_defaults_to_the_historical_layout() {
    let load = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut json: serde_json::Value = serde_json::from_str(SMALL_DEFAULT_JSON).unwrap();
        edit(&mut json);
        serde_json::from_value::<BalanceProfile>(json)
    };
    assert!(load(&|_| {}).is_ok());
    let refused = |edit: &dyn Fn(&mut serde_json::Value)| match load(edit) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("expected the profile to be refused"),
    };
    let per_faction = "neutralsPerFaction";
    assert!(refused(&|j| j["bootstrap"][per_faction]["small"] = (-1).into()).contains(per_faction));
    assert!(refused(&|j| j["bootstrap"][per_faction]["large"] = 99.into()).contains(per_faction));
    // Sizes are ordered: a bigger size never deals less.
    assert!(refused(&|j| j["bootstrap"][per_faction]["medium"] = 0.into()).contains(per_faction));
    assert!(
        refused(&|j| {
            j["bootstrap"][per_faction]
                .as_object_mut()
                .unwrap()
                .remove("medium");
        })
        .contains("medium")
    );
    assert!(refused(&|j| j["bootstrap"][per_faction]["huge"] = 9.into()).contains("unknown key"));
    assert!(
        refused(&|j| j["bootstrap"]["starterFleets"] = serde_json::json!([]))
            .contains("starterFleets")
    );
    assert!(
        refused(&|j| j["bootstrap"]["starterFleets"] = serde_json::json!([{ "scout": 0 }]))
            .contains("starterFleets")
    );
    assert!(
        refused(&|j| j["bootstrap"]["starterFleets"] = serde_json::json!([{ "dreadnought": 1 }]))
            .contains("dreadnought")
    );
    assert!(refused(&|j| j["bootstrap"]["regionStarsPerFaction"] = 0.into()).contains("region"));
    assert!(refused(&|j| j["bootstrap"]["regionSpareStars"] = (-1).into()).contains("region"));
    assert!(
        refused(&|j| j["bootstrap"]["unreachableBridgeTicks"] = 0.into())
            .contains("unreachableBridgeTicks")
    );

    let bare = load(&|j| {
        j.as_object_mut().unwrap().remove("bootstrap");
    })
    .unwrap();
    assert_eq!(bare.bootstrap, MatchBootstrap::default());
    assert_eq!(
        MatchBootstrap::SIZE_KEYS.map(|size| bare.bootstrap.neutrals_for(size)),
        [1, 2, 3]
    );
    assert_eq!(bare.bootstrap.neutrals_for("huge"), 0);
    assert_eq!(
        bare.bootstrap.starter_fleets,
        vec![std::collections::BTreeMap::from([("scout".to_owned(), 1)])]
    );

    // The shipped profiles spell the group out, and name ships a yard can price.
    for profile in [small(), large()] {
        for fleet in &profile.bootstrap.starter_fleets {
            for spec in fleet.keys() {
                assert!(profile.shipyard.costs.contains_key(spec), "{spec}");
            }
        }
    }
    assert!(SMALL_DEFAULT_JSON.contains("\"bootstrap\""));
    assert!(LARGE_PERSISTENT_JSON.contains("\"bootstrap\""));
}
