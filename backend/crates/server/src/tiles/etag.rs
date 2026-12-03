//! Strong validators for the immutable galaxy resources, and `If-None-Match` evaluation.
//!
//! A tile's validator is computed from its key `(gameSeed, level, x, y, schemaVersion)`, not
//! from its bytes. That is sound because the body is a pure function of exactly those inputs,
//! and it lets a conditional request be answered without generating (or even looking up) the
//! tile.
//!
//! A strong validator must differ between content codings of the same resource (RFC 9110
//! §8.8.1), so each coding gets its own tag: `"<hex>"`, `"<hex>-gzip"`, `"<hex>-br"`.
//! `If-None-Match` uses weak comparison (§13.1.2) and every coding of an address is equally
//! current forever, so a request matches when it names *any* of them.

use http::{HeaderMap, HeaderValue, header};
use stellar_galaxy::{GalaxyShape, GameSeed, StarId, TileAddress};

use super::encoding::Encoding;

const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

/// Domain separator so a system-detail tag can never equal a tile tag.
const SYSTEM_DOMAIN: u64 = 0x5359_5354_454D_0001;

/// Domain separator mixed (with the shape id) into the tag of a non-default-shape tile.
const SHAPE_DOMAIN: u64 = 0x5348_4150_4500_0000;

/// One SplitMix64-finaliser absorption step (order-sensitive).
const fn step(acc: u64, value: u64) -> u64 {
    let mut z = acc.wrapping_add(GOLDEN).wrapping_add(value);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The address-derived core of a resource's entity tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceTag(u64);

impl ResourceTag {
    /// The tag of the tile at `(seed, address)` under `schema_version`. The same mix as the
    /// retired Java `TileEtag`, so equal inputs give the equal hex.
    #[must_use]
    pub const fn tile(seed: GameSeed, address: TileAddress, schema_version: u32) -> Self {
        let mut h = GOLDEN;
        h = step(h, seed.to_bits());
        h = step(h, address.level() as u64);
        h = step(h, address.x());
        h = step(h, address.y());
        h = step(h, schema_version as u64);
        Self(h)
    }

    /// The tag of the tile at `(seed, shape, address)` under `schema_version`. The default
    /// shape (`small`) keeps the shape-less mix of [`Self::tile`]; every other shape absorbs
    /// its id, so the same `(seed, level, x, y)` never validates across shapes.
    #[must_use]
    pub const fn tile_in(
        seed: GameSeed,
        shape: GalaxyShape,
        address: TileAddress,
        schema_version: u32,
    ) -> Self {
        let base = Self::tile(seed, address, schema_version);
        if shape.id() == 0 {
            base
        } else {
            Self(step(base.0, SHAPE_DOMAIN | shape.id()))
        }
    }

    /// The tag of the procedural system detail of `(seed, star)` under `schema_version`.
    #[must_use]
    pub const fn system(seed: GameSeed, star: StarId, schema_version: u32) -> Self {
        let mut h = step(GOLDEN, SYSTEM_DOMAIN);
        h = step(h, seed.to_bits());
        h = step(h, star.to_bits());
        h = step(h, schema_version as u64);
        Self(h)
    }

    /// The quoted strong entity tag of this resource in `encoding`.
    #[must_use]
    pub fn entity_tag(self, encoding: Encoding) -> String {
        format!("\"{:x}{}\"", self.0, encoding.etag_suffix())
    }

    /// [`Self::entity_tag`] as a header value.
    #[must_use]
    pub fn header_value(self, encoding: Encoding) -> HeaderValue {
        // Lower-case hex, '-', letters and quotes are always a valid header value.
        HeaderValue::from_str(&self.entity_tag(encoding))
            .unwrap_or_else(|_| HeaderValue::from_static("\"0\""))
    }

    /// Whether `opaque` (the text between the quotes) names any coding of this resource.
    fn matches_opaque(self, opaque: &str) -> bool {
        Encoding::ALL.iter().any(|encoding| {
            opaque
                .strip_suffix(encoding.etag_suffix())
                .is_some_and(|hex| {
                    is_canonical_hex(hex) && u64::from_str_radix(hex, 16) == Ok(self.0)
                })
        })
    }

    /// Evaluates the request's `If-None-Match` against this resource: `true` means the
    /// client's copy is current and the answer is `304 Not Modified`.
    ///
    /// Handles `*`, comma-separated lists, repeated header lines and `W/` prefixes (weak
    /// comparison ignores them). A malformed header never matches.
    #[must_use]
    pub fn matches_if_none_match(self, headers: &HeaderMap) -> bool {
        headers
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|line| match parse_entity_tags(line) {
                Some(Condition::Any) => true,
                Some(Condition::Tags(tags)) => tags.iter().any(|tag| self.matches_opaque(tag)),
                None => false,
            })
    }
}

/// `{:x}` output: non-empty lower-case hex with no leading zero (so each tag has one spelling).
fn is_canonical_hex(hex: &str) -> bool {
    !hex.is_empty()
        && hex.len() <= 16
        && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && (hex == "0" || !hex.starts_with('0'))
}

/// A parsed `If-None-Match` field line.
#[derive(Debug, PartialEq, Eq)]
enum Condition<'a> {
    /// `*`
    Any,
    /// The opaque parts of the listed entity tags (weakness dropped).
    Tags(Vec<&'a str>),
}

/// Parses `"*" / #entity-tag` (RFC 9110 §8.8.3, §13.1.2). `None` if the line is malformed.
///
/// Splitting on commas is not enough: `etagc` admits a comma inside the quotes.
fn parse_entity_tags(line: &str) -> Option<Condition<'_>> {
    let line = line.trim_matches([' ', '\t']);
    if line == "*" {
        return Some(Condition::Any);
    }
    let mut tags = Vec::new();
    let mut rest = line;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        if rest.is_empty() {
            break;
        }
        let quoted = rest.strip_prefix("W/").unwrap_or(rest).strip_prefix('"')?;
        let end = quoted.find('"')?;
        let opaque = &quoted[..end];
        if !opaque
            .bytes()
            .all(|b| b == 0x21 || (0x23..=0x7E).contains(&b) || b >= 0x80)
        {
            return None;
        }
        tags.push(opaque);
        rest = quoted[end + 1..].trim_start_matches([' ', '\t']);
        if !rest.is_empty() && !rest.starts_with(',') {
            return None;
        }
    }
    (!tags.is_empty()).then_some(Condition::Tags(tags))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(seed: i64, level: u32, x: u64, y: u64, schema: u32) -> ResourceTag {
        ResourceTag::tile(
            GameSeed::new(seed),
            TileAddress::new(level, x, y).expect("valid address"),
            schema,
        )
    }

    fn if_none_match(lines: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append(
                header::IF_NONE_MATCH,
                HeaderValue::from_str(line).expect("header value"),
            );
        }
        headers
    }

    #[test]
    fn etag_is_deterministic_and_address_sensitive() {
        let base = tile(1, 3, 4, 4, 1);
        assert_eq!(base, tile(1, 3, 4, 4, 1));
        assert_ne!(base, tile(2, 3, 4, 4, 1));
        assert_ne!(base, tile(1, 3, 4, 5, 1));
        assert_ne!(base, tile(1, 3, 5, 4, 1));
        assert_ne!(base, tile(1, 4, 4, 4, 1));
        assert_ne!(base, tile(1, 3, 4, 4, 2), "schemaVersion bumps it");
        assert_ne!(tile(1, 3, 4, 5, 1), tile(1, 3, 5, 4, 1), "order-sensitive");
    }

    /// Golden vectors produced by the Java `TileEtag.of` (run on a JVM), including one whose
    /// hex has a leading zero nibble dropped, as `Long.toHexString` does.
    #[test]
    fn matches_the_java_tile_etag() {
        for (seed, level, x, y, schema, java) in [
            (42, 3, 4, 4, 2, "\"25f200d3adfcf30f\""),
            (-7, 20, 1_048_575, 0, 2, "\"e463ad4099b79ffb\""),
            (i64::MIN, 0, 0, 0, 1, "\"3f6c2d37640777c\""),
        ] {
            assert_eq!(
                tile(seed, level, x, y, schema).entity_tag(Encoding::Identity),
                java
            );
        }
    }

    #[test]
    fn entity_tags_are_quoted_strong_hex_and_differ_per_coding() {
        let tag = tile(7, 3, 4, 4, 2);
        let identity = tag.entity_tag(Encoding::Identity);
        let hex = identity.trim_matches('"');
        assert!(identity.starts_with('"') && identity.ends_with('"'));
        assert!(!hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(tag.entity_tag(Encoding::Gzip), format!("\"{hex}-gzip\""));
        assert_eq!(tag.entity_tag(Encoding::Brotli), format!("\"{hex}-br\""));
        assert_eq!(
            tag.header_value(Encoding::Brotli).to_str().ok(),
            Some(tag.entity_tag(Encoding::Brotli).as_str())
        );
    }

    #[test]
    fn system_tags_are_separate_from_tile_tags() {
        let seed = GameSeed::new(1);
        let a = ResourceTag::system(seed, StarId::new(5), 2);
        assert_eq!(a, ResourceTag::system(seed, StarId::new(5), 2));
        assert_ne!(a, ResourceTag::system(seed, StarId::new(6), 2));
        assert_ne!(a, ResourceTag::system(GameSeed::new(2), StarId::new(5), 2));
        assert_ne!(a, ResourceTag::system(seed, StarId::new(5), 3));
    }

    #[test]
    fn if_none_match_evaluation() {
        let tag = tile(7, 1, 0, 0, 2);
        let other = tile(8, 1, 0, 0, 2);
        let id = tag.entity_tag(Encoding::Identity);
        let gz = tag.entity_tag(Encoding::Gzip);
        let br = tag.entity_tag(Encoding::Brotli);
        let stale = other.entity_tag(Encoding::Identity);

        assert!(!tag.matches_if_none_match(&HeaderMap::new()));
        for matching in [
            vec![id.clone()],
            vec![gz.clone()],
            vec![br.clone()],
            vec!["*".to_owned()],
            vec![" * ".to_owned()],
            vec![format!("W/{id}")],
            vec![format!("{stale}, {br}")],
            vec![format!("{stale},W/{gz} ,\"x,y\"")],
            vec![format!("\"a,b\", {id}")],
            vec![stale.clone(), id.clone()],
        ] {
            let lines: Vec<&str> = matching.iter().map(String::as_str).collect();
            assert!(
                tag.matches_if_none_match(&if_none_match(&lines)),
                "{lines:?}"
            );
        }
        let hex = id.trim_matches('"');
        for not_matching in [
            stale.clone(),
            hex.to_owned(),
            format!("\"{hex}"),
            format!("\"{hex}-zstd\""),
            format!("\"{hex}-GZIP\""),
            format!("\"0{hex}\""),
            format!("w/{id}"),
            format!("{id} {stale}"),
            format!("\"{hex}\"-gzip"),
            "\"\"".to_owned(),
            String::new(),
            ",".to_owned(),
        ] {
            assert!(
                !tag.matches_if_none_match(&if_none_match(&[&not_matching])),
                "{not_matching:?}"
            );
        }
    }

    #[test]
    fn entity_tag_list_parsing() {
        assert_eq!(parse_entity_tags("*"), Some(Condition::Any));
        assert_eq!(
            parse_entity_tags(r#""a", W/"b" ,, "c,d""#),
            Some(Condition::Tags(vec!["a", "b", "c,d"]))
        );
        assert_eq!(parse_entity_tags(r#""""#), Some(Condition::Tags(vec![""])));
        for malformed in ["", "a", r#""a"#, r#""a" "b""#, r#"*, "a""#, "\"a b\""] {
            assert_eq!(parse_entity_tags(malformed), None, "{malformed:?}");
        }
    }
}
