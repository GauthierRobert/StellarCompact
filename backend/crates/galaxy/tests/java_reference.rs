//! Parity with the Java module this crate was ported from.
//!
//! `fixtures/java_reference.json` is produced by running the original Java
//! sources (`backend/galaxy`) through `fixtures/JavaReferenceDump.java`
//! (`tests/fixtures/regen_java_reference.sh`). It extends the goldens pinned in
//! the Java unit tests to lane graphs with ties and bridging, shortest paths,
//! home placement outcomes, systems and the Hilbert curve.

mod common;

use common::{bits, bulge_region, double, fixture, int, list, long, region, seed, star_id, text};
use serde_json::Value;
use stellar_galaxy::constants::LANE_MAX_RADIUS;
use stellar_galaxy::hash::{self, Salt};
use stellar_galaxy::tile::hilbert;
use stellar_galaxy::{
    Biome, Cell, GameSeed, HomePlacementConfig, HomePlacementError, Lane, PlanetSize, Resource,
    Star, StarCoords, StarId, catalog, density, home, lane, pathfinder, starfield, system, tile,
};

fn reference() -> Value {
    fixture("java_reference.json")
}

fn combine(input: &[u64]) -> u64 {
    match *input {
        [] => hash::combine([]),
        [a] => hash::combine([a]),
        [a, b] => hash::combine([a, b]),
        [a, b, c] => hash::combine([a, b, c]),
        [a, b, c, d] => hash::combine([a, b, c, d]),
        _ => panic!("unsupported combine arity in fixture"),
    }
}

#[test]
fn hashing_matches() {
    let r = reference();
    for row in list(&r["mix"]) {
        let row = list(row);
        assert_eq!(
            hash::mix(hash::signed(long(&row[0]))),
            hash::signed(long(&row[1]))
        );
    }
    for case in list(&r["combine"]) {
        let input: Vec<u64> = list(&case["in"])
            .iter()
            .map(|x| hash::signed(long(x)))
            .collect();
        let got = combine(&input);
        assert_eq!(
            got,
            hash::signed(long(&case["hash"])),
            "combine({})",
            case["in"]
        );
        assert_eq!(hash::to_unit_f64(got).to_bits(), bits(&case["unit"]));
    }
}

#[test]
fn salts_match_the_java_enum() {
    const SALTS: [(&str, Salt); 14] = [
        ("CELL_COUNT", Salt::CellCount),
        ("STAR_X", Salt::StarX),
        ("STAR_Y", Salt::StarY),
        ("DENSITY_ACCEPT", Salt::DensityAccept),
        ("STAR_ID", Salt::StarId),
        ("SPECTRAL_CLASS", Salt::SpectralClass),
        ("BRIGHTNESS", Salt::Brightness),
        ("STAR_SIZE", Salt::StarSize),
        ("PLANET_COUNT", Salt::PlanetCount),
        ("BIOME", Salt::Biome),
        ("PLANET_SIZE", Salt::PlanetSize),
        ("SLOT_COUNT", Salt::SlotCount),
        ("LANE_TIEBREAK", Salt::LaneTiebreak),
        ("HOME_TIEBREAK", Salt::HomeTiebreak),
    ];
    let r = reference();
    let rows = list(&r["salts"]);
    assert_eq!(rows.len(), SALTS.len());
    for (row, (name, salt)) in rows.iter().zip(SALTS) {
        let row = list(row);
        assert_eq!(text(&row[0]), name);
        assert_eq!(long(&row[1]), salt.value().cast_signed(), "{name}");
        assert_eq!(
            hash::unit(0xC0_FFEE, salt).to_bits(),
            bits(&row[2]),
            "{name}"
        );
    }
}

/// The Java field used `Math.hypot`/`Math.log`, which are not bit-identical to
/// the client's V8 versions this crate reproduces: the two fields agree to
/// about one part in 10^14, not to the bit. That never showed up as a
/// different star in ~6000 compared (`whole_patches_match`), because the value
/// only feeds a threshold comparison. Bit-exactness with the client is what
/// matters and is asserted in `ts_parity.rs`.
#[test]
fn density_agrees_with_java_to_rounding_error() {
    let r = reference();
    let points = list(&r["density"]);
    assert!(points.len() > 400);
    for p in points {
        let p = list(p);
        let (x, y, want) = (double(&p[0]), double(&p[1]), double(&p[2]));
        let got = density::density_at(x, y);
        assert!(
            (got - want).abs() <= want.abs() * 1e-13,
            "densityAt({x}, {y}): rust {got:?} vs java {want:?}"
        );
        assert_eq!(got == 0.0, want == 0.0, "disc membership at ({x}, {y})");
    }
}

#[test]
fn whole_patches_match() {
    let r = reference();
    for patch in list(&r["patches"]) {
        let s = seed(&patch["seed"]);
        let span = int(&patch["span"]) as i32;
        let (mut placement, mut cat, mut stars) = (0i64, common::FOLD_INIT, 0);
        for cx in -span..=span {
            for cy in -span..=span {
                let cell = Cell::new(cx, cy);
                placement = placement
                    .wrapping_mul(common::FOLD_PRIME)
                    .wrapping_add(common::fold_stars(&starfield::generate(s, cell)));
                for star in catalog::cell_stars(s, cell) {
                    cat = common::fold_catalog_star(cat, &star);
                    stars += 1;
                }
            }
        }
        assert_eq!(stars, int(&patch["stars"]), "star count for seed {s}");
        assert_eq!(
            placement,
            long(&patch["placementHash"]),
            "placement for seed {s}"
        );
        assert_eq!(cat, long(&patch["catalogHash"]), "catalog for seed {s}");
    }
    for cell in list(&r["edgeCells"]) {
        let c = Cell::new(int(&cell["x"]) as i32, int(&cell["y"]) as i32);
        let got = common::fold_stars(&starfield::generate(GameSeed::new(0xC0_FFEE), c));
        assert_eq!(got, long(&cell["hash"]), "{c:?}");
    }
}

#[test]
fn systems_match() {
    let r = reference();
    for batch in list(&r["systemBatches"]) {
        let s = seed(&batch["seed"]);
        let h = (-128i64..128).fold(0i64, |h, i| {
            let id = StarId::new(i.wrapping_mul(0x9E37_79B9_7F4A_7C15u64.cast_signed()));
            h.wrapping_mul(common::FOLD_PRIME)
                .wrapping_add(common::fold_system(&system::generate(s, id)))
        });
        assert_eq!(h, long(&batch["hash"]), "system batch for seed {s}");
    }

    let s = GameSeed::new(0xC0_FFEE);
    for want in list(&r["systems"]) {
        let id = star_id(&want["id"]);
        let got = system::generate(s, id);
        assert_eq!(got.spectral.name(), text(&want["spectral"]));
        assert_eq!(got.brightness.to_bits(), bits(&want["brightness"]));
        assert_eq!(got.size.to_bits(), bits(&want["size"]));
        assert_eq!(
            home::system_quality(s, id).to_bits(),
            bits(&want["quality"])
        );
        let planets = list(&want["planets"]);
        assert_eq!(got.planets.len(), planets.len());
        for (p, w) in got.planets.iter().zip(planets) {
            assert_eq!(i64::from(p.orbit_index()), int(&w["orbitIndex"]));
            assert_eq!(p.biome().name(), text(&w["biome"]));
            assert_eq!(p.size().name(), text(&w["size"]));
            assert_eq!(i64::from(p.ground_slots()), int(&w["groundSlots"]));
            assert_eq!(i64::from(p.orbital_slots()), int(&w["orbitalSlots"]));
            for res in Resource::ALL {
                let want_yield = w["baseYields"].get(res.name()).map_or(0, int);
                assert_eq!(i64::from(p.base_yields().get(res)), want_yield, "{res}");
            }
            // The crate's own JSON shape is the same object the Java side dumps.
            assert_eq!(&serde_json::to_value(p).expect("serialisable"), w);
        }
    }
    assert_eq!(PlanetSize::ALL.len(), 4);
}

#[test]
fn hilbert_and_tile_bounds_match() {
    let r = reference();
    for row in list(&r["hilbert"]) {
        let row = list(row);
        let level = int(&row[0]) as u32;
        let (x, y, d) = (
            long(&row[1]) as u64,
            long(&row[2]) as u64,
            long(&row[3]) as u64,
        );
        assert_eq!(hilbert::index(level, x, y), Ok(d), "index({level},{x},{y})");
        assert_eq!(hilbert::coords(level, d), Ok((x, y)), "coords({level},{d})");
    }
    for (level, want) in list(&r["hilbertLevelFolds"]).iter().enumerate() {
        let n = 1u64 << level;
        let mut h = 0i64;
        for y in 0..n {
            for x in 0..n {
                let d = hilbert::index(level as u32, x, y).expect("in range");
                h = h
                    .wrapping_mul(common::FOLD_PRIME)
                    .wrapping_add(d.cast_signed());
            }
        }
        assert_eq!(h, long(want), "hilbert fold at level {level}");
    }
    for row in list(&r["tileBounds"]) {
        let row = list(row);
        let b = tile::bounds(
            int(&row[0]) as u32,
            int(&row[1]) as u64,
            int(&row[2]) as u64,
        );
        let want: Vec<u64> = row[3..].iter().map(bits).collect();
        assert_eq!(
            [b.min_x, b.min_y, b.max_x, b.max_y]
                .map(f64::to_bits)
                .as_slice(),
            want
        );
    }
}

// --- lane graphs ---------------------------------------------------------

fn star(id: i64, x: f64, y: f64) -> Star {
    Star::new(StarId::new(id), StarCoords::new(x, y))
}

/// The named synthetic regions of `JavaReferenceDump.synthetic`.
fn synthetic(name: &str) -> Vec<Star> {
    let r = LANE_MAX_RADIUS;
    let mix = |v: i64| hash::mix(hash::signed(v)).cast_signed();
    match name {
        "cross" => {
            let d = r * 0.4;
            [
                (0.0, 0.0),
                (d, 0.0),
                (-d, 0.0),
                (0.0, d),
                (0.0, -d),
                (d, d),
                (-d, -d),
                (d, -d),
                (-d, d),
            ]
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| star(i as i64, x, y))
            .collect()
        }
        "sparseLine" => (0..6)
            .map(|i| star(1000 + i, i as f64 * r * 3.0, 0.0))
            .collect(),
        "lattice" => (0..7i64)
            .flat_map(|i| (0..7i64).map(move |k| (i, k)))
            .map(|(i, k)| {
                let id = (i * 7 + k).wrapping_mul(0x9E37_79B9_7F4A_7C15u64.cast_signed());
                star(id, i as f64 * 200.0, k as f64 * 200.0)
            })
            .collect(),
        "denseLattice" => (0..9i64)
            .flat_map(|i| (0..9i64).map(move |k| (i, k)))
            .map(|(i, k)| {
                star(
                    mix(i * 9 + k),
                    i as f64 * 60.0 - 300.0,
                    k as f64 * 60.0 - 300.0,
                )
            })
            .collect(),
        "clusters" => {
            let mut s = Vec::new();
            for (c, (cx, cy)) in [(0.0, 0.0), (900.0, 50.0), (-400.0, 1300.0)]
                .into_iter()
                .enumerate()
            {
                for i in 0..12u64 {
                    let id = hash::combine([c as u64, i]);
                    // The dump keys these rolls by the raw salts 1 and 2.
                    let roll = |salt: u64| hash::to_unit_f64(hash::combine([id, salt]));
                    s.push(star(
                        id.cast_signed(),
                        cx + roll(1) * 180.0,
                        cy + roll(2) * 180.0,
                    ));
                }
            }
            s.push(star(-5, 5000.0, 5000.0));
            s.push(star(-6, -5000.0, 2500.0));
            s.push(star(i64::MIN, 450.0, 600.0));
            s
        }
        "coincident" => {
            let mut s: Vec<Star> = (0..6).map(|i| star(10 + i, 1.0, 1.0)).collect();
            s.push(star(3, 141.0, 1.0));
            s.push(star(2, 1.0, 141.5));
            s
        }
        "single" => vec![star(77, 3.0, 4.0)],
        "empty" => Vec::new(),
        "huge" => {
            let mut s: Vec<Star> = (0..8)
                .map(|i| {
                    star(
                        i + 1,
                        1e10 + i as f64 * 100.0,
                        -1e10 + (i % 3) as f64 * 90.0,
                    )
                })
                .collect();
            s.push(star(100, 1e10 + 3e9, -1e10));
            s.push(star(101, -2e9, 7e9));
            s
        }
        other => panic!("unknown synthetic region {other}"),
    }
}

fn region_named(name: &str, s: GameSeed) -> Vec<Star> {
    match name {
        "bulge" => bulge_region(s),
        "disc" => region(s, 14),
        "halo" => region(s, 21)
            .into_iter()
            .filter(|st| {
                let rr = (st.pos.x * st.pos.x + st.pos.y * st.pos.y).sqrt();
                rr > 700.0 && (st.id.get() & 3) == 0
            })
            .collect(),
        other => synthetic(other),
    }
}

#[test]
fn lane_graphs_match() {
    let r = reference();
    let graphs = list(&r["laneGraphs"]);
    assert!(graphs.len() > 60);
    for want in graphs {
        let name = text(&want["name"]);
        let s = seed(&want["seed"]);
        let stars = region_named(name, s);
        let g = lane::generate(s, &stars).expect("unique ids");
        let what = format!("{name} graph for seed {s}");
        assert_eq!(
            g.star_count() as i64,
            int(&want["stars"]),
            "stars of {what}"
        );
        assert_eq!(
            g.lane_count() as i64,
            int(&want["lanes"]),
            "lanes of {what}"
        );
        assert_eq!(
            common::fold_graph(&g),
            long(&want["hash"]),
            "lane fold of {what}"
        );
        assert_eq!(
            common::fold_adjacency(&g),
            long(&want["adjacencyHash"]),
            "adjacency fold of {what}"
        );

        // Input order must not matter, and the graph must rebuild from its parts.
        let mut reversed = stars.clone();
        reversed.reverse();
        assert_eq!(
            lane::generate(s, &reversed).expect("unique ids"),
            g,
            "{what} reversed"
        );
        let rebuilt =
            stellar_galaxy::LaneGraph::from_parts(g.star_ids().to_vec(), g.lanes().to_vec());
        assert_eq!(
            rebuilt.as_ref(),
            Ok(&g),
            "{what} round-trips through from_parts"
        );
    }
}

#[test]
fn a_bridged_graph_matches_lane_for_lane() {
    let r = reference();
    let g = lane::generate(GameSeed::new(3), &synthetic("clusters")).expect("unique ids");
    let want: Vec<Lane> = list(&r["clustersSeed3Lanes"])
        .iter()
        .map(|row| {
            let row = list(row);
            Lane::new(star_id(&row[0]), star_id(&row[1]), int(&row[2]) as u32).expect("valid lane")
        })
        .collect();
    assert_eq!(g.lanes(), want.as_slice());
}

#[test]
fn travel_ticks_match() {
    let r = reference();
    for row in list(&r["travelTicks"]) {
        let row = list(row);
        let d = double(&row[0]);
        assert_eq!(
            i64::from(lane::travel_ticks(d)),
            int(&row[1]),
            "travelTicks({d})"
        );
    }
}

#[test]
fn shortest_paths_match() {
    let r = reference();
    let paths = list(&r["paths"]);
    assert!(paths.len() > 50);
    let mut graphs = std::collections::BTreeMap::new();
    for want in paths {
        let s = seed(&want["seed"]);
        let g = graphs
            .entry(s)
            .or_insert_with(|| lane::generate(s, &bulge_region(s)).expect("unique ids"));
        let (from, to) = (star_id(&want["from"]), star_id(&want["to"]));
        let p = pathfinder::shortest_path(g, from, to).expect("connected region");
        assert_eq!(p.total_ticks as i64, int(&want["ticks"]), "{from} -> {to}");
        assert_eq!(p.hops() as i64, int(&want["hops"]), "{from} -> {to}");
        let h = p.nodes.iter().fold(17i64, |h, n| {
            h.wrapping_mul(common::FOLD_PRIME).wrapping_add(n.get())
        });
        assert_eq!(h, long(&want["nodesHash"]), "route {from} -> {to}");
    }
}

// --- home placement ------------------------------------------------------

#[test]
fn home_placements_match() {
    let r = reference();
    let cases = list(&r["homes"]);
    let (mut placed, mut failed) = (0, 0);
    let mut graphs = std::collections::BTreeMap::new();
    for want in cases {
        let graph_seed = seed(&want["graphSeed"]);
        let g = graphs.entry(graph_seed).or_insert_with(|| {
            lane::generate(graph_seed, &bulge_region(graph_seed)).expect("unique ids")
        });
        let c: Vec<i64> = list(&want["config"]).iter().map(int).collect();
        let config = HomePlacementConfig::new(
            c[0] as u32,
            c[1] as u32,
            c[2] as u32,
            c[3] as f64 / 1000.0,
            Biome::ALL[c[4] as usize],
        )
        .and_then(|cfg| cfg.with_economy_floor(c[5] as u32, c[6] as f64))
        .expect("fixture configs are valid");
        let what = format!(
            "graph seed {graph_seed}, seed {}, config {c:?}",
            want["seed"]
        );

        match (
            home::place(seed(&want["seed"]), g, &config),
            want.get("error"),
        ) {
            (Ok(p), None) => {
                let ids: Vec<StarId> = list(&want["homes"]).iter().map(star_id).collect();
                let qualities: Vec<u64> = list(&want["qualities"]).iter().map(bits).collect();
                assert_eq!(p.home_star_ids(), ids.as_slice(), "homes for {what}");
                let got: Vec<u64> = p.home_qualities().iter().map(|q| q.to_bits()).collect();
                assert_eq!(got, qualities, "qualities for {what}");
                placed += 1;
            }
            (Err(e), Some(kind)) => {
                let got_kind = match e {
                    HomePlacementError::NotEnoughCandidates { .. } => "candidates",
                    HomePlacementError::NoSeparatedBalancedSet { .. } => "separation",
                };
                assert_eq!(got_kind, text(kind), "failure kind for {what}");
                // Same wording as the Java exception, numbers included.
                assert_eq!(e.to_string(), text(&want["message"]), "message for {what}");
                failed += 1;
            }
            (got, _) => panic!("outcome differs for {what}: rust {got:?} vs java {want}"),
        }
    }
    assert!(
        placed >= 80 && failed >= 30,
        "placed {placed}, failed {failed}"
    );
}

#[test]
fn neighbourhood_quality_matches() {
    let r = reference();
    let s = GameSeed::new(0xC0_FFEE);
    let g = lane::generate(s, &bulge_region(s)).expect("unique ids");
    let rows = list(&r["neighbourhoodQuality"]);
    assert!(rows.len() >= 40);
    for row in rows {
        let row = list(row);
        let got = home::neighbourhood_quality(s, &g, star_id(&row[0]), int(&row[1]) as u32);
        assert_eq!(
            got.to_bits(),
            bits(&row[2]),
            "quality of {} at {} hops",
            row[0],
            row[1]
        );
    }
}
