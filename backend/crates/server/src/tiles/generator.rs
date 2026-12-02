//! Generates a tile from `(gameSeed, address)` by calling the pure galaxy crate.
//!
//! Nothing here is stored and nothing here reads mutable state: the same inputs give a
//! byte-identical payload on every call and every machine, so the HTTP layer may cache the
//! encoded body forever.

use stellar_galaxy::{GameSeed, TileAddress, TileBounds, catalog, density};

use super::payload::{
    AggregateTile, ColorStats, Impostor, SCHEMA_VERSION, StarDto, StarListTile, TilePayload,
};

/// Density samples per axis when summarising a coarse tile region.
const AGG_SAMPLES_PER_AXIS: u32 = 8;

/// Cap on impostors emitted per aggregate tile (bounded payload).
const MAX_IMPOSTORS: usize = 64;

/// The tile at `address`: an aggregate below the star-list boundary, a star list from it down.
#[must_use]
pub fn generate(seed: GameSeed, address: TileAddress) -> TilePayload {
    let bbox = address.bounds();
    if address.is_star_list() {
        TilePayload::StarList(star_list(seed, address, bbox))
    } else {
        TilePayload::Aggregate(aggregate(address, bbox))
    }
}

/// Generates and serialises the tile: the exact identity bytes the endpoint serves.
///
/// # Errors
/// Only if JSON serialisation fails, which the payload types rule out (no maps with
/// non-string keys, no fallible `Serialize` impls); surfaced rather than unwrapped.
pub fn generate_json(seed: GameSeed, address: TileAddress) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&generate(seed, address))
}

/// Samples the density field on a grid over the region for the stats and keeps the densest
/// sample points as impostors. Independent of the seed: the field is the galaxy's fixed shape.
fn aggregate(address: TileAddress, bbox: TileBounds) -> AggregateTile {
    let step_x = (bbox.max_x - bbox.min_x) / f64::from(AGG_SAMPLES_PER_AXIS);
    let step_y = (bbox.max_y - bbox.min_y) / f64::from(AGG_SAMPLES_PER_AXIS);

    let mut impostors = Vec::with_capacity((AGG_SAMPLES_PER_AXIS * AGG_SAMPLES_PER_AXIS) as usize);
    let mut sum = 0.0_f64;
    let mut peak = 0.0_f64;
    let mut samples = 0_u32;
    for iy in 0..AGG_SAMPLES_PER_AXIS {
        for ix in 0..AGG_SAMPLES_PER_AXIS {
            let x = bbox.min_x + (f64::from(ix) + 0.5) * step_x;
            let y = bbox.min_y + (f64::from(iy) + 0.5) * step_y;
            let weight = density::density_at(x, y);
            sum += weight;
            samples += 1;
            if weight > peak {
                peak = weight;
            }
            if weight > 0.0 {
                impostors.push(Impostor { x, y, weight });
            }
        }
    }

    // Brightest first. The sort is stable over a deterministic sample order, so ties keep
    // their row-major position.
    impostors.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    impostors.truncate(MAX_IMPOSTORS);

    AggregateTile {
        level: address.level(),
        x: address.x(),
        y: address.y(),
        bbox,
        impostors,
        color_stats: ColorStats {
            avg_density: if samples == 0 {
                0.0
            } else {
                sum / f64::from(samples)
            },
            peak_density: peak,
            sample_count: samples,
        },
        schema_version: SCHEMA_VERSION,
    }
}

/// Every catalog star inside the footprint, in unsigned-id order. Work is bounded by the
/// cells the footprint overlaps (at most 5x5 at the first star-list level), never the catalog.
fn star_list(seed: GameSeed, address: TileAddress, bbox: TileBounds) -> StarListTile {
    StarListTile {
        level: address.level(),
        x: address.x(),
        y: address.y(),
        bbox,
        stars: catalog::tile_stars(seed, &bbox)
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
    fn aggregate_is_independent_of_the_seed() {
        assert_eq!(
            generate(GameSeed::new(1), address(2, 1, 2)),
            generate(GameSeed::new(-99), address(2, 1, 2))
        );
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
                "x",
                "y"
            ]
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
            ["bbox", "kind", "level", "schemaVersion", "stars", "x", "y"]
        );
        assert_eq!(tile["kind"], "starlist");
        assert_eq!(tile["schemaVersion"], json!(2));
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
