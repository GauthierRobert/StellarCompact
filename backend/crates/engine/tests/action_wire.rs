//! The agent-facing action contract: wire shapes, forward compatibility,
//! strictness and categories, checked against vectors recorded from the original
//! JVM engine.

use serde_json::{Value, json};
use stellar_engine::action::{
    Action, ActionCategory, AgentResponse, AttackTarget, BlockadeTarget, UNKNOWN_TYPE_LABEL,
};
use stellar_engine::hash::sha256_hex;
use stellar_engine::state::{BuildingType, FleetId, PlanetId, ResourceBundle, SystemId};
use stellar_engine::testkit::samples;

/// The edge-case sample response as serialised by the JVM engine (Jackson).
const JVM_RESPONSE_JSON: &str = include_str!("data/sample_response.jvm.json");
/// SHA-256 of its canonical form there.
const JVM_RESPONSE_HASH: &str = "b1179e2fc61cf13826095b2d91c26376098969bdb16a8c6ec69b6a4dc4e5eb5e";

fn action(json: &str) -> Result<Action, serde_json::Error> {
    serde_json::from_str(json)
}

fn response(json: &str) -> Result<AgentResponse, serde_json::Error> {
    serde_json::from_str(json)
}

// ---- round trips ----

#[test]
fn a_response_with_every_variant_round_trips() {
    let original = samples::agent_response();
    assert_eq!(original.actions.len(), 27);
    let json = serde_json::to_string(&original).unwrap();
    let round_tripped = response(&json).unwrap();
    assert_eq!(round_tripped, original);
    assert_eq!(
        round_tripped.schema_version,
        AgentResponse::CURRENT_SCHEMA_VERSION
    );
}

#[test]
fn every_known_type_name_appears_in_the_sample() {
    let mut sample = samples::actions();
    sample.push(samples::place_order());
    let names: Vec<&str> = sample.iter().map(Action::type_name).collect();
    for known in Action::KNOWN_TYPES {
        assert!(names.contains(&known), "{known} missing from the sample");
    }
}

#[test]
fn the_discriminator_selects_the_variant() {
    let parsed = action(r#"{"type":"Explore","targetSystem":"sys-x"}"#).unwrap();
    assert_eq!(
        parsed,
        Action::Explore {
            target_system: SystemId::new("sys-x")
        }
    );
    // The discriminator need not come first.
    assert_eq!(
        action(r#"{"targetSystem":"sys-x","type":"Explore"}"#).unwrap(),
        parsed
    );
}

#[test]
fn polymorphic_targets_round_trip_in_both_shapes() {
    let fleet = FleetId::new("f");
    let cases = [
        Action::Attack {
            fleet: fleet.clone(),
            target: AttackTarget::System {
                system: SystemId::new("s"),
            },
        },
        Action::Attack {
            fleet: fleet.clone(),
            target: AttackTarget::Fleet {
                fleet: FleetId::new("e"),
            },
        },
        Action::Blockade {
            fleet,
            target: BlockadeTarget::System {
                system: SystemId::new("s"),
            },
        },
    ];
    for original in cases {
        let json = serde_json::to_string(&original).unwrap();
        assert_eq!(action(&json).unwrap(), original, "{json}");
    }
    assert_eq!(
        serde_json::to_string(&Action::Attack {
            fleet: FleetId::new("f"),
            target: AttackTarget::System {
                system: SystemId::new("s")
            },
        })
        .unwrap(),
        r#"{"type":"Attack","fleet":"f","target":{"kind":"system","system":"s"}}"#
    );
}

// ---- parity with the reference ----

#[test]
fn canonical_hash_matches_the_reference() {
    assert_eq!(
        sha256_hex(&samples::agent_response_with_edge_cases()),
        JVM_RESPONSE_HASH
    );
}

/// Everything serialises identically except the unknown action: the reference
/// collapses it to `{"type":"UnknownAction"}`, this engine keeps the label.
#[test]
fn serialised_json_matches_the_reference() {
    let ours = serde_json::to_value(samples::agent_response_with_edge_cases()).unwrap();
    let mut theirs: Value = serde_json::from_str(JVM_RESPONSE_JSON).unwrap();
    let last = theirs["actions"].as_array().unwrap().len() - 1;
    assert_eq!(theirs["actions"][last], json!({"type": "UnknownAction"}));
    theirs["actions"][last] = json!({"type": "WarpJump"});
    assert_eq!(ours, theirs);
}

#[test]
fn reference_json_parses_to_the_same_actions() {
    let parsed = response(JVM_RESPONSE_JSON).unwrap();
    let expected = samples::agent_response_with_edge_cases();
    assert_eq!(parsed.messages, expected.messages);
    assert_eq!(parsed.schema_version, expected.schema_version);
    let (last, rest) = parsed.actions.split_last().unwrap();
    assert_eq!(rest, &expected.actions[..expected.actions.len() - 1]);
    assert_eq!(last, &Action::unknown("UnknownAction"));
}

#[test]
fn hold_is_a_bare_tag() {
    assert_eq!(
        serde_json::to_string(&Action::hold()).unwrap(),
        r#"{"type":"Hold"}"#
    );
    assert_eq!(action(r#"{"type":"Hold"}"#).unwrap(), Action::hold());
}

// ---- forward compatibility ----

#[test]
fn an_unknown_type_becomes_the_inert_sentinel() {
    let parsed = action(r#"{"type":"WarpJump","futureField":42}"#).unwrap();
    assert_eq!(parsed, Action::unknown("WarpJump"));
    assert_eq!(parsed.type_name(), "WarpJump");
    assert_eq!(parsed.category(), ActionCategory::None);
    assert_eq!(
        serde_json::to_string(&parsed).unwrap(),
        r#"{"type":"WarpJump"}"#
    );
}

#[test]
fn a_missing_or_malformed_type_becomes_the_sentinel() {
    for json in [
        r#"{"targetSystem":"x"}"#,
        r#"{"type":null}"#,
        r#"{"type":5}"#,
    ] {
        let parsed = action(json).unwrap();
        assert_eq!(parsed, Action::unknown(UNKNOWN_TYPE_LABEL), "{json}");
    }
}

#[test]
fn one_unknown_action_does_not_poison_the_response() {
    let parsed = response(
        r#"{"schemaVersion":2,"futureTopLevel":true,"messages":[],"actions":[
            {"type":"Explore","targetSystem":"sys-x"},
            {"type":"WarpJump","futureField":42},
            {"type":"Hold"}]}"#,
    )
    .unwrap();
    assert_eq!(parsed.schema_version, 2);
    assert_eq!(parsed.actions.len(), 3);
    assert_eq!(parsed.actions[0].type_name(), "Explore");
    assert_eq!(parsed.actions[1], Action::unknown("WarpJump"));
    assert_eq!(parsed.actions[2], Action::hold());
}

#[test]
fn the_envelope_is_lenient() {
    let empty = response("{}").unwrap();
    assert!(empty.messages.is_empty());
    assert!(empty.actions.is_empty());
    assert_eq!(empty.schema_version, 0);

    let nulls = response(r#"{"messages":null,"actions":null}"#).unwrap();
    assert_eq!(nulls, empty);

    let extra = response(r#"{"messages":[{"to":"b","text":"x","zz":1}]}"#).unwrap();
    assert_eq!(extra.messages.len(), 1);
    assert_eq!(extra.messages[0].text, "x");

    assert!(response(r#"{"schemaVersion":-1}"#).is_err());
}

#[test]
fn the_hold_response_is_one_hold() {
    let hold = AgentResponse::hold();
    assert_eq!(hold.actions, [Action::hold()]);
    assert!(hold.messages.is_empty());
    assert_eq!(hold.schema_version, AgentResponse::CURRENT_SCHEMA_VERSION);
}

// ---- strictness of known variants ----

#[test]
fn omitted_numbers_and_optionals_take_their_defaults() {
    assert_eq!(
        action(r#"{"type":"Build","planet":"p","buildingType":"MINE"}"#).unwrap(),
        Action::Build {
            planet: PlanetId::new("p"),
            slot: 0,
            building_type: BuildingType::Mine,
        }
    );
    for json in [
        r#"{"type":"ProposeTrade","to":"b","give":{"energy":1},"receive":{}}"#,
        r#"{"type":"ProposeTrade","to":"b","give":{"energy":1,"minerals":0,"food":0,"tech":0,
            "influence":0},"receive":{},"expiresIn":null}"#,
    ] {
        let Action::ProposeTrade {
            give,
            receive,
            expires_in,
            ..
        } = action(json).unwrap()
        else {
            panic!("expected ProposeTrade");
        };
        assert_eq!(give, ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 0.0));
        assert_eq!(receive, ResourceBundle::ZERO);
        assert_eq!(expires_in, None);
    }
}

#[test]
fn malformed_known_actions_are_refused() {
    let bad = [
        // unknown field on a known variant
        r#"{"type":"Build","planet":"p","slot":1,"buildingType":"MINE","x":1}"#,
        r#"{"type":"Hold","x":1}"#,
        // enum constants are case-sensitive
        r#"{"type":"Build","planet":"p","slot":1,"buildingType":"mine"}"#,
        // ids: required, non-blank, strings
        r#"{"type":"Explore"}"#,
        r#"{"type":"Explore","targetSystem":" "}"#,
        r#"{"type":"Explore","targetSystem":5}"#,
        // required collections
        r#"{"type":"MoveFleet","fleet":"f","destination":"s"}"#,
        r#"{"type":"ProposeTreaty","to":"b","treatyType":"ALLIANCE"}"#,
        // unknown target kind
        r#"{"type":"Attack","fleet":"f","target":{"kind":"planet","x":1}}"#,
        // shape invariants
        r#"{"type":"Build","planet":"p","slot":-1,"buildingType":"MINE"}"#,
        r#"{"type":"BuildFleet","system":"s","shipSpec":" "}"#,
    ];
    for json in bad {
        assert!(action(json).is_err(), "should be refused: {json}");
    }
    // A malformed known action fails the whole response: the agent gets its one
    // re-prompt instead of a silently altered order list.
    assert!(response(r#"{"actions":[{"type":"Hold"},{"type":"Explore"}]}"#).is_err());
}

// ---- categories ----

#[test]
fn every_action_has_its_resolution_category() {
    use ActionCategory as C;
    let expected = [
        ("Explore", C::Development),
        ("Colonize", C::Development),
        ("Build", C::Development),
        ("Research", C::Development),
        ("Terraform", C::Development),
        ("BuildFleet", C::Development),
        ("MoveFleet", C::Movement),
        ("EstablishRoute", C::Development),
        ("SendMessage", C::DiplomaticSoft),
        ("ProposeTrade", C::Trade),
        ("AcceptTrade", C::Trade),
        ("DeclineTrade", C::Trade),
        ("WithdrawTrade", C::Trade),
        ("ProposeTreaty", C::DiplomaticState),
        ("AcceptTreaty", C::DiplomaticState),
        ("DeclineTreaty", C::DiplomaticState),
        ("BreakTreaty", C::DiplomaticState),
        ("Tribute", C::DiplomaticState),
        ("DemandTribute", C::DiplomaticSoft),
        ("DeclareWar", C::DiplomaticState),
        ("Attack", C::Combat),
        ("Blockade", C::Interdiction),
        ("Raid", C::Interdiction),
        ("Espionage", C::Espionage),
        ("PlaceOrder", C::Trade),
        ("Hold", C::None),
    ];
    assert_eq!(expected.len(), Action::KNOWN_TYPES.len());
    let mut all = samples::actions();
    all.push(samples::place_order());
    for sample in all {
        let (_, category) = expected
            .iter()
            .find(|(name, _)| *name == sample.type_name())
            .unwrap_or_else(|| panic!("no expectation for {}", sample.type_name()));
        assert_eq!(sample.category(), *category, "{}", sample.type_name());
        assert_eq!(ActionCategory::of(&sample), *category);
    }
}

#[test]
fn categories_resolve_in_the_documented_order() {
    assert_eq!(ActionCategory::DiplomaticState.ordinal(), 0);
    assert_eq!(ActionCategory::Espionage.ordinal(), 1);
    assert_eq!(ActionCategory::Movement.ordinal(), 2);
    assert_eq!(ActionCategory::Combat.ordinal(), 3);
    assert_eq!(ActionCategory::Interdiction.ordinal(), 4);
    assert!(ActionCategory::Interdiction < ActionCategory::Development);
    assert!(ActionCategory::Development < ActionCategory::Trade);
}
