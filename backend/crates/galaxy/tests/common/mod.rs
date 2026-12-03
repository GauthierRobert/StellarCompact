//! Helpers shared by the integration tests: fixture loading and decoding, the
//! canonical folds used by the golden hashes, and the standard test region.

#![allow(dead_code)] // each test binary uses a different subset

use std::path::PathBuf;

use serde_json::Value;
use stellar_galaxy::constants::{BULGE_RADIUS, CELL_SIZE};
use stellar_galaxy::{
    CatalogStar, Cell, GameSeed, LaneGraph, Resource, Star, StarId, StarSystem, starfield,
};

/// Multiplier of the outer golden folds (the FNV-1a 64-bit prime).
pub const FOLD_PRIME: i64 = 1_099_511_628_211;
/// Seed of the inner golden folds.
pub const FOLD_INIT: i64 = 1_125_899_906_842_597;

pub fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

pub fn repo_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(relative)
}

pub fn load_json(path: PathBuf) -> Value {
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read fixture {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("fixture {} is not valid JSON: {e}", path.display()))
}

pub fn fixture(name: &str) -> Value {
    load_json(fixture_path(name))
}

pub fn text(v: &Value) -> &str {
    v.as_str()
        .unwrap_or_else(|| panic!("expected a JSON string, got {v}"))
}

pub fn list(v: &Value) -> &[Value] {
    v.as_array()
        .unwrap_or_else(|| panic!("expected a JSON array, got {v}"))
}

pub fn int(v: &Value) -> i64 {
    v.as_i64()
        .unwrap_or_else(|| panic!("expected a JSON integer, got {v}"))
}

/// A signed 64-bit value stored as a decimal string.
pub fn long(v: &Value) -> i64 {
    text(v)
        .parse()
        .unwrap_or_else(|e| panic!("bad signed 64-bit decimal {v}: {e}"))
}

/// A double stored as its 16-hex-digit bit pattern.
pub fn bits(v: &Value) -> u64 {
    u64::from_str_radix(text(v), 16).unwrap_or_else(|e| panic!("bad f64 bit pattern {v}: {e}"))
}

pub fn double(v: &Value) -> f64 {
    f64::from_bits(bits(v))
}

pub fn seed(v: &Value) -> GameSeed {
    GameSeed::new(long(v))
}

pub fn star_id(v: &Value) -> StarId {
    StarId::new(long(v))
}

pub fn step(h: i64, v: i64) -> i64 {
    h.wrapping_mul(31).wrapping_add(v)
}

pub fn f64_key(v: f64) -> i64 {
    v.to_bits().cast_signed()
}

pub fn fold_stars(stars: &[Star]) -> i64 {
    stars.iter().fold(FOLD_INIT, |h, s| {
        let h = step(h, s.id.get());
        let h = step(h, f64_key(s.pos.x));
        step(h, f64_key(s.pos.y))
    })
}

pub fn fold_catalog_star(h: i64, s: &CatalogStar) -> i64 {
    let h = step(h, s.id.get());
    let h = step(h, f64_key(s.x));
    let h = step(h, f64_key(s.y));
    let h = step(h, s.spectral.ordinal() as i64);
    let h = step(h, f64_key(s.brightness));
    step(h, f64_key(s.size))
}

pub fn fold_system(s: &StarSystem) -> i64 {
    let mut h = step(FOLD_INIT, s.system_id.get());
    h = step(h, s.spectral.ordinal() as i64);
    h = step(h, f64_key(s.brightness));
    h = step(h, f64_key(s.size));
    for p in &s.planets {
        h = step(h, i64::from(p.orbit_index()));
        h = step(h, p.biome().ordinal() as i64);
        h = step(h, p.size().ordinal() as i64);
        h = step(h, i64::from(p.ground_slots()));
        h = step(h, i64::from(p.orbital_slots()));
        for r in Resource::ALL {
            h = step(h, i64::from(p.base_yields().get(r)));
        }
    }
    h
}

/// Canonical fold of a graph's node order and lane list.
pub fn fold_graph(g: &LaneGraph) -> i64 {
    let mut h = g
        .star_ids()
        .iter()
        .fold(FOLD_INIT, |h, id| step(h, id.get()));
    for lane in g.lanes() {
        for v in [
            lane.a().get(),
            lane.b().get(),
            i64::from(lane.length_ticks()),
        ] {
            h = h.wrapping_mul(FOLD_PRIME).wrapping_add(v);
        }
    }
    h
}

/// Fold of every star's adjacency list, in adjacency order.
pub fn fold_adjacency(g: &LaneGraph) -> i64 {
    let mut h: i64 = 7;
    for &id in g.star_ids() {
        for nb in g.neighbours(id) {
            h = h.wrapping_mul(FOLD_PRIME).wrapping_add(nb.get());
        }
        h = step(h, g.lanes_from(id).len() as i64);
    }
    h
}

/// Every star in the square block of cells `-span..=span`, columns outermost.
pub fn region(seed: GameSeed, span: i32) -> Vec<Star> {
    let mut out = Vec::new();
    for cx in -span..=span {
        for cy in -span..=span {
            out.extend(starfield::cell_stars(seed, Cell::new(cx, cy)));
        }
    }
    out
}

/// Cell span covering the bulge: the standard playable test region.
pub fn bulge_span() -> i32 {
    (BULGE_RADIUS / CELL_SIZE).ceil() as i32
}

pub fn bulge_region(seed: GameSeed) -> Vec<Star> {
    region(seed, bulge_span())
}
