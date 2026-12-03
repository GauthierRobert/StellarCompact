//! Sovereign display names: the one place a name typed by a seat owner is validated,
//! normalised and reduced to its comparison key.
//!
//! A display name is **untrusted text shown to everyone** (standings, event copy, overlay
//! legends, replay). It is presentation metadata only: it is stored beside the Sovereign
//! configuration, never enters the engine state or its hash, and is never put into any
//! agent's `WorldView` or prompt (`docs/specs/agent-io-schema.md` — *Display names*).
//!
//! Rules (`docs/specs/rest-api.md` — *Sovereign display names*):
//!
//! * control, format, bidirectional, zero-width and blank-rendering characters are refused
//!   outright, before anything else looks at the text;
//! * the text is NFKC-normalised (full-width and other compatibility forms fold onto their
//!   plain equivalents), trimmed, and runs of spaces collapse to one;
//! * what remains may contain only letters, digits, space, `-` and `'`, at least one letter
//!   or digit, and is [`MIN_CHARS`]..=[`MAX_CHARS`] characters long;
//! * it may not contain a reserved word (`names.reserved_words`) as a whole word, or be one
//!   when its separators are removed;
//! * it may not look like a default seat name (`Sovereign-N`) or a seat id (`faction-N`) —
//!   except a seat's own default, which simply clears the name;
//! * its comparison [`key`](ValidName::key) is unique within a match.
//!
//! The comparison key is the lower-cased name with separators removed and a small table of
//! look-alike letters folded onto Latin, so `Red Fleet`, `red-fleet` and `REDFLEET` are one
//! name and the commonest Cyrillic/Greek homoglyphs cannot dress up as another seat. That
//! table is deliberately small: it is a best effort, not the Unicode confusables data.

use unicode_normalization::UnicodeNormalization;

/// Fewest characters of a display name.
pub const MIN_CHARS: usize = 3;
/// Most characters of a display name.
pub const MAX_CHARS: usize = 24;
/// Longest raw input looked at (bytes); anything longer is refused unread.
const MAX_RAW_BYTES: usize = 256;

/// Why a display name was refused. The messages are client-facing and never echo the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    /// Fewer than [`MIN_CHARS`] characters.
    #[error("a display name needs at least 3 characters")]
    TooShort,
    /// More than [`MAX_CHARS`] characters.
    #[error("a display name can have at most 24 characters")]
    TooLong,
    /// A control, format, bidirectional, zero-width or blank-rendering character.
    #[error("a display name cannot contain control, invisible or text-direction characters")]
    Invisible,
    /// Anything other than letters, digits, space, `-` and `'`.
    #[error("a display name can only contain letters, digits, spaces, hyphens and apostrophes")]
    Character,
    /// No letter or digit at all.
    #[error("a display name needs at least one letter or digit")]
    NoLetter,
    /// It contains a reserved word.
    #[error("that display name contains a reserved word")]
    Reserved,
    /// It looks like the default name or the id of a seat.
    #[error("a display name cannot look like a default seat name")]
    ImitatesDefault,
    /// Another seat of the match has it.
    #[error("that display name is already taken in this match")]
    Taken,
}

impl NameError {
    /// A stable machine-readable code (the client maps it onto its own wording).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::TooShort => "too_short",
            Self::TooLong => "too_long",
            Self::Invisible => "invisible_character",
            Self::Character => "character",
            Self::NoLetter => "no_letter",
            Self::Reserved => "reserved",
            Self::ImitatesDefault => "imitates_default",
            Self::Taken => "taken",
        }
    }
}

/// A display name that passed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidName {
    /// The normalised name, as stored and shown.
    pub name: String,
    /// Its comparison key (unique within a match).
    pub key: String,
}

/// The default display name of the seat with the 1-based `number`.
#[must_use]
pub fn default_name(number: usize) -> String {
    format!("Sovereign-{number}")
}

/// Characters that are never acceptable, whatever a later step would make of them: C0/C1
/// controls, format and bidirectional controls, zero-width characters, variation selectors,
/// tags, and letters that render as nothing (the Hangul fillers).
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'                  // soft hyphen
            | '\u{034F}'                // combining grapheme joiner
            | '\u{061C}'                // Arabic letter mark
            | '\u{115F}' | '\u{1160}'   // Hangul choseong / jungseong fillers
            | '\u{17B4}' | '\u{17B5}'   // Khmer inherent vowels (invisible)
            | '\u{180B}'..='\u{180F}'   // Mongolian variation selectors / vowel separator
            | '\u{200B}'..='\u{200F}'   // zero-width space/joiners, LRM, RLM
            | '\u{2028}'..='\u{202E}'   // line/paragraph separators, bidi embeddings/overrides
            | '\u{2060}'..='\u{206F}'   // word joiner, invisible operators, bidi isolates
            | '\u{2800}'                // braille blank
            | '\u{3164}'                // Hangul filler
            | '\u{FE00}'..='\u{FE0F}'   // variation selectors
            | '\u{FEFF}'                // zero-width no-break space / BOM
            | '\u{FFA0}'                // half-width Hangul filler
            | '\u{FFF0}'..='\u{FFFF}'   // specials (interlinear annotation, replacement)
            | '\u{1D173}'..='\u{1D17A}' // musical format controls
            | '\u{E0000}'..='\u{E0FFF}' // tags and variation selectors supplement
        )
}

/// Folds one lower-cased character onto the Latin letter or digit it is most easily
/// mistaken for. Small on purpose; see the module documentation.
fn fold_lookalike(c: char) -> char {
    match c {
        // Cyrillic
        'а' => 'a',
        'в' => 'b',
        'с' => 'c',
        'ԁ' => 'd',
        'е' | 'ё' | 'є' => 'e',
        'ғ' => 'f',
        'ԍ' => 'g',
        'һ' => 'h',
        'і' | 'ї' | 'ӏ' => 'i',
        'ј' => 'j',
        'к' => 'k',
        'м' => 'm',
        'н' => 'h',
        'о' => 'o',
        'р' => 'p',
        'ԛ' => 'q',
        'г' => 'r',
        'ѕ' => 's',
        'т' => 't',
        'ѵ' => 'v',
        'ԝ' => 'w',
        'х' => 'x',
        'у' => 'y',
        // Greek
        'α' => 'a',
        'β' => 'b',
        'ε' => 'e',
        'ι' => 'i',
        'κ' => 'k',
        'ν' => 'v',
        'ο' => 'o',
        'ρ' => 'p',
        'τ' => 't',
        'υ' => 'u',
        'χ' => 'x',
        // Armenian
        'ո' => 'n',
        'ս' => 'u',
        'օ' => 'o',
        // Latin letters that are another letter at a glance
        'ı' => 'i',
        'ſ' => 's',
        other => other,
    }
}

/// The comparison key of an already normalised name: lower-cased, separators removed,
/// look-alikes folded.
fn key_of(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .map(fold_lookalike)
        .collect()
}

/// Whether `key` is `stem` followed only by digits or by letters that pass for digits
/// (`Sovereign-l` reads as `Sovereign-1`). The bare stem counts too.
fn imitates(key: &str, stem: &str) -> bool {
    key.strip_prefix(stem).is_some_and(|rest| {
        rest.chars()
            .all(|c| c.is_numeric() || matches!(c, 'o' | 'l' | 'i'))
    })
}

/// Validates and normalises a display name typed by the owner of seat number `seat_number`
/// (1-based).
///
/// `Ok(None)` means "no custom name": the input is the seat's own default name.
///
/// # Errors
/// The first [`NameError`] the name runs into. Uniqueness is not checked here: compare
/// [`ValidName::key`] with the other seats' keys ([`taken`]).
pub fn validate(
    raw: &str,
    seat_number: usize,
    reserved_words: &[String],
) -> Result<Option<ValidName>, NameError> {
    if raw.len() > MAX_RAW_BYTES {
        return Err(NameError::TooLong);
    }
    if raw.chars().any(is_invisible) {
        return Err(NameError::Invisible);
    }
    // Compatibility forms (full-width letters, ligatures, no-break and other spaces) fold
    // onto their plain equivalents before the character rules look at the text.
    let normalised: String = raw.nfkc().collect();
    if normalised.chars().any(is_invisible) {
        return Err(NameError::Invisible);
    }
    let mut name = String::with_capacity(normalised.len());
    for word in normalised.split(' ').filter(|word| !word.is_empty()) {
        if !name.is_empty() {
            name.push(' ');
        }
        name.push_str(word);
    }
    if name
        .chars()
        .any(|c| !(c.is_alphanumeric() || matches!(c, ' ' | '-' | '\'')))
    {
        return Err(NameError::Character);
    }
    let length = name.chars().count();
    if length < MIN_CHARS {
        return Err(NameError::TooShort);
    }
    if length > MAX_CHARS {
        return Err(NameError::TooLong);
    }
    let key = key_of(&name);
    if key.is_empty() {
        return Err(NameError::NoLetter);
    }
    if name == default_name(seat_number) {
        return Ok(None);
    }
    if imitates(&key, "sovereign") || imitates(&key, "faction") {
        return Err(NameError::ImitatesDefault);
    }
    let words: Vec<String> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(key_of)
        .collect();
    if reserved_words.iter().any(|reserved| {
        let reserved = key_of(reserved);
        !reserved.is_empty() && (key == reserved || words.contains(&reserved))
    }) {
        return Err(NameError::Reserved);
    }
    Ok(Some(ValidName { name, key }))
}

/// The comparison key of a stored display name (`None` when it has no letter or digit —
/// which a stored name always has).
#[must_use]
pub fn stored_key(name: &str) -> Option<String> {
    let key = key_of(name);
    (!key.is_empty()).then_some(key)
}

/// Whether `key` is the name of one of `others` (the stored display names of the other
/// seats of the match).
#[must_use]
pub fn taken<'a>(key: &str, others: impl IntoIterator<Item = &'a str>) -> bool {
    others
        .into_iter()
        .any(|other| stored_key(other).as_deref() == Some(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reserved() -> Vec<String> {
        ["admin", "system", "stellar"].map(str::to_owned).to_vec()
    }

    fn check(raw: &str) -> Result<Option<ValidName>, NameError> {
        validate(raw, 1, &reserved())
    }

    fn name(raw: &str) -> String {
        check(raw).expect("valid").expect("a custom name").name
    }

    #[test]
    fn ordinary_names_in_any_script_are_accepted_and_normalised() {
        assert_eq!(name("  Iron   Concord "), "Iron Concord");
        assert_eq!(name("O'Neill-7"), "O'Neill-7");
        assert_eq!(name("Zoë"), "Zoë");
        assert_eq!(name("星際聯邦"), "星際聯邦");
        assert_eq!(name("Мир и Труд"), "Мир и Труд");
        assert_eq!(name("ａｂｃ"), "abc", "full-width forms fold (NFKC)");
        assert_eq!(
            name("Red\u{00A0}Fleet"),
            "Red Fleet",
            "a no-break space is a space"
        );
    }

    #[test]
    fn length_is_counted_in_characters_after_normalisation() {
        assert_eq!(check("ab"), Err(NameError::TooShort));
        assert_eq!(
            check(" a  b "),
            Ok(Some(ValidName {
                name: "a b".into(),
                key: "ab".into()
            }))
        );
        assert_eq!(check(""), Err(NameError::TooShort));
        assert_eq!(check("   "), Err(NameError::TooShort));
        let longest = "é".repeat(MAX_CHARS);
        assert_eq!(name(&longest), longest);
        assert_eq!(check(&"é".repeat(MAX_CHARS + 1)), Err(NameError::TooLong));
        assert_eq!(check(&"a".repeat(10_000)), Err(NameError::TooLong));
        assert_eq!(check("---"), Err(NameError::NoLetter));
    }

    #[test]
    fn control_bidi_and_zero_width_characters_are_refused() {
        for hostile in [
            "abc\ndef",
            "abc\tdef",
            "abc\u{0000}",
            "abc\u{001B}[31m",
            "abc\u{200B}def",
            "abc\u{200D}def",
            "abc\u{202E}fed",
            "\u{2066}abc\u{2069}",
            "abc\u{FEFF}",
            "abc\u{00AD}def",
            "ab\u{3164}cd",
            "abc\u{FE0F}",
            "abc\u{E0061}",
            "abc\u{2028}def",
        ] {
            assert_eq!(check(hostile), Err(NameError::Invisible), "{hostile:?}");
        }
    }

    #[test]
    fn punctuation_markup_and_symbols_are_refused() {
        for hostile in [
            "<script>",
            "a<b>c",
            "name & co",
            "\"quoted\"",
            "back`tick",
            "{{7*7}}",
            "a/b/c",
            "a\\b\\c",
            "name: value",
            "[system]",
            "a.b.c",
            "a_b_c",
            "emoji 🚀",
            "smart ’ quote",
            "abc \u{0301}x", // a combining mark with nothing to compose onto
        ] {
            let outcome = check(hostile);
            assert!(
                matches!(outcome, Err(NameError::Character | NameError::Reserved)),
                "{hostile:?}: {outcome:?}"
            );
        }
        // A decomposed letter composes and is fine.
        assert_eq!(name("Zoe\u{0308}"), "Zoë");
    }

    #[test]
    fn reserved_words_match_whole_words_and_the_squashed_name() {
        for hostile in [
            "Admin",
            "The ADMIN",
            "sys-tem",
            "S Y S T E M",
            "ａｄｍｉｎ",
            "аdmin",
        ] {
            assert_eq!(check(hostile), Err(NameError::Reserved), "{hostile:?}");
        }
        assert_eq!(name("Badminton"), "Badminton");
        assert_eq!(name("Ecosystems"), "Ecosystems");
        assert!(
            validate("Admin", 1, &[]).is_ok(),
            "the list is configuration"
        );
    }

    #[test]
    fn default_names_and_seat_ids_cannot_be_imitated() {
        for hostile in [
            "Sovereign-2",
            "sovereign 2",
            "SOVEREIGN2",
            "Sovereign",
            "Sovereign-l",
            "Sovereign-O1",
            "Ѕоvereign-2", // Cyrillic Ѕ and о
            "Ｓovereign-3",
            "Sovereign-٢",
            "faction-2",
            "Faction 1",
            "sovereign-1 ",
        ] {
            assert_eq!(
                check(hostile),
                Err(NameError::ImitatesDefault),
                "{hostile:?}"
            );
        }
        // The exact own default is the only accepted spelling, and means "no custom name".
        assert_eq!(
            check("Sovereign-1"),
            Ok(None),
            "a seat's own default clears the name"
        );
        assert_eq!(validate("Sovereign-2", 2, &reserved()), Ok(None));
        assert_eq!(name("Sovereignty"), "Sovereignty");
        assert_eq!(name("Sovereign Stars"), "Sovereign Stars");
    }

    #[test]
    fn keys_ignore_case_separators_and_common_lookalikes() {
        let key = |raw: &str| check(raw).expect("valid").expect("custom").key;
        assert_eq!(key("Red Fleet"), "redfleet");
        assert_eq!(key("red-fleet"), key("RED FLEET"));
        assert_eq!(key("REDFLEET"), key("Red'Fleet"));
        assert_eq!(key("Rеd Fleet"), key("Red Fleet"), "Cyrillic е");
        assert_ne!(key("Red Fleet"), key("Red Fleets"));
        assert!(taken(&key("red fleet"), ["Blue", "Red-Fleet"]));
        assert!(!taken(&key("red fleet"), ["Blue", "Green"]));
        assert_eq!(key("STRASSE"), "strasse");
        assert_eq!(key("İstanbul").chars().next(), Some('i'));
    }

    #[test]
    fn every_error_has_a_distinct_code_and_never_echoes_the_input() {
        let all = [
            NameError::TooShort,
            NameError::TooLong,
            NameError::Invisible,
            NameError::Character,
            NameError::NoLetter,
            NameError::Reserved,
            NameError::ImitatesDefault,
            NameError::Taken,
        ];
        let mut codes: Vec<&str> = all.iter().map(|e| e.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
    }
}
