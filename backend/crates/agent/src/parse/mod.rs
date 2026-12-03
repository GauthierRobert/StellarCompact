//! The untrusted-text boundary: coerces a raw model completion into a typed,
//! shape-valid [`AgentResponse`] or rejects it.
//!
//! Everything downstream may assume it received the closed
//! [`Action`] set, because this stage either produced it or returned a
//! [`ParseResult::Rejected`]. It never panics on hostile input and never reads a
//! model's self-reported validity.
//!
//! # Pipeline
//! 1. **Raw-size bound** ([`ParseRejectionCode::Oversized`]) before any parsing.
//! 2. **BOM / fence strip and extraction.** Tolerates a byte-order mark, a
//!    markdown code fence and prose around the JSON, then locates the top-level
//!    object by string-aware brace scanning. No object ⇒ `NO_JSON`; a second
//!    top-level value or a top-level array ⇒ `AMBIGUOUS` (never silently pick
//!    one). The same scan enforces the nesting, string and number caps.
//! 3. **Tree parse** with `serde_json` (`MALFORMED_JSON` on a syntax error).
//! 4. **Bind** the top-level shape (`SHAPE_INVALID`, `TOO_MANY_ELEMENTS`), each
//!    action in isolation: an unknown `type`, or a known type with a malformed
//!    payload, becomes the inert [`Action::Unknown`] sentinel carrying only the
//!    type label — it is never guessed into another action, and the validation
//!    loop always rejects it — while its siblings survive.

mod scan;

use serde_json::Value;
use stellar_engine::action::{Action, AgentResponse, Message, UNKNOWN_TYPE_LABEL};

pub use scan::strip_code_fences;

/// Label of the sentinel produced for an `actions[]` element that is not an object.
pub const NON_OBJECT_LABEL: &str = "<non-object>";

/// Maximum length, in characters, of the type label an [`Action::Unknown`]
/// sentinel keeps.
pub const MAX_UNKNOWN_LABEL_CHARS: usize = 64;

/// The closed set of reasons a completion is rejected outright, before any
/// engine-rule validation.
///
/// A closed code — not free text — is what feeds the re-prompt, so hostile model
/// output can never be echoed into the next prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParseRejectionCode {
    /// A raw-resource bound was exceeded (document size, string length, nesting
    /// depth, number length).
    Oversized,
    /// No JSON object could be located (empty, or pure prose).
    NoJson,
    /// The located text is not well-formed JSON.
    MalformedJson,
    /// More than one top-level JSON value, or a top-level array.
    Ambiguous,
    /// One well-formed object that does not bind to the `AgentResponse` shape
    /// (a malformed *top-level* response; a bad nested action is isolated instead).
    ShapeInvalid,
    /// Too many `actions` or `messages` entries.
    TooManyElements,
}

impl ParseRejectionCode {
    /// Every code.
    pub const ALL: [Self; 6] = [
        Self::Oversized,
        Self::NoJson,
        Self::MalformedJson,
        Self::Ambiguous,
        Self::ShapeInvalid,
        Self::TooManyElements,
    ];

    /// The stable name (`OVERSIZED`, `NO_JSON`, …) used in re-prompts and metrics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Oversized => "OVERSIZED",
            Self::NoJson => "NO_JSON",
            Self::MalformedJson => "MALFORMED_JSON",
            Self::Ambiguous => "AMBIGUOUS",
            Self::ShapeInvalid => "SHAPE_INVALID",
            Self::TooManyElements => "TOO_MANY_ELEMENTS",
        }
    }
}

impl std::fmt::Display for ParseRejectionCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The outcome of the parse stage.
///
/// A [`ParseResult::Parsed`] response is shape-valid only: its actions are not
/// yet engine-validated and may contain [`Action::Unknown`] sentinels.
#[derive(Debug, Clone, PartialEq)]
#[must_use]
pub enum ParseResult {
    /// A response was coerced out of the text.
    Parsed(AgentResponse),
    /// The text is not a usable response.
    Rejected {
        /// The closed, actor-safe reason.
        code: ParseRejectionCode,
        /// A short diagnostic for server logs ONLY. It may describe the hostile
        /// input and must never be echoed into a prompt.
        detail: String,
    },
}

impl ParseResult {
    /// A rejection.
    pub fn rejected(code: ParseRejectionCode, detail: impl Into<String>) -> Self {
        Self::Rejected {
            code,
            detail: detail.into(),
        }
    }

    /// True iff a response was parsed.
    #[must_use]
    pub const fn is_parsed(&self) -> bool {
        matches!(self, Self::Parsed(_))
    }

    /// The rejection code, if rejected.
    #[must_use]
    pub const fn code(&self) -> Option<ParseRejectionCode> {
        match self {
            Self::Parsed(_) => None,
            Self::Rejected { code, .. } => Some(*code),
        }
    }

    /// The parsed response, if any.
    #[must_use]
    pub fn into_response(self) -> Option<AgentResponse> {
        match self {
            Self::Parsed(response) => Some(response),
            Self::Rejected { .. } => None,
        }
    }
}

/// Resource bounds applied to one completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParserLimits {
    /// Maximum size of the raw completion, in bytes.
    pub max_raw_bytes: usize,
    /// Maximum size of any one JSON string (as written, escapes included), in bytes.
    pub max_string_bytes: usize,
    /// Maximum nesting depth of objects and arrays.
    pub max_nesting_depth: usize,
    /// Maximum length of a number literal, in bytes.
    pub max_number_len: usize,
    /// Maximum `actions[]` length.
    pub max_actions: usize,
    /// Maximum `messages[]` length.
    pub max_messages: usize,
    /// Maximum length, in characters, of a message text (`messages[].text` and
    /// `SendMessage.text`). Longer text is truncated, not rejected: a chatty
    /// diplomat should not cost the faction its one re-prompt.
    pub max_message_chars: usize,
    /// Maximum length, in bytes, of a message recipient id (`messages[].to` and
    /// `SendMessage.to`). Real faction ids are short; a message addressed to anything
    /// longer cannot be delivered and is dropped (a `SendMessage` becomes the inert
    /// sentinel) rather than carried around.
    pub max_recipient_bytes: usize,
}

impl Default for ParserLimits {
    fn default() -> Self {
        Self {
            max_raw_bytes: 64 * 1024,
            max_string_bytes: 32 * 1024,
            max_nesting_depth: 32,
            max_number_len: 100,
            max_actions: 64,
            max_messages: 64,
            max_message_chars: 1000,
            max_recipient_bytes: 64,
        }
    }
}

/// Parses model completions. Stateless and cheap to copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AgentResponseParser {
    limits: ParserLimits,
}

impl AgentResponseParser {
    /// A parser with the default bounds.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A parser with explicit bounds.
    #[must_use]
    pub const fn with_limits(limits: ParserLimits) -> Self {
        Self { limits }
    }

    /// The bounds in force.
    #[must_use]
    pub const fn limits(&self) -> ParserLimits {
        self.limits
    }

    /// Coerces raw model output into an [`AgentResponse`], or rejects it. Never
    /// panics, whatever the input.
    pub fn parse(&self, raw: &str) -> ParseResult {
        if raw.len() > self.limits.max_raw_bytes {
            return ParseResult::rejected(
                ParseRejectionCode::Oversized,
                format!("raw length {} > {}", raw.len(), self.limits.max_raw_bytes),
            );
        }
        let text = raw.trim_start_matches('\u{feff}');
        if text.trim().is_empty() {
            return ParseResult::rejected(ParseRejectionCode::NoJson, "empty output");
        }

        let defenced = strip_code_fences(text);
        let json = match scan::extract_single_object(defenced, &self.limits) {
            Ok(json) => json,
            Err((code, detail)) => return ParseResult::rejected(code, detail),
        };

        let root: Value = match serde_json::from_str(json) {
            Ok(root) => root,
            Err(error) => {
                return ParseResult::rejected(
                    ParseRejectionCode::MalformedJson,
                    clip(&error.to_string()),
                );
            }
        };
        let Value::Object(root) = root else {
            return ParseResult::rejected(
                ParseRejectionCode::ShapeInvalid,
                "top-level value is not a JSON object",
            );
        };
        self.bind(root)
    }

    /// Like [`Self::parse`] for raw bytes: invalid UTF-8 is replaced, never fatal.
    pub fn parse_bytes(&self, raw: &[u8]) -> ParseResult {
        if raw.len() > self.limits.max_raw_bytes {
            return ParseResult::rejected(
                ParseRejectionCode::Oversized,
                format!("raw length {} > {}", raw.len(), self.limits.max_raw_bytes),
            );
        }
        self.parse(&String::from_utf8_lossy(raw))
    }

    fn bind(&self, mut root: serde_json::Map<String, Value>) -> ParseResult {
        // schemaVersion: optional; a non-negative integer when present.
        let schema_version = match root.remove("schemaVersion") {
            None | Some(Value::Null) => AgentResponse::CURRENT_SCHEMA_VERSION,
            Some(value) => match value.as_i64().map(i32::try_from) {
                Some(Ok(version)) if version >= 0 => version,
                _ => {
                    return ParseResult::rejected(
                        ParseRejectionCode::ShapeInvalid,
                        "schemaVersion is not a non-negative integer",
                    );
                }
            },
        };

        // actions[]: optional; an array when present.
        let actions = match root.remove("actions") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(elements)) => {
                if elements.len() > self.limits.max_actions {
                    return ParseResult::rejected(
                        ParseRejectionCode::TooManyElements,
                        format!(
                            "actions length {} > {}",
                            elements.len(),
                            self.limits.max_actions
                        ),
                    );
                }
                elements
                    .into_iter()
                    .map(|element| self.parse_action_isolated(element))
                    .collect()
            }
            Some(_) => {
                return ParseResult::rejected(
                    ParseRejectionCode::ShapeInvalid,
                    "actions is not a JSON array",
                );
            }
        };

        // messages[]: optional; an array of well-formed messages when present. A
        // message has no inert sentinel (no recipient ⇒ not deliverable), so a
        // malformed one is a malformed top-level shape.
        let messages = match root.remove("messages") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(elements)) => {
                if elements.len() > self.limits.max_messages {
                    return ParseResult::rejected(
                        ParseRejectionCode::TooManyElements,
                        format!(
                            "messages length {} > {}",
                            elements.len(),
                            self.limits.max_messages
                        ),
                    );
                }
                let mut messages = Vec::with_capacity(elements.len());
                for element in elements {
                    match serde_json::from_value::<Message>(element) {
                        Ok(message)
                            if message.to.as_str().len() > self.limits.max_recipient_bytes => {}
                        Ok(mut message) => {
                            self.cap_text(&mut message.text);
                            messages.push(message);
                        }
                        Err(error) => {
                            return ParseResult::rejected(
                                ParseRejectionCode::ShapeInvalid,
                                format!("malformed message entry: {}", clip(&error.to_string())),
                            );
                        }
                    }
                }
                messages
            }
            Some(_) => {
                return ParseResult::rejected(
                    ParseRejectionCode::ShapeInvalid,
                    "messages is not a JSON array",
                );
            }
        };

        // Any other top-level key (a self-reported `"valid": true`, …) is dropped
        // unread: shape alone decides.
        ParseResult::Parsed(AgentResponse {
            messages,
            actions,
            schema_version,
        })
    }

    /// Parses one `actions[]` element, never failing: anything that is not a
    /// well-formed known action becomes the inert sentinel, keeping only the
    /// offending type label for diagnostics.
    fn parse_action_isolated(&self, element: Value) -> Action {
        let Value::Object(object) = &element else {
            return Action::unknown(NON_OBJECT_LABEL);
        };
        let label = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(UNKNOWN_TYPE_LABEL)
            .to_owned();
        match serde_json::from_value::<Action>(element) {
            Ok(Action::SendMessage { to, .. })
                if to.as_str().len() > self.limits.max_recipient_bytes =>
            {
                Action::unknown(clip_label(&label))
            }
            Ok(Action::SendMessage { to, mut text }) => {
                self.cap_text(&mut text);
                Action::SendMessage { to, text }
            }
            // The engine keeps an unrecognised label verbatim; bound it here.
            Ok(Action::Unknown { type_name }) => Action::unknown(clip_label(&type_name)),
            Ok(action) => action,
            Err(_) => Action::unknown(clip_label(&label)),
        }
    }

    fn cap_text(&self, text: &mut String) {
        if let Some((end, _)) = text.char_indices().nth(self.limits.max_message_chars) {
            text.truncate(end);
            text.push('…');
        }
    }
}

/// Bounds a diagnostic string; it is for server logs, never for prompts.
fn clip(text: &str) -> String {
    const MAX: usize = 200;
    match text.char_indices().nth(MAX) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

/// Bounds the type label kept in an [`Action::Unknown`] sentinel.
fn clip_label(label: &str) -> &str {
    match label.char_indices().nth(MAX_UNKNOWN_LABEL_CHARS) {
        Some((end, _)) => &label[..end],
        None => label,
    }
}
