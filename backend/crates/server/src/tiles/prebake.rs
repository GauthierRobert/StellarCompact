//! Cache warming for a launched galaxy: the coarse aggregate levels every session opens on,
//! plus the fine tiles over the region where the Sovereigns are.
//!
//! Warming is nothing but [`TileCache::get`]: it triggers exactly the generation a live
//! request would and changes no response. Both warm sets are bounded and tiny next to the
//! catalog — 21 coarse tiles, and at most [`MAX_ACTIVE_TILES`] fine ones however large the
//! requested region is.

use futures_util::future::try_join_all;
use stellar_galaxy::{
    GalaxyShape, GameSeed, TileAddress,
    tile::{MAX_LEVEL, tiles_per_axis},
};

use super::cache::{TileCache, TileCacheError};

/// Upper bound on fine tiles warmed for an active region. A larger region is warmed from its
/// minimum corner, row by row, up to the cap; the rest stays generate-on-miss.
pub const MAX_ACTIVE_TILES: usize = 1024;

/// An axis-aligned world-space region (galaxy units). Corners may be given in either order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldRegion {
    /// One x bound.
    pub min_x: f64,
    /// One y bound.
    pub min_y: f64,
    /// The other x bound.
    pub max_x: f64,
    /// The other y bound.
    pub max_y: f64,
}

/// Coarse levels warmed for any shape: `0..COARSE_PREBAKE_LEVELS` (21 tiles). A big galaxy
/// has millions of aggregate tiles; only the ones every session opens on are warmed.
pub const COARSE_PREBAKE_LEVELS: u32 = 3;

/// The active-region level is not a served star-list level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("prebake level must be a star-list (fine) level in {min}..={MAX_LEVEL}, got {level}")]
pub struct NotAStarListLevel {
    /// The rejected level.
    pub level: u32,
    /// The shape's first star-list level.
    pub min: u32,
}

/// Every aggregate tile of the small galaxy; see [`coarse_tiles_in`].
#[must_use]
pub fn coarse_tiles() -> Vec<TileAddress> {
    coarse_tiles_in(GalaxyShape::SMALL)
}

/// The opening aggregate tiles of a shape: its aggregate levels below
/// [`COARSE_PREBAKE_LEVELS`], row-major within a level (every aggregate tile for `small`).
#[must_use]
pub fn coarse_tiles_in(shape: GalaxyShape) -> Vec<TileAddress> {
    (0..shape.star_list_min_level().min(COARSE_PREBAKE_LEVELS))
        .flat_map(|level| {
            let n = tiles_per_axis(level);
            (0..n).flat_map(move |y| (0..n).map(move |x| TileAddress::new(level, x, y)))
        })
        .filter_map(Result::ok)
        .collect()
}

/// The tile index on one axis containing world coordinate `w`, clamped into the grid so a
/// bound at or beyond the galaxy edge still names a legal tile.
fn tile_index_for_world(shape: GalaxyShape, level: u32, w: f64) -> u64 {
    let last = (tiles_per_axis(level) - 1) as f64;
    // In range after the clamp, so the cast is exact (NaN clamps to NaN and casts to 0).
    ((w + shape.r_max()) / shape.tile_side(level))
        .floor()
        .clamp(0.0, last) as u64
}

/// The star-list tiles at `level` overlapping `region`, row-major from its minimum corner,
/// capped at [`MAX_ACTIVE_TILES`].
///
/// # Errors
/// [`NotAStarListLevel`] if `level` is an aggregate level or beyond the served depth.
pub fn active_region_tiles(
    level: u32,
    region: WorldRegion,
) -> Result<Vec<TileAddress>, NotAStarListLevel> {
    active_region_tiles_in(GalaxyShape::SMALL, level, region)
}

/// [`active_region_tiles`] for a galaxy of the given shape.
///
/// # Errors
/// [`NotAStarListLevel`] if `level` is an aggregate level of the shape or beyond the served
/// depth.
pub fn active_region_tiles_in(
    shape: GalaxyShape,
    level: u32,
    region: WorldRegion,
) -> Result<Vec<TileAddress>, NotAStarListLevel> {
    let min = shape.star_list_min_level();
    if !(min..=MAX_LEVEL).contains(&level) {
        return Err(NotAStarListLevel { level, min });
    }
    let index = |w: f64| tile_index_for_world(shape, level, w);
    let x0 = index(region.min_x.min(region.max_x));
    let x1 = index(region.min_x.max(region.max_x));
    let y0 = index(region.min_y.min(region.max_y));
    let y1 = index(region.min_y.max(region.max_y));
    Ok((y0..=y1)
        .flat_map(|y| (x0..=x1).map(move |x| TileAddress::new(level, x, y)))
        .filter_map(Result::ok)
        .take(MAX_ACTIVE_TILES)
        .collect())
}

/// Tiles warmed concurrently by one prebake.
const WARM_WAVE: usize = 32;

/// Warms `tiles` for `seed`; returns how many were requested (hits included).
///
/// # Errors
/// The first [`TileCacheError`] if a tile could not be generated.
pub async fn warm(
    cache: &TileCache,
    seed: GameSeed,
    tiles: &[TileAddress],
) -> Result<usize, TileCacheError> {
    warm_in(cache, seed, GalaxyShape::SMALL, tiles).await
}

/// [`warm`] for a galaxy of the given shape.
///
/// # Errors
/// The first [`TileCacheError`] if a tile could not be generated.
pub async fn warm_in(
    cache: &TileCache,
    seed: GameSeed,
    shape: GalaxyShape,
    tiles: &[TileAddress],
) -> Result<usize, TileCacheError> {
    // Warm in small waves: an operator's prebake must fit under the cache's pending bound
    // and leave room for interactive misses.
    let wave = (cache.max_pending() / 2).clamp(1, WARM_WAVE);
    for chunk in tiles.chunks(wave) {
        try_join_all(
            chunk
                .iter()
                .map(|&address| cache.get_in(seed, shape, address)),
        )
        .await?;
    }
    Ok(tiles.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn region(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> WorldRegion {
        WorldRegion {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    fn address(level: u32, x: u64, y: u64) -> TileAddress {
        TileAddress::new(level, x, y).expect("valid test address")
    }

    #[test]
    fn coarse_set_is_every_aggregate_tile() {
        let tiles = coarse_tiles();
        // 1 + 4 + 16 for STAR_LIST_MIN_LEVEL = 3.
        assert_eq!(tiles.len(), 21);
        assert!(tiles.iter().all(|t| !t.is_star_list()));
        for expected in [address(0, 0, 0), address(1, 1, 1), address(2, 3, 3)] {
            assert!(tiles.contains(&expected));
        }
    }

    #[test]
    fn world_coordinates_map_to_clamped_tile_indices() {
        assert_eq!(tile_index_for_world(GalaxyShape::SMALL, 4, 0.0), 8);
        assert_eq!(tile_index_for_world(GalaxyShape::SMALL, 4, -0.001), 7);
        assert_eq!(tile_index_for_world(GalaxyShape::SMALL, 4, -1000.0), 0);
        assert_eq!(tile_index_for_world(GalaxyShape::SMALL, 4, -5000.0), 0);
        assert_eq!(tile_index_for_world(GalaxyShape::SMALL, 4, 999.9), 15);
        assert_eq!(tile_index_for_world(GalaxyShape::SMALL, 4, 1000.0), 15);
        assert_eq!(tile_index_for_world(GalaxyShape::SMALL, 4, 1e300), 15);
        assert_eq!(tile_index_for_world(GalaxyShape::SMALL, 4, f64::NAN), 0);
    }

    #[test]
    fn active_region_covers_the_overlapping_tiles() {
        // Level 4 tiles are 125 units wide: [-100, 100] spans columns/rows 7..=8.
        let tiles = active_region_tiles(4, region(-100.0, -100.0, 100.0, 100.0)).expect("fine");
        assert_eq!(
            tiles,
            [
                address(4, 7, 7),
                address(4, 8, 7),
                address(4, 7, 8),
                address(4, 8, 8)
            ]
        );
        // Corners in either order name the same region.
        assert_eq!(
            active_region_tiles(4, region(100.0, 100.0, -100.0, -100.0)).expect("fine"),
            tiles
        );
        // A point region is its containing tile.
        assert_eq!(
            active_region_tiles(4, region(0.0, 0.0, 0.0, 0.0)).expect("fine"),
            [address(4, 8, 8)]
        );
    }

    #[test]
    fn active_region_is_bounded_by_the_cap() {
        let whole_galaxy = region(-1000.0, -1000.0, 1000.0, 1000.0);
        let tiles = active_region_tiles(12, whole_galaxy).expect("fine");
        assert_eq!(tiles.len(), MAX_ACTIVE_TILES);
        assert_eq!(tiles[0], address(12, 0, 0));
        // The deepest level addresses 2^40 tiles; the cap makes that irrelevant.
        assert_eq!(
            active_region_tiles(MAX_LEVEL, whole_galaxy)
                .expect("fine")
                .len(),
            MAX_ACTIVE_TILES
        );
        assert_eq!(
            active_region_tiles(3, whole_galaxy).expect("fine").len(),
            64
        );
    }

    #[test]
    fn active_region_rejects_coarse_and_unserved_levels() {
        let r = region(0.0, 0.0, 1.0, 1.0);
        assert_eq!(
            active_region_tiles(2, r),
            Err(NotAStarListLevel { level: 2, min: 3 })
        );
        assert_eq!(
            active_region_tiles(0, r),
            Err(NotAStarListLevel { level: 0, min: 3 })
        );
        assert_eq!(
            active_region_tiles(MAX_LEVEL + 1, r),
            Err(NotAStarListLevel {
                level: MAX_LEVEL + 1,
                min: 3
            })
        );
    }

    #[test]
    fn big_shapes_warm_a_bounded_set_at_their_own_levels() {
        for shape in GalaxyShape::ALL {
            // Never the millions of aggregate tiles of a big galaxy: the opening levels only.
            assert_eq!(coarse_tiles_in(shape).len(), 21, "{shape}");
        }
        let shape = GalaxyShape::COLOSSAL;
        let r = region(1_000_000.0, -500_000.0, 1_000_600.0, -499_400.0);
        assert_eq!(
            active_region_tiles_in(shape, 13, r),
            Err(NotAStarListLevel { level: 13, min: 14 })
        );
        let tiles = active_region_tiles_in(shape, 14, r).expect("fine");
        assert!((4..=16).contains(&tiles.len()), "{}", tiles.len());
        for t in &tiles {
            let b = shape.tile_bounds(*t);
            assert!(b.max_x > 1_000_000.0 && b.min_x < 1_000_600.0);
        }
        // A region covering the whole galaxy is capped, not enumerated.
        let all = region(-3e6, -3e6, 3e6, 3e6);
        assert_eq!(
            active_region_tiles_in(shape, 20, all).expect("fine").len(),
            MAX_ACTIVE_TILES
        );
    }

    #[tokio::test]
    async fn warming_fills_the_cache_and_is_idempotent() {
        let cache = TileCache::new(100_000);
        let seed = GameSeed::new(2024);
        let coarse = coarse_tiles();
        let active = active_region_tiles(4, region(-200.0, -200.0, 200.0, 200.0)).expect("fine");

        assert_eq!(warm(&cache, seed, &coarse).await, Ok(21));
        assert_eq!(cache.len(), 21);
        assert!(coarse.iter().all(|&t| cache.contains(seed, t)));

        assert_eq!(warm(&cache, seed, &active).await, Ok(active.len()));
        assert!(active.len() > 4);
        assert_eq!(cache.len(), 21 + active.len());
        assert!(cache.contains(seed, address(4, 8, 8)));

        // Re-warming hits the cache; no new entries appear.
        assert_eq!(warm(&cache, seed, &coarse).await, Ok(21));
        assert_eq!(cache.len(), 21 + active.len());
    }
}
