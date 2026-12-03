//! Cross-language parity with the TypeScript client generator.
//!
//! `fixtures/ts_catalog_vectors.json` is produced by running the real
//! `frontend/src/app/features/galaxy/catalog-generator.ts` under Node
//! (`node tests/fixtures/gen_ts_vectors.mjs`). Every comparison here is exact:
//! 64-bit ids as integers, doubles by bit pattern.

mod common;

use common::{bits, double, fixture, int, list, long, seed, text};
use serde_json::Value;
use stellar_galaxy::hash::{self, Salt};
use stellar_galaxy::{
    CatalogStar, Cell, GalaxyShape, SpectralClass, StarId, TileAddress, aggregate, catalog,
    constants, density,
};

fn vectors() -> Value {
    fixture("ts_catalog_vectors.json")
}

fn spectral(name: &str) -> SpectralClass {
    SpectralClass::ALL
        .into_iter()
        .find(|c| c.name() == name)
        .unwrap_or_else(|| panic!("unknown spectral class {name}"))
}

/// Decodes a `[id, xBits, yBits, spectral, brightnessBits, sizeBits]` row.
fn star_row(row: &Value) -> CatalogStar {
    let row = list(row);
    CatalogStar {
        id: StarId::from_unsigned_str(text(&row[0])).expect("unsigned 64-bit id"),
        x: double(&row[1]),
        y: double(&row[2]),
        spectral: spectral(text(&row[3])),
        brightness: double(&row[4]),
        size: double(&row[5]),
    }
}

/// Exact comparison (bit patterns, so `-0.0`/NaN could never slip through).
fn assert_same_stars(got: &[CatalogStar], want: &[Value], what: &str) {
    assert_eq!(got.len(), want.len(), "star count for {what}");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let w = star_row(w);
        assert_eq!(g.id, w.id, "id of star #{i} in {what}");
        assert_eq!(g.x.to_bits(), w.x.to_bits(), "x of star #{i} in {what}");
        assert_eq!(g.y.to_bits(), w.y.to_bits(), "y of star #{i} in {what}");
        assert_eq!(g.spectral, w.spectral, "spectral of star #{i} in {what}");
        assert_eq!(
            g.brightness.to_bits(),
            w.brightness.to_bits(),
            "brightness of star #{i} in {what}"
        );
        assert_eq!(
            g.size.to_bits(),
            w.size.to_bits(),
            "size of star #{i} in {what}"
        );
    }
}

#[test]
fn constants_equal_the_client_constants() {
    let v = vectors();
    let c = &v["constants"];
    let num = |key: &str| {
        c[key]
            .as_f64()
            .unwrap_or_else(|| panic!("missing constant {key}"))
    };
    assert_eq!(num("R_MAX"), constants::R_MAX);
    assert_eq!(num("ARMS"), f64::from(constants::ARMS));
    assert_eq!(num("WIND"), constants::WIND);
    assert_eq!(num("ARM_LOG_SCALE"), constants::ARM_LOG_SCALE);
    assert_eq!(num("ARM_LOG_BIAS"), constants::ARM_LOG_BIAS);
    assert_eq!(num("ARM_HALF_WIDTH"), constants::ARM_HALF_WIDTH);
    assert_eq!(num("ARM_WEIGHT"), constants::ARM_WEIGHT);
    assert_eq!(num("BULGE_RADIUS"), constants::BULGE_RADIUS);
    assert_eq!(num("BULGE_WEIGHT"), constants::BULGE_WEIGHT);
    assert_eq!(num("HALO_FLOOR"), constants::HALO_FLOOR);
    assert_eq!(num("DISC_SCALE_LENGTH"), constants::DISC_SCALE_LENGTH);
    assert_eq!(num("CELL_SIZE"), constants::CELL_SIZE);
    assert_eq!(
        num("MAX_CANDIDATES_PER_CELL"),
        f64::from(constants::MAX_CANDIDATES_PER_CELL)
    );
    assert_eq!(bits(&c["DENSITY_PEAK"]), constants::DENSITY_PEAK.to_bits());

    let classes = list(&c["spectralClasses"]);
    assert_eq!(classes.len(), SpectralClass::ALL.len());
    for (class, row) in SpectralClass::ALL.into_iter().zip(classes) {
        let row = list(row);
        assert_eq!(text(&row[0]), class.name());
        assert_eq!(int(&row[1]), i64::from(class.weight()));
        assert_eq!(bits(&row[2]), class.min_brightness().to_bits());
        assert_eq!(bits(&row[3]), class.max_brightness().to_bits());
        assert_eq!(bits(&row[4]), class.min_size().to_bits());
        assert_eq!(bits(&row[5]), class.max_size().to_bits());
    }
}

#[test]
fn hashing_primitives_match() {
    let v = vectors();
    for row in list(&v["mix"]) {
        let row = list(row);
        assert_eq!(
            hash::mix(hash::signed(long(&row[0]))),
            hash::signed(long(&row[1])),
            "mix({})",
            row[0]
        );
    }
    for case in list(&v["combine"]) {
        let input: Vec<u64> = list(&case["in"])
            .iter()
            .map(|x| hash::signed(long(x)))
            .collect();
        let got = match *input.as_slice() {
            [] => hash::combine([]),
            [a] => hash::combine([a]),
            [a, b] => hash::combine([a, b]),
            [a, b, c] => hash::combine([a, b, c]),
            [a, b, c, d] => hash::combine([a, b, c, d]),
            _ => panic!("unsupported combine arity in fixture"),
        };
        assert_eq!(
            got,
            hash::signed(long(&case["hash"])),
            "combine({})",
            case["in"]
        );
        assert_eq!(
            hash::to_unit_f64(got).to_bits(),
            bits(&case["unit"]),
            "unit double of combine({})",
            case["in"]
        );
    }
}

#[test]
fn salt_ordinals_and_streams_match() {
    const CLIENT_SALTS: [(&str, Salt); 8] = [
        ("CELL_COUNT", Salt::CellCount),
        ("STAR_X", Salt::StarX),
        ("STAR_Y", Salt::StarY),
        ("DENSITY_ACCEPT", Salt::DensityAccept),
        ("STAR_ID", Salt::StarId),
        ("SPECTRAL_CLASS", Salt::SpectralClass),
        ("BRIGHTNESS", Salt::Brightness),
        ("STAR_SIZE", Salt::StarSize),
    ];
    let v = vectors();
    let rows = list(&v["salts"]);
    assert_eq!(
        rows.len(),
        CLIENT_SALTS.len(),
        "the client grew a salt; mirror it"
    );
    for (row, (name, salt)) in rows.iter().zip(CLIENT_SALTS) {
        let row = list(row);
        assert_eq!(text(&row[0]), name);
        assert_eq!(int(&row[1]) + 0x51A1, salt.value().cast_signed(), "{name}");
        assert_eq!(
            hash::unit(0xC0_FFEE, salt).to_bits(),
            bits(&row[2]),
            "{name}"
        );
    }
}

/// Each maths primitive the density field uses agrees bit-for-bit with V8's
/// `Math.*` over the argument ranges the field feeds it.
#[test]
fn math_primitives_are_bit_identical() {
    let v = vectors();
    let rows = list(&v["mathPrimitives"]);
    assert!(rows.len() >= 2000);
    for row in rows {
        let row = list(row);
        let arg = |i: usize| double(&row[i]);
        let (got, want) = match text(&row[0]) {
            "log" => (density::ln(arg(1)), &row[2]),
            "exp" => (libm::exp(arg(1)), &row[2]),
            "atan2" => (libm::atan2(arg(1), arg(2)), &row[3]),
            "hypot" => (density::hypot(arg(1), arg(2)), &row[3]),
            other => panic!("unknown primitive {other}"),
        };
        assert_eq!(
            got.to_bits(),
            bits(want),
            "{row:?}: rust {got:?} vs client {:?}",
            double(want)
        );
    }
}

/// The density field is bit-identical to V8's on every sampled point, so the
/// accept/reject decision cannot diverge from the client's.
#[test]
fn density_field_is_bit_identical() {
    let v = vectors();
    let points = list(&v["density"]);
    assert!(points.len() > 1000);
    let mut inside = 0;
    for p in points {
        let p = list(p);
        let (x, y) = (double(&p[0]), double(&p[1]));
        let got = density::density_at(x, y);
        assert_eq!(
            got.to_bits(),
            bits(&p[2]),
            "densityAt({x:?}, {y:?}): rust {got:?} vs client {:?}",
            double(&p[2])
        );
        inside += usize::from(got > 0.0);
    }
    assert!(inside > 800, "the sample must mostly lie inside the disc");
}

#[test]
fn cells_match_star_for_star() {
    let v = vectors();
    let cells = list(&v["cells"]);
    let mut total = 0;
    for cell in cells {
        let s = seed(&cell["seed"]);
        let (cx, cy) = (int(&cell["x"]) as i32, int(&cell["y"]) as i32);
        let got = catalog::generate_cell(s, Cell::new(cx, cy));
        let want = list(&cell["stars"]);
        assert_same_stars(&got, want, &format!("seed {s} cell ({cx},{cy})"));
        total += got.len();
    }
    assert!(
        cells.len() >= 100 && total >= 150,
        "{} cells, {total} stars",
        cells.len()
    );
}

/// One fold per seed over a 45 x 45 block of cells: ~6000 stars compared in
/// total, including seeds that are negative or use all 64 bits.
#[test]
fn whole_patches_match() {
    let v = vectors();
    for patch in list(&v["patches"]) {
        let s = seed(&patch["seed"]);
        let span = int(&patch["span"]) as i32;
        let mut h = common::FOLD_INIT;
        let mut stars = 0;
        for cx in -span..=span {
            for cy in -span..=span {
                for star in catalog::cell_stars(s, Cell::new(cx, cy)) {
                    h = common::fold_catalog_star(h, &star);
                    stars += 1;
                }
            }
        }
        assert_eq!(stars, int(&patch["stars"]), "star count for seed {s}");
        assert_eq!(h, long(&patch["catalogHash"]), "catalog fold for seed {s}");
    }
}

#[test]
fn tiles_match_star_for_star() {
    let v = vectors();
    let tiles = list(&v["tiles"]);
    let (mut non_empty, mut deep_non_empty) = (0, 0);
    for tile in tiles {
        let s = seed(&tile["seed"]);
        let level = int(&tile["level"]) as u32;
        let addr = TileAddress::new(level, int(&tile["x"]) as u64, int(&tile["y"]) as u64)
            .expect("fixture tiles are valid addresses");
        let what = format!("seed {s} tile {level}/{}/{}", addr.x(), addr.y());

        let b = addr.bounds();
        let want_bounds: Vec<u64> = list(&tile["bounds"]).iter().map(bits).collect();
        assert_eq!(
            [b.min_x, b.min_y, b.max_x, b.max_y]
                .map(f64::to_bits)
                .as_slice(),
            want_bounds.as_slice(),
            "bounds of {what}"
        );

        let got = catalog::tile_stars(s, &b);
        assert_same_stars(&got, list(&tile["stars"]), &what);
        non_empty += usize::from(!got.is_empty());
        deep_non_empty += usize::from(!got.is_empty() && level >= 12);
    }
    assert!(
        non_empty >= 20 && deep_non_empty >= 6,
        "fixture must exercise real tiles"
    );
}

/// The canonical fixture shared by the Java server test and the client spec
/// (`docs/specs/fixtures/catalog-parity.json`, decimal doubles).
#[test]
fn shared_spec_fixture_matches() {
    let v = common::load_json(common::repo_path("docs/specs/fixtures/catalog-parity.json"));
    let cells = list(&v["cells"]);
    assert_eq!(cells.len(), 5);
    for cell in cells {
        let s = stellar_galaxy::GameSeed::new(int(&cell["seed"]));
        let (cx, cy) = (int(&cell["cellX"]) as i32, int(&cell["cellY"]) as i32);
        let got = catalog::generate_cell(s, Cell::new(cx, cy));
        let want = list(&cell["stars"]);
        assert_eq!(
            got.len(),
            want.len(),
            "star count for seed {s} cell ({cx},{cy})"
        );
        for (g, w) in got.iter().zip(want) {
            let num = |key: &str| w[key].as_f64().expect("number").to_bits();
            assert_eq!(g.id.to_unsigned_string(), text(&w["id"]));
            assert_eq!(g.x.to_bits(), num("x"));
            assert_eq!(g.y.to_bits(), num("y"));
            assert_eq!(g.spectral.name(), text(&w["spectral"]));
            assert_eq!(g.brightness.to_bits(), num("brightness"));
            assert_eq!(g.size.to_bits(), num("size"));
        }
    }
}

// --- galaxy shapes ----------------------------------------------------------

fn shape(v: &Value) -> GalaxyShape {
    GalaxyShape::from_name(text(v)).unwrap_or_else(|| panic!("unknown shape {v}"))
}

#[test]
fn shape_table_matches_the_client() {
    let v = vectors();
    let rows = list(&v["shapes"]);
    assert_eq!(rows.len(), GalaxyShape::ALL.len());
    for (row, want) in rows.iter().zip(GalaxyShape::ALL) {
        let s = shape(&row["name"]);
        assert_eq!(s, want);
        assert_eq!(int(&row["scaleExp"]), i64::from(s.scale_exp()));
        assert_eq!(bits(&row["rMax"]), s.r_max().to_bits());
        assert_eq!(
            int(&row["starListMinLevel"]),
            i64::from(s.star_list_min_level())
        );
        assert_eq!(int(&row["maxLevel"]), i64::from(s.max_level()));
        assert_eq!(
            bits(&row["expectedStars"]),
            s.expected_star_count().to_bits()
        );
    }
}

/// The scaled density field at coordinates up to 2e6, rim and beyond.
#[test]
fn shape_density_is_bit_identical() {
    let v = vectors();
    let points = list(&v["shapeDensity"]);
    assert!(points.len() > 1000);
    let mut inside = 0;
    for p in points {
        let p = list(p);
        let s = shape(&p[0]);
        let (x, y) = (double(&p[1]), double(&p[2]));
        let got = s.density_at(x, y);
        assert_eq!(got.to_bits(), bits(&p[3]), "{s} densityAt({x:?}, {y:?})");
        inside += usize::from(got > 0.0);
    }
    assert!(inside > 700);
}

/// Cells of the big shapes, including the rim (cell indices up to +-40960).
#[test]
fn shape_cells_match_star_for_star() {
    let v = vectors();
    let cells = list(&v["shapeCells"]);
    let (mut total, mut far) = (0, 0);
    for cell in cells {
        let (sh, s) = (shape(&cell["shape"]), seed(&cell["seed"]));
        let (cx, cy) = (int(&cell["x"]) as i32, int(&cell["y"]) as i32);
        let got: Vec<_> = catalog::cell_stars_in(s, sh, Cell::new(cx, cy)).collect();
        assert_same_stars(
            &got,
            list(&cell["stars"]),
            &format!("{sh} seed {s} cell ({cx},{cy})"),
        );
        total += got.len();
        far += usize::from(!got.is_empty() && cx.abs().max(cy.abs()) > 10_000);
    }
    assert!(
        cells.len() >= 150 && total >= 300 && far >= 5,
        "{} cells, {total} stars, {far} far cells",
        cells.len()
    );
}

#[test]
fn shape_tiles_match_star_for_star() {
    let v = vectors();
    let tiles = list(&v["shapeTiles"]);
    let mut non_empty = 0;
    for tile in tiles {
        let (sh, s) = (shape(&tile["shape"]), seed(&tile["seed"]));
        let level = int(&tile["level"]) as u32;
        let addr = TileAddress::new(level, int(&tile["x"]) as u64, int(&tile["y"]) as u64)
            .expect("fixture tiles are valid addresses");
        assert!(sh.is_star_list_level(level));
        let what = format!("{sh} seed {s} tile {level}/{}/{}", addr.x(), addr.y());
        let b = sh.tile_bounds(addr);
        let want_bounds: Vec<u64> = list(&tile["bounds"]).iter().map(bits).collect();
        assert_eq!(
            [b.min_x, b.min_y, b.max_x, b.max_y]
                .map(f64::to_bits)
                .as_slice(),
            want_bounds.as_slice(),
            "bounds of {what}"
        );
        let got = catalog::tile_stars_in(s, sh, &b);
        assert_same_stars(&got, list(&tile["stars"]), &what);
        non_empty += usize::from(!got.is_empty());
    }
    assert!(
        tiles.len() >= 150 && non_empty >= 40,
        "{non_empty} non-empty"
    );
}

/// The aggregate summary (impostors, stats, representative stars) at every
/// aggregate level of every shape — the client computes the same thing for
/// its offline demo tiles.
#[test]
fn aggregates_match_the_client() {
    let v = vectors();
    let rows = list(&v["aggregates"]);
    let mut representatives = 0;
    for row in rows {
        let (sh, s) = (shape(&row["shape"]), seed(&row["seed"]));
        let level = int(&row["level"]) as u32;
        let addr = TileAddress::new(level, int(&row["x"]) as u64, int(&row["y"]) as u64)
            .expect("fixture tiles are valid addresses");
        assert!(!sh.is_star_list_level(level));
        let what = format!("{sh} seed {s} aggregate {level}/{}/{}", addr.x(), addr.y());
        let b = sh.tile_bounds(addr);
        let want_bounds: Vec<u64> = list(&row["bounds"]).iter().map(bits).collect();
        assert_eq!(
            [b.min_x, b.min_y, b.max_x, b.max_y]
                .map(f64::to_bits)
                .as_slice(),
            want_bounds.as_slice(),
            "bounds of {what}"
        );
        let got = aggregate::summarise(s, sh, &b);
        let want = list(&row["impostors"]);
        assert_eq!(got.impostors.len(), want.len(), "impostors of {what}");
        for (g, w) in got.impostors.iter().zip(want) {
            let w = list(w);
            assert_eq!(
                [g.x, g.y, g.weight].map(f64::to_bits),
                [bits(&w[0]), bits(&w[1]), bits(&w[2])],
                "impostor of {what}"
            );
        }
        assert_eq!(
            got.avg_density.to_bits(),
            bits(&row["avgDensity"]),
            "{what}"
        );
        assert_eq!(
            got.peak_density.to_bits(),
            bits(&row["peakDensity"]),
            "{what}"
        );
        assert_eq!(i64::from(got.sample_count), int(&row["sampleCount"]));
        assert_eq!(
            i64::from(got.sampled_cells),
            int(&row["sampledCells"]),
            "{what}"
        );
        assert_eq!(
            got.estimated_stars.to_bits(),
            bits(&row["estimatedStars"]),
            "{what}"
        );
        assert_same_stars(&got.representatives, list(&row["representatives"]), &what);
        representatives += got.representatives.len();
    }
    assert!(
        rows.len() >= 50 && representatives >= 2000,
        "{} aggregates, {representatives} representatives",
        rows.len()
    );
}
