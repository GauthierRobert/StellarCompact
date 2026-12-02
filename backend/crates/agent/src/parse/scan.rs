//! Raw-text handling: fence stripping and single-object extraction.

use super::{ParseRejectionCode, ParserLimits};

const FENCE: &str = "```";

/// Returns the body of a markdown code fence if `text` contains a balanced one
/// (language-tagged or bare), otherwise `text` trimmed. Prose outside an
/// unfenced object is handled by extraction, not here.
#[must_use]
pub fn strip_code_fences(text: &str) -> &str {
    let text = text.trim();
    let Some(first) = text.find(FENCE) else {
        return text;
    };
    let Some(last) = text.rfind(FENCE) else {
        return text;
    };
    if last == first {
        // A single marker is not a balanced fence; leave it to extraction.
        return text;
    }
    let mut start = first + FENCE.len();
    if start > last {
        // Overlapping markers ("`````"): nothing sensible between them.
        return text;
    }
    // Drop an optional language tag on the opening line ("json"). Anything that
    // is not a short alphanumeric token is real content and is kept.
    if let Some(newline) = text[start..last].find('\n') {
        let tag = text[start..start + newline].trim();
        if tag.chars().all(char::is_alphanumeric) {
            start += newline + 1;
        }
    }
    text[start..last].trim()
}

/// Locates exactly one top-level JSON object in `text`, tolerating prose before
/// and after it.
///
/// Brace depth is tracked with awareness of string literals and escapes, so a
/// brace inside a string does not confuse the counter. A second top-level object,
/// or any top-level array, makes the output ambiguous. The scan also enforces the
/// nesting, string-length and number-length caps, so the tree parser that runs
/// next only ever sees bounded input.
pub(super) fn extract_single_object<'a>(
    text: &'a str,
    limits: &ParserLimits,
) -> Result<&'a str, (ParseRejectionCode, String)> {
    let mut first: Option<(usize, usize)> = None;
    let mut second_top_level = false;

    let mut depth = 0usize; // open objects
    let mut nesting = 0usize; // open objects + arrays inside an object
    let mut object_start = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut string_len = 0usize;
    let mut number_len = 0usize;

    // Every byte matched below is ASCII, and no ASCII byte occurs inside a
    // multi-byte UTF-8 sequence, so the indices are always char boundaries.
    for (index, byte) in text.bytes().enumerate() {
        if in_string {
            string_len += 1;
            if string_len > limits.max_string_bytes {
                return Err(oversized("string longer than the cap"));
            }
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }

        if depth > 0 && matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E') {
            number_len += 1;
            if number_len > limits.max_number_len {
                return Err(oversized("number literal longer than the cap"));
            }
        } else {
            number_len = 0;
        }

        match byte {
            b'"' => {
                in_string = true;
                string_len = 0;
            }
            b'{' => {
                if depth == 0 {
                    if first.is_some() {
                        second_top_level = true;
                    }
                    object_start = index;
                    nesting = 0;
                }
                depth += 1;
                nesting += 1;
                if nesting > limits.max_nesting_depth {
                    return Err(oversized("nesting deeper than the cap"));
                }
            }
            b'}' if depth > 0 => {
                depth -= 1;
                nesting = nesting.saturating_sub(1);
                if depth == 0 && first.is_none() {
                    first = Some((object_start, index + 1));
                }
            }
            b'[' => {
                if depth == 0 {
                    // A top-level array: either a second value after the object,
                    // or the whole payload is an array of responses.
                    second_top_level = true;
                } else {
                    nesting += 1;
                    if nesting > limits.max_nesting_depth {
                        return Err(oversized("nesting deeper than the cap"));
                    }
                }
            }
            b']' if depth > 0 => nesting = nesting.saturating_sub(1),
            _ => {}
        }
    }

    if in_string || depth != 0 {
        return Err((
            ParseRejectionCode::MalformedJson,
            format!("unbalanced JSON (depth={depth}, inString={in_string})"),
        ));
    }
    let Some((start, end)) = first else {
        return Err((
            ParseRejectionCode::NoJson,
            "no top-level JSON object found".to_owned(),
        ));
    };
    if second_top_level {
        return Err((
            ParseRejectionCode::Ambiguous,
            "more than one top-level JSON value".to_owned(),
        ));
    }
    Ok(&text[start..end])
}

fn oversized(detail: &str) -> (ParseRejectionCode, String) {
    (ParseRejectionCode::Oversized, detail.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(text: &str) -> Result<&str, ParseRejectionCode> {
        extract_single_object(text, &ParserLimits::default()).map_err(|(code, _)| code)
    }

    #[test]
    fn fences_are_stripped() {
        assert_eq!(strip_code_fences("```json\n{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(strip_code_fences("```\n{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(strip_code_fences("  {\"a\":1}  "), "{\"a\":1}");
        // Prose around a fence is dropped with it.
        assert_eq!(
            strip_code_fences("Here you go:\n```JSON\n{\"a\":1}\n```\nBye"),
            "{\"a\":1}"
        );
        // Content on the opening line is not mistaken for a language tag.
        assert_eq!(strip_code_fences("```{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(strip_code_fences("``` {\"a\": 1}```"), "{\"a\": 1}");
    }

    #[test]
    fn unbalanced_or_degenerate_fences_are_left_alone() {
        assert_eq!(
            strip_code_fences("```json\n{\"a\":1}"),
            "```json\n{\"a\":1}"
        );
        assert_eq!(strip_code_fences("````"), "````");
        assert_eq!(strip_code_fences("`````"), "`````");
        assert_eq!(strip_code_fences("``````"), "");
    }

    #[test]
    fn extraction_finds_the_single_object() {
        assert_eq!(
            extract("x {\"a\":{\"b\":[1,{}]}} y"),
            Ok("{\"a\":{\"b\":[1,{}]}}")
        );
        assert_eq!(
            extract("{\"t\":\"} { \\\" [\"}"),
            Ok("{\"t\":\"} { \\\" [\"}")
        );
        assert_eq!(extract("héllo {\"é\":\"ü\"} wörld"), Ok("{\"é\":\"ü\"}"));
    }

    #[test]
    fn extraction_rejections() {
        assert_eq!(extract("no json"), Err(ParseRejectionCode::NoJson));
        assert_eq!(extract("[[[["), Err(ParseRejectionCode::NoJson));
        assert_eq!(extract("}{"), Err(ParseRejectionCode::MalformedJson));
        assert_eq!(
            extract("{\"a\":\"x"),
            Err(ParseRejectionCode::MalformedJson)
        );
        assert_eq!(extract("{} {}"), Err(ParseRejectionCode::Ambiguous));
        assert_eq!(extract("{} []"), Err(ParseRejectionCode::Ambiguous));
        assert_eq!(extract("[{}]"), Err(ParseRejectionCode::Ambiguous));
    }

    #[test]
    fn resource_caps_are_enforced_during_the_scan() {
        let limits = ParserLimits {
            max_string_bytes: 8,
            max_nesting_depth: 3,
            max_number_len: 5,
            ..ParserLimits::default()
        };
        let run = |text: &str| {
            extract_single_object(text, &limits)
                .map(|_| ())
                .map_err(|(code, _)| code)
        };

        assert_eq!(
            run("{\"a\":\"12345678\"}"),
            Err(ParseRejectionCode::Oversized)
        );
        assert!(run("{\"a\":\"1234567\"}").is_ok());

        assert!(run("{\"a\":[[1]]}").is_ok());
        assert_eq!(run("{\"a\":[[[1]]]}"), Err(ParseRejectionCode::Oversized));
        assert_eq!(
            run("{\"a\":{\"b\":{\"c\":{}}}}"),
            Err(ParseRejectionCode::Oversized)
        );
        // Depth is per object, not cumulative across siblings.
        assert!(run("{\"a\":[[1]],\"b\":[[2]],\"c\":{\"d\":{}}}").is_ok());

        assert!(run("{\"a\":12345}").is_ok());
        assert_eq!(run("{\"a\":123456}"), Err(ParseRejectionCode::Oversized));
        // Number runs in the surrounding prose are not JSON numbers.
        assert!(run("eeeeeeeeee 1234567890 {\"a\":1}").is_ok());
    }
}
