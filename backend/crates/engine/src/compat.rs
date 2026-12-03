//! Java-compatibility primitives the replay and wire contracts depend on.
//!
//! The engine was first written in Java; persisted action logs, state hashes and
//! id orderings were produced under Java semantics. The helpers here reproduce
//! the few places where Java's behaviour differs from Rust's defaults:
//!
//! * [`java_str_cmp`] — `String.compareTo` orders by UTF-16 code unit, Rust's
//!   `str` orders by UTF-8 byte (they disagree for supplementary-plane text).
//! * [`is_blank`] — `String.isBlank` uses `Character.isWhitespace`, which is not
//!   the Unicode `White_Space` property Rust uses.
//! * [`double_to_string`] — `Double.toString`, the number format inside the
//!   canonical state hash.

use std::cmp::Ordering;

/// Compares two strings exactly like Java's `String.compareTo`: lexicographically
/// by UTF-16 code unit.
///
/// Every "sorted by id" rule in the engine (and the canonical state hash) was
/// defined against this ordering, so ids, map keys and canonical forms are sorted
/// with it rather than with `str::cmp`.
#[must_use]
pub fn java_str_cmp(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        a.as_bytes().cmp(b.as_bytes())
    } else {
        a.encode_utf16().cmp(b.encode_utf16())
    }
}

/// `Character.isWhitespace(int)`: Unicode space/line/paragraph separators except
/// the non-breaking ones, plus the ASCII control separators.
fn is_java_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{001C}'..='\u{001F}'
            | '\u{0020}'
            | '\u{1680}'
            | '\u{2000}'..='\u{2006}'
            | '\u{2008}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

/// `String.isBlank()`: true when the string is empty or only Java whitespace.
#[must_use]
pub fn is_blank(s: &str) -> bool {
    s.chars().all(is_java_whitespace)
}

/// `String.trim()`: strips leading and trailing characters `<= U+0020`.
#[must_use]
pub fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= '\u{0020}')
}

/// Formats a double exactly like Java's `Double.toString` (JDK 19+ shortest
/// round-trip algorithm).
///
/// Rules reproduced:
/// * `NaN`, `Infinity`, `-Infinity`, `0.0`, `-0.0`;
/// * the shortest decimal that round-trips, but never fewer than two significant
///   digits considered — when one digit would suffice, the closest two-digit
///   decimal that still round-trips wins (`4.9E-324`, not `5E-324`);
/// * plain notation for `1e-3 <= |x| < 1e7`, otherwise computerised scientific
///   notation (`1.0E7`, `1.5E26`, `9.999E-4`), always with at least one digit on
///   each side of the decimal point.
#[must_use]
pub fn double_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_owned();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let negative = x.is_sign_negative();
    let abs = x.abs();
    if abs == 0.0 {
        return if negative { "-0.0" } else { "0.0" }.to_owned();
    }

    let (mut digits, mut exp) = split_scientific(&format!("{abs:e}"));
    if digits.len() == 1 {
        // Java considers two-digit candidates when one digit would round-trip.
        let two = format!("{abs:.1e}");
        if two.parse::<f64>().is_ok_and(|back| back == abs) {
            (digits, exp) = split_scientific(&two);
        }
    }
    if let Some(even) = tie_to_even(abs, &digits, exp) {
        digits = even;
    }
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }

    let mut out = String::with_capacity(digits.len() + 8);
    if negative {
        out.push('-');
    }
    if (-3..7).contains(&exp) {
        if exp >= 0 {
            let int_len = usize::try_from(exp).unwrap_or(0) + 1;
            if digits.len() <= int_len {
                out.push_str(&digits);
                out.extend(std::iter::repeat_n('0', int_len - digits.len()));
                out.push_str(".0");
            } else {
                out.push_str(&digits[..int_len]);
                out.push('.');
                out.push_str(&digits[int_len..]);
            }
        } else {
            out.push_str("0.");
            let zeros = usize::try_from(-exp - 1).unwrap_or(0);
            out.extend(std::iter::repeat_n('0', zeros));
            out.push_str(&digits);
        }
    } else {
        out.push_str(&digits[..1]);
        out.push('.');
        if digits.len() > 1 {
            out.push_str(&digits[1..]);
        } else {
            out.push('0');
        }
        out.push('E');
        out.push_str(&exp.to_string());
    }
    out
}

/// Java breaks an exact tie between the two closest shortest decimals towards
/// the even last digit; Rust's formatter rounds such a tie up. A tie means the
/// exact binary value is the `n`-digit lower candidate followed by a single `5`,
/// which only happens for large integers-and-a-half (around `1e12..1e16`).
///
/// Returns the even candidate's digits when `abs` is such a tie.
fn tie_to_even(abs: f64, digits: &str, exp: i32) -> Option<String> {
    /// More significant digits than any `f64` has, so the expansion is exact.
    const EXACT: usize = 780;

    let n = digits.len();
    let (probe, probe_exp) = split_scientific(&format!("{abs:.prec$e}", prec = n + 2));
    if probe_exp != exp || &probe[n..] != "500" {
        return None;
    }
    let (exact, _) = split_scientific(&format!("{abs:.EXACT$e}"));
    let (lower, rest) = exact.split_at(n);
    if !rest.starts_with('5') || rest[1..].bytes().any(|b| b != b'0') {
        return None;
    }

    let mut candidate = lower.as_bytes().to_vec();
    if (candidate.last()? - b'0') % 2 == 1 {
        // The lower candidate is odd, so the even one is one unit above it.
        let mut i = candidate.len();
        loop {
            if i == 0 {
                return None; // 99..9 would carry into a new decade: not a tie case.
            }
            i -= 1;
            if candidate[i] == b'9' {
                candidate[i] = b'0';
            } else {
                candidate[i] += 1;
                break;
            }
        }
    }
    let candidate = String::from_utf8(candidate).ok()?;
    let text = format!("{}.{}e{exp}", &candidate[..1], &candidate[1..]);
    (text.parse::<f64>().ok()? == abs).then_some(candidate)
}

/// Splits Rust's `{:e}` output (`d.ddde-x`) into its digit string and exponent.
fn split_scientific(formatted: &str) -> (String, i32) {
    let (mantissa, exponent) = formatted.split_once('e').unwrap_or((formatted, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    (digits, exponent.parse().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_matches_utf16_order_for_supplementary_text() {
        // U+FF5E (BMP, one unit 0xFF5E) vs U+1D518 (surrogates 0xD835 ...):
        // UTF-16 order puts the supplementary char first; UTF-8 order does not.
        assert_eq!(java_str_cmp("\u{1D518}", "\u{FF5E}"), Ordering::Less);
        assert_eq!("\u{1D518}".cmp("\u{FF5E}"), Ordering::Greater);
        assert_eq!(java_str_cmp("abc", "abd"), Ordering::Less);
        assert_eq!(java_str_cmp("a", "a"), Ordering::Equal);
        assert_eq!(java_str_cmp("ab", "a"), Ordering::Greater);
    }

    #[test]
    fn blank_follows_java_whitespace() {
        assert!(is_blank(""));
        assert!(is_blank(" \t\n\u{001C}"));
        assert!(!is_blank("\u{00A0}"), "NBSP is not Java whitespace");
        assert!(!is_blank(" x "));
    }

    #[test]
    fn trim_strips_control_and_space_only() {
        assert_eq!(java_trim(" \t large\u{0001} "), "large");
        assert_eq!(java_trim("\u{00A0}x"), "\u{00A0}x");
    }

    /// Pairs captured from `Double.toString` on a real JVM (raw bits -> text).
    #[test]
    fn double_to_string_matches_jvm_samples() {
        let samples = "0=0.0;8000000000000000=-0.0;3ff0000000000000=1.0;bff0000000000000=-1.0;\
3fb999999999999a=0.1;3fe0000000000000=0.5;4029000000000000=12.5;4059000000000000=100.0;\
3f50624dd2f1a9fc=0.001;3f5061e273273f09=9.999E-4;416312d000000000=1.0E7;\
416312cfe0000000=9999999.0;416312d020000000=1.0000001E7;455f04ef12cb04cf=1.5E26;\
477812f9cf7920e3=2.0E36;430c6bf526340000=1.0E15;42274876e8000000=5.0E10;\
400a000000000000=3.25;3fd3333333333334=0.30000000000000004;1=4.9E-324;\
7fefffffffffffff=1.7976931348623157E308;10000000000000=2.2250738585072014E-308;\
444b1ae4d6e2ef50=1.0E21;4480f0cf064dd592=1.0E22;44b52d02c7e14af6=1.0E23;\
419d6f3454800000=1.23456789125E8;3f5426fe718a86d7=0.00123;4011666666666666=4.35;\
3f60624dd2f1a9fc=0.002;3ee4f8b588e368f1=1.0E-5;4340000000000000=9.007199254740992E15;\
3fd5555555555555=0.3333333333333333;7ff8000000000000=NaN;7ff0000000000000=Infinity;\
fff0000000000000=-Infinity;3efa36e2eb1c432d=2.5E-5;4132d68700000000=1234567.0;\
41678c29c0000000=1.2345678E7;3fe7644eefcd2ae9=0.7309946712133214;\
447c7e83209e90b2=8.41E21;4=2.0E-323";
        for pair in samples.split(';') {
            let (bits, expected) = pair.split_once('=').expect("sample is bits=text");
            let bits = u64::from_str_radix(bits, 16).expect("hex bits");
            assert_eq!(
                double_to_string(f64::from_bits(bits)),
                expected,
                "bits {bits:#x}"
            );
        }
        // Two-digit rule on a subnormal where one digit would round-trip.
        assert_eq!(double_to_string(f64::from_bits(2)), "9.9E-324");
    }
}
