//! Canonical, deterministic state hashing — the replay contract's fingerprint.
//!
//! A fixed seed plus a fixed action log must reproduce every tick byte for byte.
//! To assert that, any engine value can be rendered to a *canonical text form*
//! and hashed with SHA-256. The canonical form is identical to the one the
//! original Java engine produced (`StateHasher`), so hashes recorded by either
//! implementation are interchangeable:
//!
//! | value | canonical form |
//! |---|---|
//! | absent (`None`) | `null` |
//! | map | `{k=v,...}` sorted by the key's canonical form |
//! | list | `[a,b,...]` in order (order is meaningful) |
//! | set | `(a,b,...)` sorted by the element's canonical form |
//! | record (struct) | `Type{field=...,...}` in declaration order, Java field names |
//! | enum constant | `Type.NAME` |
//! | scalar | `Integer(7)`, `Long(7)`, `Double(7.0)`, `Boolean(true)`, `String(x)` |
//!
//! Sorting uses Java `String.compareTo` order and doubles use `Double.toString`
//! formatting (see [`crate::compat`]). The scalar *type tag* is part of the form,
//! which is why engine fields keep the integer width of the Java original
//! (`i32` renders as `Integer`, `i64` as `Long`).
//!
//! Implement [`Canonical`] for new types with [`RecordWriter`] or the
//! [`canonical_record!`](crate::canonical_record) macro.

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};

use crate::compat::{double_to_string, java_str_cmp};

/// A value with a canonical, deterministic textual form (see the module docs).
pub trait Canonical {
    /// Appends this value's canonical form to `out`.
    fn write_canonical(&self, out: &mut String);
}

/// Returns the canonical textual form of `value`.
#[must_use]
pub fn canonical<T: Canonical + ?Sized>(value: &T) -> String {
    let mut out = String::new();
    value.write_canonical(&mut out);
    out
}

/// SHA-256 over the UTF-8 bytes of the canonical form, lowercase hex.
///
/// This is the per-tick state hash persisted with every tick commit and compared
/// by replay verification.
#[must_use]
pub fn sha256_hex<T: Canonical + ?Sized>(value: &T) -> String {
    hex::encode(Sha256::digest(canonical(value).as_bytes()))
}

/// Writes a record's canonical form: `Type{a=...,b=...}`.
///
/// Fields must be added in the record's declaration order under their wire
/// (camelCase) names — that order and those names are part of the hash.
#[derive(Debug)]
pub struct RecordWriter<'a> {
    out: &'a mut String,
    first: bool,
}

impl<'a> RecordWriter<'a> {
    /// Starts a record named `type_name` (the simple type name, e.g. `Faction`).
    pub fn new(out: &'a mut String, type_name: &str) -> Self {
        out.push_str(type_name);
        out.push('{');
        Self { out, first: true }
    }

    /// Appends one `name=value` component.
    #[must_use]
    pub fn field<T: Canonical + ?Sized>(self, name: &str, value: &T) -> Self {
        if !self.first {
            self.out.push(',');
        }
        self.out.push_str(name);
        self.out.push('=');
        value.write_canonical(self.out);
        Self {
            out: self.out,
            first: false,
        }
    }

    /// Closes the record.
    pub fn finish(self) {
        self.out.push('}');
    }
}

/// Implements [`Canonical`](crate::hash::Canonical) for a struct as a record.
///
/// ```ignore
/// canonical_record!(Ship as "Ship" { spec => "spec", count => "count" });
/// ```
#[macro_export]
macro_rules! canonical_record {
    ($ty:ty as $name:literal { $($field:ident => $wire:literal),* $(,)? }) => {
        impl $crate::hash::Canonical for $ty {
            fn write_canonical(&self, out: &mut String) {
                $crate::hash::RecordWriter::new(out, $name)
                    $(.field($wire, &self.$field))*
                    .finish();
            }
        }
    };
}

fn write_scalar(out: &mut String, tag: &str, text: &str) {
    out.push_str(tag);
    out.push('(');
    out.push_str(text);
    out.push(')');
}

impl Canonical for i32 {
    fn write_canonical(&self, out: &mut String) {
        write_scalar(out, "Integer", &self.to_string());
    }
}

impl Canonical for i64 {
    fn write_canonical(&self, out: &mut String) {
        write_scalar(out, "Long", &self.to_string());
    }
}

impl Canonical for f64 {
    fn write_canonical(&self, out: &mut String) {
        write_scalar(out, "Double", &double_to_string(*self));
    }
}

impl Canonical for bool {
    fn write_canonical(&self, out: &mut String) {
        write_scalar(out, "Boolean", if *self { "true" } else { "false" });
    }
}

impl Canonical for str {
    fn write_canonical(&self, out: &mut String) {
        write_scalar(out, "String", self);
    }
}

impl Canonical for String {
    fn write_canonical(&self, out: &mut String) {
        self.as_str().write_canonical(out);
    }
}

impl<T: Canonical + ?Sized> Canonical for &T {
    fn write_canonical(&self, out: &mut String) {
        (**self).write_canonical(out);
    }
}

impl<T: Canonical + ?Sized> Canonical for Box<T> {
    fn write_canonical(&self, out: &mut String) {
        (**self).write_canonical(out);
    }
}

impl<T: Canonical> Canonical for Option<T> {
    fn write_canonical(&self, out: &mut String) {
        match self {
            Some(value) => value.write_canonical(out),
            None => out.push_str("null"),
        }
    }
}

impl<T: Canonical> Canonical for [T] {
    fn write_canonical(&self, out: &mut String) {
        out.push('[');
        for (i, item) in self.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            item.write_canonical(out);
        }
        out.push(']');
    }
}

impl<T: Canonical> Canonical for Vec<T> {
    fn write_canonical(&self, out: &mut String) {
        self.as_slice().write_canonical(out);
    }
}

impl<K: Canonical, V: Canonical> Canonical for BTreeMap<K, V> {
    fn write_canonical(&self, out: &mut String) {
        // Re-sort by the key's canonical text: that (not the map's own key order)
        // is the ordering the hash contract defines.
        let mut entries: Vec<(String, String)> = self
            .iter()
            .map(|(k, v)| (canonical(k), canonical(v)))
            .collect();
        entries.sort_by(|a, b| java_str_cmp(&a.0, &b.0));
        out.push('{');
        for (i, (key, value)) in entries.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(key);
            out.push('=');
            out.push_str(value);
        }
        out.push('}');
    }
}

impl<T: Canonical> Canonical for BTreeSet<T> {
    fn write_canonical(&self, out: &mut String) {
        let mut elements: Vec<String> = self.iter().map(canonical).collect();
        elements.sort_by(|a, b| java_str_cmp(a, b));
        out.push('(');
        for (i, element) in elements.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(element);
        }
        out.push(')');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The golden hash pinned by the Java `GoldenStateHashTest`.
    const GOLDEN_HEX: &str = "57720b46229539cfbf76f3aad8866c218e8d63b3b2a34098f1528b1e42927dae";

    fn resources(entries: &[(&str, i32)]) -> BTreeMap<String, i32> {
        entries.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    /// A hand-authored stand-in for a state snapshot: heterogeneous map values,
    /// an ordered action log and an optional.
    fn sample_state(resources: BTreeMap<String, i32>) -> BTreeMap<String, Box<dyn Canonical>> {
        let mut state: BTreeMap<String, Box<dyn Canonical>> = BTreeMap::new();
        state.insert("gameSeed".into(), Box::new(1_234_567_890_123_456_789_i64));
        state.insert("tick".into(), Box::new(42_i32));
        state.insert("resources".into(), Box::new(resources));
        state.insert(
            "actionLog".into(),
            Box::new(vec![
                "Explore(s1)".to_owned(),
                "Colonize(p7)".to_owned(),
                "Hold".to_owned(),
            ]),
        );
        state.insert(
            "activeTreaty".into(),
            Box::new(Some("NAP:fA:fB".to_owned())),
        );
        state
    }

    #[test]
    fn canonical_hash_is_stable_and_matches_golden() {
        let res = resources(&[("credits", 100), ("alloy", 30), ("fuel", 75)]);
        let hash1 = sha256_hex(&sample_state(res.clone()));
        let hash2 = sha256_hex(&sample_state(res));
        assert_eq!(hash1, hash2, "hash must be deterministic across calls");
        assert_eq!(hash1, GOLDEN_HEX, "canonical golden hash drifted");
    }

    #[test]
    fn map_insertion_order_does_not_affect_hash() {
        let a = resources(&[("credits", 100), ("alloy", 30), ("fuel", 75)]);
        let b = resources(&[("fuel", 75), ("credits", 100), ("alloy", 30)]);
        assert_eq!(sha256_hex(&sample_state(a)), sha256_hex(&sample_state(b)));
    }

    #[test]
    fn different_state_produces_different_hash() {
        let a = resources(&[("credits", 100)]);
        let mutated = resources(&[("credits", 101)]);
        assert_ne!(
            sha256_hex(&sample_state(a)),
            sha256_hex(&sample_state(mutated)),
            "a one-unit state change must change the hash"
        );
    }

    #[test]
    fn scalar_type_tags_keep_string_and_number_distinct() {
        assert_eq!(canonical(&7_i32), "Integer(7)");
        assert_eq!(canonical(&7_i64), "Long(7)");
        assert_eq!(canonical("7"), "String(7)");
        assert_eq!(canonical(&7.0_f64), "Double(7.0)");
        assert_eq!(canonical(&true), "Boolean(true)");
        assert_eq!(canonical(&None::<i32>), "null");
        let set: BTreeSet<i32> = [10, 9].into_iter().collect();
        assert_eq!(canonical(&set), "(Integer(10),Integer(9))");
    }
}
