//! Structured-output coercion + defensive parse (the untrusted-text boundary).
//!
//! Well-formed output coerces to a typed action batch; fenced JSON and
//! surrounding prose are tolerated; ambiguous, oversized and garbage output is
//! rejected (never a panic); an unknown or malformed action degrades to the inert
//! sentinel instead of nuking the batch; and a self-reported "valid" flag is
//! ignored — the actual shape decides.

use stellar_agent::parse::{
    AgentResponseParser, MAX_UNKNOWN_LABEL_CHARS, NON_OBJECT_LABEL, ParseRejectionCode,
    ParseResult, ParserLimits,
};
use stellar_engine::action::{Action, AgentResponse, UNKNOWN_TYPE_LABEL};

fn parser() -> AgentResponseParser {
    AgentResponseParser::new()
}

fn parsed(result: ParseResult) -> AgentResponse {
    match result {
        ParseResult::Parsed(response) => response,
        ParseResult::Rejected { code, detail } => {
            panic!("expected Parsed but was Rejected({code}, {detail})")
        }
    }
}

fn rejected(result: ParseResult) -> ParseRejectionCode {
    match result {
        ParseResult::Rejected { code, .. } => code,
        ParseResult::Parsed(response) => panic!("expected Rejected but was {response:?}"),
    }
}

fn unknown_label(action: &Action) -> &str {
    match action {
        Action::Unknown { type_name } => type_name,
        other => panic!("expected the Unknown sentinel but was {other:?}"),
    }
}

// ---- happy paths -------------------------------------------------------------

#[test]
fn clean_json_parses_to_typed_actions() {
    let json = r#"
        {
          "schemaVersion": 1,
          "messages": [ { "to": "faction-b", "text": "hello" } ],
          "actions": [
            { "type": "Explore", "targetSystem": "sys-7" },
            { "type": "Hold" }
          ]
        }
    "#;
    let response = parsed(parser().parse(json));
    assert_eq!(response.actions.len(), 2);
    assert!(matches!(response.actions[0], Action::Explore { .. }));
    assert!(matches!(response.actions[1], Action::Hold {}));
    assert_eq!(response.messages.len(), 1);
    assert_eq!(response.messages[0].text, "hello");
    assert_eq!(response.messages[0].to.as_str(), "faction-b");
    assert_eq!(response.schema_version, 1);
}

#[test]
fn fenced_json_is_stripped_and_parsed() {
    let fenced = "```json\n{ \"schemaVersion\": 1, \"actions\": [ { \"type\": \"Hold\" } ] }\n```";
    let response = parsed(parser().parse(fenced));
    assert_eq!(response.actions, [Action::hold()]);
}

#[test]
fn bare_fenced_json_is_stripped_and_parsed() {
    let fenced = "```\n{ \"actions\": [ { \"type\": \"Hold\" } ] }\n```";
    let response = parsed(parser().parse(fenced));
    assert_eq!(response.actions, [Action::hold()]);
}

#[test]
fn fenced_json_with_surrounding_prose_is_parsed() {
    let text =
        "Here is my move:\n```json\n{ \"actions\": [ { \"type\": \"Hold\" } ] }\n```\nGood luck!";
    assert_eq!(parsed(parser().parse(text)).actions, [Action::hold()]);
}

#[test]
fn json_with_trailing_prose_tolerated() {
    let text = "Sure, here is my move for this tick:\n\
                { \"actions\": [ { \"type\": \"Explore\", \"targetSystem\": \"sys-1\" } ] }\n\
                Let me know if you need anything else!";
    let response = parsed(parser().parse(text));
    assert!(matches!(response.actions[0], Action::Explore { .. }));
}

#[test]
fn close_brace_inside_string_does_not_truncate() {
    let text = "{ \"actions\": [ { \"type\": \"SendMessage\", \"to\": \"faction-b\", \
                \"text\": \"deal looks like {win} for you }\" } ] }";
    let response = parsed(parser().parse(text));
    assert!(
        matches!(&response.actions[0], Action::SendMessage { text, .. } if text == "deal looks like {win} for you }")
    );
}

#[test]
fn leading_byte_order_mark_is_tolerated() {
    let text = "\u{feff}{ \"actions\": [ { \"type\": \"Hold\" } ] }";
    assert_eq!(parsed(parser().parse(text)).actions, [Action::hold()]);
    assert_eq!(
        parsed(parser().parse_bytes(text.as_bytes())).actions,
        [Action::hold()]
    );
    assert_eq!(
        rejected(parser().parse("\u{feff}  ")),
        ParseRejectionCode::NoJson
    );
}

#[test]
fn absent_or_null_lists_are_empty_and_version_defaults() {
    let response = parsed(parser().parse("{}"));
    assert!(response.actions.is_empty() && response.messages.is_empty());
    assert_eq!(
        response.schema_version,
        AgentResponse::CURRENT_SCHEMA_VERSION
    );
    let response =
        parsed(parser().parse(r#"{"actions":null,"messages":null,"schemaVersion":null}"#));
    assert!(response.actions.is_empty() && response.messages.is_empty());
    // A newer schema version is preserved, not rejected.
    assert_eq!(
        parsed(parser().parse(r#"{"schemaVersion":7}"#)).schema_version,
        7
    );
}

// ---- ambiguity / garbage / size rejections -------------------------------------

#[test]
fn multiple_top_level_objects_rejected_as_ambiguous() {
    let text = "{ \"actions\": [ { \"type\": \"Hold\" } ] }\n\
                { \"actions\": [ { \"type\": \"Explore\", \"targetSystem\": \"sys-2\" } ] }";
    assert_eq!(
        rejected(parser().parse(text)),
        ParseRejectionCode::Ambiguous
    );
}

#[test]
fn top_level_array_rejected_as_ambiguous() {
    let text = "[ { \"actions\": [ { \"type\": \"Hold\" } ] } ]";
    assert_eq!(
        rejected(parser().parse(text)),
        ParseRejectionCode::Ambiguous
    );
}

#[test]
fn pure_prose_rejected_as_no_json() {
    assert_eq!(
        rejected(parser().parse("I think I will just wait.")),
        ParseRejectionCode::NoJson
    );
}

#[test]
fn empty_output_rejected() {
    assert_eq!(rejected(parser().parse("   ")), ParseRejectionCode::NoJson);
    assert_eq!(rejected(parser().parse("")), ParseRejectionCode::NoJson);
}

#[test]
fn unbalanced_braces_rejected_as_malformed() {
    assert_eq!(
        rejected(parser().parse("{ \"actions\": [ { \"type\": ")),
        ParseRejectionCode::MalformedJson
    );
}

#[test]
fn broken_syntax_inside_balanced_object_rejected_as_malformed() {
    assert_eq!(
        rejected(parser().parse("{ \"actions\": [ , ] }")),
        ParseRejectionCode::MalformedJson
    );
}

#[test]
fn oversized_raw_payload_rejected() {
    let tiny = AgentResponseParser::with_limits(ParserLimits {
        max_raw_bytes: 32,
        ..ParserLimits::default()
    });
    let big = "{ \"actions\": [ { \"type\": \"Hold\" }, { \"type\": \"Hold\" } ] }";
    assert_eq!(rejected(tiny.parse(big)), ParseRejectionCode::Oversized);
    assert_eq!(
        rejected(tiny.parse_bytes(big.as_bytes())),
        ParseRejectionCode::Oversized
    );
}

#[test]
fn default_limits_match_the_documented_bounds() {
    let limits = ParserLimits::default();
    assert_eq!(limits.max_raw_bytes, 64 * 1024);
    assert_eq!(limits.max_string_bytes, 32 * 1024);
    assert_eq!(limits.max_nesting_depth, 32);
    assert_eq!(limits.max_number_len, 100);
    assert_eq!(limits.max_actions, 64);
    assert_eq!(limits.max_messages, 64);
    assert_eq!(parser().limits(), limits);
}

#[test]
fn oversized_string_nesting_and_number_rejected() {
    let long_string = format!(
        "{{\"actions\":[{{\"type\":\"BuildFleet\",\"system\":\"s\",\"shipSpec\":\"{}\"}}]}}",
        "x".repeat(33 * 1024)
    );
    assert_eq!(
        rejected(parser().parse(&long_string)),
        ParseRejectionCode::Oversized
    );

    let deep = format!("{{\"a\":{}1{}}}", "[".repeat(40), "]".repeat(40));
    assert_eq!(
        rejected(parser().parse(&deep)),
        ParseRejectionCode::Oversized
    );

    let long_number = format!("{{\"schemaVersion\":{}}}", "9".repeat(200));
    assert_eq!(
        rejected(parser().parse(&long_number)),
        ParseRejectionCode::Oversized
    );
}

#[test]
fn too_many_actions_rejected() {
    let capped = AgentResponseParser::with_limits(ParserLimits {
        max_actions: 2,
        ..ParserLimits::default()
    });
    let text = "{ \"actions\": [ { \"type\": \"Hold\" }, { \"type\": \"Hold\" }, { \"type\": \"Hold\" } ] }";
    assert_eq!(
        rejected(capped.parse(text)),
        ParseRejectionCode::TooManyElements
    );
    let at_cap = "{ \"actions\": [ { \"type\": \"Hold\" }, { \"type\": \"Hold\" } ] }";
    assert_eq!(parsed(capped.parse(at_cap)).actions.len(), 2);
}

#[test]
fn too_many_messages_rejected() {
    let capped = AgentResponseParser::with_limits(ParserLimits {
        max_messages: 1,
        ..ParserLimits::default()
    });
    let text = r#"{ "messages": [ {"to":"a","text":"1"}, {"to":"b","text":"2"} ] }"#;
    assert_eq!(
        rejected(capped.parse(text)),
        ParseRejectionCode::TooManyElements
    );
}

#[test]
fn message_text_is_truncated_at_the_cap_not_rejected() {
    let capped = AgentResponseParser::with_limits(ParserLimits {
        max_message_chars: 5,
        ..ParserLimits::default()
    });
    let text = r#"{
        "messages": [ {"to":"b","text":"ééééééé"}, {"to":"c","text":"short"} ],
        "actions": [ {"type":"SendMessage","to":"b","text":"0123456789"} ]
    }"#;
    let response = parsed(capped.parse(text));
    assert_eq!(response.messages[0].text, "ééééé…");
    assert_eq!(response.messages[1].text, "short");
    assert!(matches!(&response.actions[0], Action::SendMessage { text, .. } if text == "01234…"));
}

// ---- per-action isolation ---------------------------------------------------------

#[test]
fn unknown_action_variant_degrades_to_sentinel_not_rejection() {
    let text = r#"
        { "actions": [
          { "type": "Explore", "targetSystem": "sys-1" },
          { "type": "WarpJump", "vector": [1,2,3] },
          { "type": "Hold" }
        ] }
    "#;
    let response = parsed(parser().parse(text));
    assert_eq!(response.actions.len(), 3);
    assert!(matches!(response.actions[0], Action::Explore { .. }));
    assert_eq!(unknown_label(&response.actions[1]), "WarpJump");
    assert!(matches!(response.actions[2], Action::Hold {}));
}

#[test]
fn malformed_nested_target_kind_isolated_to_sentinel_not_whole_batch() {
    let text = r#"
        { "actions": [
          { "type": "Build", "planet": "p-1", "slot": 0, "buildingType": "MINE" },
          { "type": "Attack", "fleet": "f-1", "target": { "kind": "blackhole" } },
          { "type": "Hold" }
        ] }
    "#;
    let response = parsed(parser().parse(text));
    assert_eq!(response.actions.len(), 3);
    assert!(matches!(response.actions[0], Action::Build { .. }));
    assert_eq!(
        unknown_label(&response.actions[1]),
        "Attack",
        "the offending type label is preserved for diagnostics"
    );
    assert!(matches!(response.actions[2], Action::Hold {}));
}

#[test]
fn malformed_known_actions_are_never_guessed_into_another_action() {
    let text = r#"
        { "actions": [
          { "type": "Build", "planet": "p-1", "slot": -1, "buildingType": "MINE" },
          { "type": "Build", "planet": "p-1", "slot": 0, "buildingType": "DEATH_STAR" },
          { "type": "Explore" },
          { "type": "Explore", "targetSystem": "s", "cheat": true },
          { "type": "explore", "targetSystem": "s" },
          { "targetSystem": "s" },
          { "type": 7 },
          "Hold",
          42,
          null,
          [ { "type": "Hold" } ]
        ] }
    "#;
    let response = parsed(parser().parse(text));
    let labels: Vec<_> = response.actions.iter().map(unknown_label).collect();
    assert_eq!(
        labels,
        [
            "Build",
            "Build",
            "Explore",
            "Explore",
            "explore",
            UNKNOWN_TYPE_LABEL,
            UNKNOWN_TYPE_LABEL,
            NON_OBJECT_LABEL,
            NON_OBJECT_LABEL,
            NON_OBJECT_LABEL,
            NON_OBJECT_LABEL,
        ]
    );
}

#[test]
fn unknown_type_label_is_bounded() {
    let text = format!(
        r#"{{ "actions": [ {{ "type": "{}" }} ] }}"#,
        "Z".repeat(5000)
    );
    let response = parsed(parser().parse(&text));
    assert_eq!(
        unknown_label(&response.actions[0]).chars().count(),
        MAX_UNKNOWN_LABEL_CHARS
    );
}

// ---- malformed top-level shape vs. per-action isolation ------------------------------

#[test]
fn actions_not_an_array_is_top_level_shape_reject() {
    assert_eq!(
        rejected(parser().parse("{ \"actions\": \"Hold\" }")),
        ParseRejectionCode::ShapeInvalid
    );
    assert_eq!(
        rejected(parser().parse("{ \"messages\": {} }")),
        ParseRejectionCode::ShapeInvalid
    );
}

#[test]
fn malformed_message_entry_is_top_level_shape_reject() {
    // A message with no recipient cannot be delivered: there is no inert sentinel.
    let text = "{ \"messages\": [ { \"text\": \"no recipient\" } ], \
                \"actions\": [ { \"type\": \"Hold\" } ] }";
    assert_eq!(
        rejected(parser().parse(text)),
        ParseRejectionCode::ShapeInvalid
    );
    let blank_recipient = r#"{ "messages": [ { "to": "  ", "text": "x" } ] }"#;
    assert_eq!(
        rejected(parser().parse(blank_recipient)),
        ParseRejectionCode::ShapeInvalid
    );
}

#[test]
fn bad_schema_version_is_shape_invalid() {
    for text in [
        r#"{ "schemaVersion": "not-an-int" }"#,
        r#"{ "schemaVersion": -1 }"#,
        r#"{ "schemaVersion": 1.5 }"#,
        r#"{ "schemaVersion": 99999999999 }"#,
    ] {
        assert_eq!(
            rejected(parser().parse(text)),
            ParseRejectionCode::ShapeInvalid,
            "{text}"
        );
    }
}

// ---- never trust the model's self-report -----------------------------------------

#[test]
fn self_reported_valid_but_actually_invalid_is_not_trusted() {
    let text = r#"
        {
          "valid": true,
          "actions": [
            { "type": "Attack", "fleet": "f-1", "target": { "kind": "totally-legit" } }
          ]
        }
    "#;
    let response = parsed(parser().parse(text));
    assert_eq!(response.actions.len(), 1);
    assert_eq!(
        unknown_label(&response.actions[0]),
        "Attack",
        "self-reported validity must not promote a malformed action"
    );
}

// ---- result-shape sanity ----------------------------------------------------------

#[test]
fn parse_never_panics_on_hostile_input() {
    let nasties = [
        "",
        "}{",
        "{ \"actions\": [ { \"type\": ",
        "null",
        "42",
        "[[[[",
        "{ \"schemaVersion\": \"not-an-int\" }",
        "```",
        "``````",
        "```json",
        "\"",
        "{\"\\",
        "{\"a\":\"\\u12\"}",
        "{\"actions\":[{\"type\":\"Hold\"}]",
        "\u{0}\u{0}{}\u{0}",
        "{\"actions\":[{\"type\":\"MoveFleet\",\"fleet\":\"f\",\"path\":[null],\"destination\":\"\"}]",
    ];
    for nasty in nasties {
        let result = parser().parse(nasty);
        assert!(
            !result.is_parsed() || nasty.contains("{}"),
            "expected a rejection (not a panic) for: {nasty:?} -> {result:?}"
        );
    }
}

#[test]
fn rejection_accessors() {
    let result = ParseResult::rejected(ParseRejectionCode::NoJson, "");
    assert_eq!(result.code(), Some(ParseRejectionCode::NoJson));
    assert!(!result.is_parsed());
    assert_eq!(result.into_response(), None);

    let ok = parser().parse("{}");
    assert!(ok.is_parsed());
    assert_eq!(ok.code(), None);
    assert!(ok.into_response().is_some());

    let names: Vec<_> = ParseRejectionCode::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(
        names,
        [
            "OVERSIZED",
            "NO_JSON",
            "MALFORMED_JSON",
            "AMBIGUOUS",
            "SHAPE_INVALID",
            "TOO_MANY_ELEMENTS"
        ]
    );
}

// ---- fuzz-ish: arbitrary bytes and mutated documents never panic ------------------

/// A tiny deterministic generator (xorshift64*), so failures reproduce.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn random_bytes_never_panic() {
    let parser = parser();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..4000 {
        let len = rng.below(300);
        let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = parser.parse_bytes(&bytes);
    }
}

#[test]
fn random_json_shaped_noise_never_panics() {
    // Bytes drawn from the JSON structural alphabet reach much deeper into the
    // scanner and the binder than uniform noise does.
    const ALPHABET: &[u8] = b"{}[]\":,\\ \n`0123456789.-eEtruefalsnTypHold\xc3\xa9\xf0\x9f";
    let parser = parser();
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    for _ in 0..6000 {
        let len = rng.below(200);
        let bytes: Vec<u8> = (0..len)
            .map(|_| ALPHABET[rng.below(ALPHABET.len())])
            .collect();
        let _ = parser.parse_bytes(&bytes);
    }
}

#[test]
fn mutated_valid_documents_never_panic_and_never_invent_actions() {
    let seed = r#"{"schemaVersion":1,"messages":[{"to":"faction-b","text":"hi"}],"actions":[{"type":"Build","planet":"p-1","slot":0,"buildingType":"MINE"},{"type":"Attack","fleet":"f-1","target":{"kind":"system","system":"s-9"}},{"type":"ProposeTrade","to":"faction-b","give":{"energy":1.5},"receive":{"food":2},"expiresIn":3},{"type":"Hold"}]}"#;
    let parser = parser();
    let mut rng = Rng(0x0123_4567_89AB_CDEF);
    for _ in 0..6000 {
        let mut bytes = seed.as_bytes().to_vec();
        for _ in 0..=rng.below(4) {
            let at = rng.below(bytes.len());
            match rng.below(3) {
                0 => bytes[at] = rng.next() as u8,
                1 => {
                    bytes.remove(at);
                }
                _ => bytes.insert(at, b"{}[]\",:\\"[rng.below(8)]),
            }
        }
        if let ParseResult::Parsed(response) = parser.parse_bytes(&bytes) {
            // Whatever survived is within the caps and is a closed-set action or
            // the inert sentinel — nothing else can come out of the parser.
            assert!(response.actions.len() <= ParserLimits::default().max_actions);
            for action in &response.actions {
                let known = Action::KNOWN_TYPES.contains(&action.type_name());
                assert!(known || matches!(action, Action::Unknown { .. }));
            }
        }
    }
}

/// Regression (security review, finding 3): a recipient id had no length bound, so a model
/// could address megabytes of "faction id" that the orchestrator then carried around.
#[test]
fn a_message_to_an_absurdly_long_recipient_is_dropped_not_carried() {
    let parser = AgentResponseParser::default();
    let long = "f".repeat(parser.limits().max_recipient_bytes + 1);
    let raw = serde_json::json!({
        "schemaVersion": 1,
        "messages": [
            { "to": long, "text": "hello" },
            { "to": "faction-2", "text": "hello" }
        ],
        "actions": [
            { "type": "SendMessage", "to": long, "text": "hello" },
            { "type": "SendMessage", "to": "faction-2", "text": "hello" }
        ]
    })
    .to_string();
    let ParseResult::Parsed(response) = parser.parse(&raw) else {
        panic!("a long recipient must not cost the faction its answer");
    };
    assert_eq!(response.messages.len(), 1);
    assert_eq!(response.messages[0].to.as_str(), "faction-2");
    assert!(matches!(response.actions[0], Action::Unknown { .. }));
    assert!(matches!(response.actions[1], Action::SendMessage { .. }));
}
