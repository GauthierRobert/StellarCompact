//! Generates a tile from `(gameSeed, shape, address)` by calling the pure galaxy crate.
//!
//! Nothing here is stored and nothing here reads mutable state: the same inputs give a
//! byte-identical payload on every call and every machine, so the HTTP layer may cache the
//! encoded body forever.
//!
//! # Bounded work, at every level of every shape
//!
//! * A **star-list** tile enumerates the placement cells its footprint overlaps — at most
//!   5 x 5 at the first star-list level of any shape (that is how the level is derived, see
//!   [`GalaxyShape::star_list_min_level`]), fewer below.
//! * An **aggregate** tile never enumerates its footprint, which can hold billions of stars:
//!   it takes 64 density samples and generates at most 256 sampled cells for its
//!   representative stars ([`stellar_galaxy::aggregate`]).
//!
//! So no tile costs more than a few thousand star candidates, whatever the galaxy size.

use stellar_galaxy::{GalaxyShape, GameSeed, TileAddress, TileBounds, aggregate, catalog};

use super::payload::{
    AggregateTile, ColorStats, Impostor, SCHEMA_VERSION, StarDto, StarListTile, TilePayload,
};

/// The tile at `address` of the small galaxy.
#[must_use]
pub fn generate(seed: GameSeed, address: TileAddress) -> TilePayload {
    generate_in(seed, GalaxyShape::SMALL, address)
}

/// The tile at `address` of a galaxy of the given shape: an aggregate below the shape's
/// star-list boundary, a star list from it down.
#[must_use]
pub fn generate_in(seed: GameSeed, shape: GalaxyShape, address: TileAddress) -> TilePayload {
    let bbox = shape.tile_bounds(address);
    if shape.is_star_list_level(address.level()) {
        TilePayload::StarList(star_list(seed, shape, address, bbox))
    } else {
        TilePayload::Aggregate(aggregate_tile(seed, shape, address, bbox))
    }
}

/// Generates and serialises the small-galaxy tile.
///
/// # Errors
/// See [`generate_json_in`].
pub fn generate_json(seed: GameSeed, address: TileAddress) -> Result<Vec<u8>, serde_json::Error> {
    generate_json_in(seed, GalaxyShape::SMALL, address)
}

/// Generates and serialises the tile: the exact identity bytes the endpoint serves.
///
/// # Errors
/// Only if JSON serialisation fails, which the payload types rule out (no maps with
/// non-string keys, no fallible `Serialize` impls); surfaced rather than unwrapped.
pub fn generate_json_in(
    seed: GameSeed,
    shape: GalaxyShape,
    address: TileAddress,
) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&generate_in(seed, shape, address))
}

/// The bounded summary of a coarse tile: density impostors (the seed-independent glow of
/// the galaxy's fixed shape at this tile's resolution) and a capped sample of real stars.
fn aggregate_tile(
    seed: GameSeed,
    shape: GalaxyShape,
    address: TileAddress,
    bbox: TileBounds,
) -> AggregateTile {
    let summary = aggregate::summarise(seed, shape, &bbox);
    AggregateTile {
        level: address.level(),
        x: address.x(),
        y: address.y(),
        shape: shape.name(),
        bbox,
        impostors: summary
            .impostors
            .iter()
            .map(|s| Impostor {
                x: s.x,
                y: s.y,
                weight: s.weight,
            })
            .collect(),
        stars: summary
            .representatives
            .into_iter()
            .map(StarDto::from)
            .collect(),
        color_stats: ColorStats {
            avg_density: summary.avg_density,
            peak_density: summary.peak_density,
            sample_count: summary.sample_count,
            estimated_stars: summary.estimated_stars,
        },
        schema_version: SCHEMA_VERSION,
    }
}

/// Every catalog star inside the footprint, in unsigned-id order. Work is bounded by the
/// cells the footprint overlaps (at most 5x5 at the first star-list level), never the catalog.
fn star_list(
    seed: GameSeed,
    shape: GalaxyShape,
    address: TileAddress,
    bbox: TileBounds,
) -> StarListTile {
    StarListTile {
        level: address.level(),
        x: address.x(),
        y: address.y(),
        shape: shape.name(),
        bbox,
        stars: catalog::tile_stars_in(seed, shape, &bbox)
            .into_iter()
            .map(StarDto::from)
            .collect(),
        schema_version: SCHEMA_VERSION,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use stellar_galaxy::{
        Cell, StarId,
        aggregate::{MAX_IMPOSTORS, MAX_REPRESENTATIVES},
        catalog::{CellRange, generate_cell},
        tile::STAR_LIST_MIN_LEVEL,
    };

    use super::*;

    fn address(level: u32, x: u64, y: u64) -> TileAddress {
        TileAddress::new(level, x, y).expect("valid test address")
    }

    fn json_of(seed: i64, level: u32, x: u64, y: u64) -> Value {
        let bytes = generate_json(GameSeed::new(seed), address(level, x, y)).expect("serialises");
        serde_json::from_slice(&bytes).expect("valid JSON")
    }

    #[test]
    fn level_0_is_aggregate_and_fine_levels_are_star_lists() {
        let seed = GameSeed::new(1);
        assert!(matches!(
            generate(seed, address(0, 0, 0)),
            TilePayload::Aggregate(_)
        ));
        assert!(matches!(
            generate(seed, address(STAR_LIST_MIN_LEVEL - 1, 0, 0)),
            TilePayload::Aggregate(_)
        ));
        assert!(matches!(
            generate(seed, address(STAR_LIST_MIN_LEVEL, 4, 4)),
            TilePayload::StarList(_)
        ));
    }

    #[test]
    fn level_0_single_tile_covers_the_whole_galaxy() {
        let TilePayload::Aggregate(tile) = generate(GameSeed::new(1), address(0, 0, 0)) else {
            panic!("level 0 is an aggregate");
        };
        assert_eq!(tile.bbox, TileBounds::new(-1000.0, -1000.0, 1000.0, 1000.0));
        assert_eq!(tile.color_stats.sample_count, 64);
        assert!(tile.impostors.len() <= MAX_IMPOSTORS);
        assert!(!tile.impostors.is_empty());
        assert!(
            tile.impostors
                .windows(2)
                .all(|w| w[0].weight >= w[1].weight)
        );
        assert_eq!(tile.color_stats.peak_density, tile.impostors[0].weight);
        assert!(tile.color_stats.avg_density > 0.0);
        assert!(tile.color_stats.avg_density <= tile.color_stats.peak_density);
    }

    #[test]
    fn aggregate_glow_is_independent_of_the_seed_but_its_stars_are_not() {
        let (TilePayload::Aggregate(a), TilePayload::Aggregate(b)) = (
            generate(GameSeed::new(1), address(2, 1, 2)),
            generate(GameSeed::new(-99), address(2, 1, 2)),
        ) else {
            panic!("level 2 is an aggregate");
        };
        // The impostors and stats are the galaxy's fixed shape …
        assert_eq!(a.impostors, b.impostors);
        assert_eq!(a.color_stats, b.color_stats);
        // … the representative stars are that seed's real stars.
        assert_ne!(a.stars, b.stars);
        assert!(!a.stars.is_empty() && a.stars.len() <= MAX_REPRESENTATIVES);
        assert!(a.stars.iter().all(|s| a.bbox.contains(s.x, s.y)));
        assert!(
            a.stars
                .windows(2)
                .all(|w| w[0].brightness >= w[1].brightness)
        );
    }

    /// Every representative star of an aggregate tile is a star of the star-list tiles
    /// below it: zooming in only adds stars.
    #[test]
    fn aggregate_stars_reappear_in_the_star_lists_below() {
        for shape in [GalaxyShape::SMALL, GalaxyShape::COLOSSAL] {
            let first = shape.star_list_min_level();
            let mid = (1u64 << (first - 1)) / 2;
            let parent = address(first - 1, mid, mid);
            let TilePayload::Aggregate(agg) = generate_in(GameSeed::new(42), shape, parent) else {
                panic!("aggregate level");
            };
            let children: Vec<StarDto> = parent
                .children()
                .expect("not the deepest level")
                .into_iter()
                .flat_map(|child| match generate_in(GameSeed::new(42), shape, child) {
                    TilePayload::StarList(t) => t.stars,
                    TilePayload::Aggregate(_) => panic!("star-list level"),
                })
                .collect();
            assert!(!agg.stars.is_empty());
            for star in &agg.stars {
                assert!(children.contains(star), "{shape}: {star:?} missing below");
            }
        }
    }

    /// The scale guarantee: random tiles at EVERY level of EVERY shape — including the
    /// billion-star class — are generated from a bounded number of cells, into a bounded
    /// payload, in bounded time. Nothing here depends on how many stars the tile covers.
    #[test]
    fn generation_is_bounded_at_every_level_of_every_shape() {
        use std::time::{Duration, Instant};
        use stellar_galaxy::aggregate::REP_GRID;

        const TILES_PER_LEVEL: u64 = 24;
        /// Generous for an unoptimised build on a loaded machine; release is ~100x faster.
        const PER_TILE: Duration = Duration::from_millis(250);

        let seed = GameSeed::new(0xC0_FFEE);
        let mut worst = Duration::ZERO;
        let mut generated = 0u32;
        for shape in GalaxyShape::ALL {
            for level in 0..=shape.max_level() {
                let n = 1u64 << level;
                for i in 0..TILES_PER_LEVEL.min(n * n) {
                    // A deterministic scatter that always includes the dense core tile.
                    let (x, y) = if i == 0 {
                        (n / 2, n / 2)
                    } else {
                        (
                            i.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17) % n,
                            i.wrapping_mul(0xBF58_476D_1CE4_E5B9).rotate_left(29) % n,
                        )
                    };
                    let addr = address(level, x, y);
                    let bbox = shape.tile_bounds(addr);
                    let cells = CellRange::covering(&bbox).cell_count();
                    let started = Instant::now();
                    let payload = generate_in(seed, shape, addr);
                    let took = started.elapsed();
                    worst = worst.max(took);
                    generated += 1;
                    assert!(took < PER_TILE, "{shape} {level}/{x}/{y} took {took:?}");
                    match payload {
                        TilePayload::StarList(t) => {
                            assert!(shape.is_star_list_level(level));
                            // At most 5 x 5 cells (6 x 6 when the footprint straddles cells).
                            assert!(cells <= 36, "{shape} L{level}: {cells} cells");
                            assert!(t.stars.len() <= 36 * 12);
                            assert!(t.stars.iter().all(|s| bbox.contains(s.x, s.y)));
                        }
                        TilePayload::Aggregate(t) => {
                            assert!(!shape.is_star_list_level(level));
                            // The footprint may hold billions of cells; the work never does.
                            assert!(cells >= 100);
                            assert!(t.stars.len() <= MAX_REPRESENTATIVES);
                            assert!(t.impostors.len() <= MAX_IMPOSTORS);
                            let sampled = stellar_galaxy::aggregate::summarise(seed, shape, &bbox)
                                .sampled_cells;
                            assert!(sampled <= REP_GRID * REP_GRID);
                        }
                    }
                }
            }
        }
        assert!(generated > 1500, "{generated} tiles");
        // The whole-galaxy tile of the billion-star class covers ~1.7e9 cells.
        let root = GalaxyShape::COLOSSAL.tile_bounds(address(0, 0, 0));
        assert!(CellRange::covering(&root).cell_count() > 1_000_000_000);
        eprintln!("bounded generation: {generated} tiles, worst {worst:?}");
    }

    #[test]
    fn the_same_address_is_a_different_tile_in_each_shape() {
        let seed = GameSeed::new(7);
        let addr = address(5, 16, 16);
        let TilePayload::StarList(small) = generate_in(seed, GalaxyShape::SMALL, addr) else {
            panic!("level 5 lists stars in the small galaxy");
        };
        let TilePayload::Aggregate(big) = generate_in(seed, GalaxyShape::COLOSSAL, addr) else {
            panic!("level 5 is an aggregate in the colossal galaxy");
        };
        assert_eq!((small.shape, big.shape), ("small", "colossal"));
        assert_eq!(big.bbox.min_x, 0.0);
        assert_eq!(big.bbox.max_x, 128_000.0);
        assert!(big.color_stats.estimated_stars > 1e6);
        assert_eq!(generate(seed, addr), TilePayload::StarList(small));
    }

    #[test]
    fn stars_are_contained_in_the_tile_bbox() {
        let TilePayload::StarList(tile) = generate(GameSeed::new(42), address(4, 8, 8)) else {
            panic!("level 4 is a star list");
        };
        assert!(!tile.stars.is_empty());
        assert!(tile.stars.iter().all(|s| tile.bbox.contains(s.x, s.y)));
    }

    #[test]
    fn generation_is_identical_for_the_same_address() {
        let seed = GameSeed::new(777);
        assert_eq!(
            generate(seed, address(4, 8, 8)),
            generate(seed, address(4, 8, 8))
        );
        assert_eq!(
            generate_json(seed, address(4, 8, 8)).expect("serialises"),
            generate_json(seed, address(4, 8, 8)).expect("serialises")
        );
        assert_ne!(
            generate(seed, address(4, 8, 8)),
            generate(GameSeed::new(778), address(4, 8, 8))
        );
    }

    /// The parity proof: a fine tile holds exactly the catalog stars of the cells its
    /// footprint overlaps that fall inside it, in unsigned-id order.
    #[test]
    fn fine_tile_stars_match_the_catalog_for_covered_cells() {
        let seed = GameSeed::new(42);
        let addr = address(4, 8, 8);
        let TilePayload::StarList(tile) = generate(seed, addr) else {
            panic!("level 4 is a star list");
        };
        let bbox = addr.bounds();
        let mut expected: Vec<_> = CellRange::covering(&bbox)
            .cells()
            .flat_map(|cell: Cell| generate_cell(seed, cell))
            .filter(|s| bbox.contains(s.x, s.y))
            .collect();
        expected.sort_by(|a, b| a.id.cmp_unsigned(&b.id));
        assert!(!expected.is_empty());
        assert_eq!(tile.stars.len(), expected.len());
        for (star, want) in tile.stars.iter().zip(&expected) {
            assert_eq!(star.local_id, want.id);
            assert_eq!(star.x.to_bits(), want.x.to_bits());
            assert_eq!(star.y.to_bits(), want.y.to_bits());
            assert_eq!(star.spectral, want.spectral);
            assert_eq!(star.brightness.to_bits(), want.brightness.to_bits());
            assert_eq!(star.size.to_bits(), want.size.to_bits());
        }
    }

    #[test]
    fn aggregate_wire_shape() {
        let tile = json_of(42, 1, 1, 0);
        let object = tile.as_object().expect("object");
        let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "bbox",
                "colorStats",
                "impostors",
                "kind",
                "level",
                "schemaVersion",
                "shape",
                "stars",
                "x",
                "y"
            ]
        );
        assert_eq!(tile["shape"], "small");
        assert!(tile["colorStats"]["estimatedStars"].is_f64());
        let star = tile["stars"][0].as_object().expect("representative star");
        let mut star_keys: Vec<_> = star.keys().map(String::as_str).collect();
        star_keys.sort_unstable();
        assert_eq!(
            star_keys,
            ["brightness", "localId", "size", "spectral", "x", "y"]
        );
        assert_eq!(tile["kind"], "aggregate");
        assert_eq!(tile["level"], json!(1));
        assert_eq!(tile["x"], json!(1));
        assert_eq!(tile["y"], json!(0));
        assert_eq!(tile["schemaVersion"], json!(SCHEMA_VERSION));
        assert_eq!(
            tile["bbox"],
            json!({"minX": 0.0, "minY": -1000.0, "maxX": 1000.0, "maxY": 0.0})
        );
        assert_eq!(tile["colorStats"]["sampleCount"], json!(64));
        assert!(tile["colorStats"]["avgDensity"].is_f64());
        assert!(tile["colorStats"]["peakDensity"].is_f64());
        let impostor = tile["impostors"][0].as_object().expect("impostor");
        let mut keys: Vec<_> = impostor.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["weight", "x", "y"]);
    }

    #[test]
    fn star_list_wire_shape_has_string_ids_and_no_active_pointer() {
        let tile = json_of(42, 3, 4, 4);
        let object = tile.as_object().expect("object");
        let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "bbox",
                "kind",
                "level",
                "schemaVersion",
                "shape",
                "stars",
                "x",
                "y"
            ]
        );
        assert_eq!(tile["kind"], "starlist");
        assert_eq!(tile["schemaVersion"], json!(3));
        assert_eq!(
            tile["bbox"],
            json!({"minX": 0.0, "minY": 0.0, "maxX": 250.0, "maxY": 250.0})
        );

        let stars = tile["stars"].as_array().expect("stars");
        assert!(stars.len() > 10);
        let mut previous = None;
        let mut beyond_safe_integer = 0;
        for star in stars {
            let object = star.as_object().expect("star");
            let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
            keys.sort_unstable();
            // No `activeSystemId`: a mutable pointer never enters the immutable body.
            assert_eq!(
                keys,
                ["brightness", "localId", "size", "spectral", "x", "y"]
            );
            let id = star["localId"].as_str().expect("localId is a string");
            let parsed = StarId::from_unsigned_str(id).expect("unsigned decimal");
            assert_eq!(parsed.to_unsigned_string(), id, "canonical form");
            assert!(previous < Some(parsed.to_bits()), "unsigned-id order");
            previous = Some(parsed.to_bits());
            if parsed.to_bits() > (1 << 53) {
                beyond_safe_integer += 1;
            }
            assert!(star["x"].is_f64() && star["y"].is_f64());
            assert!(star["brightness"].is_f64() && star["size"].is_f64());
            assert!(
                ["O", "B", "A", "F", "G", "K", "M"]
                    .contains(&star["spectral"].as_str().expect("spectral"))
            );
        }
        // The reason ids are strings: almost every id is beyond 2^53.
        assert!(beyond_safe_integer > stars.len() / 2);
    }
}
