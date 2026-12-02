//! Cache warming for a launched galaxy: the coarse aggregate levels every session opens on,
//! plus the fine tiles over the region where the Sovereigns are.
//!
//! Warming is nothing but [`TileCache::get`]: it triggers exactly the generation a live
//! request would and changes no response. Both warm sets are bounded and tiny next to the
//! catalog — 21 coarse tiles, and at most [`MAX_ACTIVE_TILES`] fine ones however large the
//! requested region is.

use futures_util::future::try_join_all;
use stellar_galaxy::{
    GameSeed, TileAddress,
    constants::R_MAX,
    tile::{MAX_LEVEL, STAR_LIST_MIN_LEVEL, tile_side, tiles_per_axis},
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

/// The active-region level is not a served star-list level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "prebake level must be a star-list (fine) level in {STAR_LIST_MIN_LEVEL}..={MAX_LEVEL}, got {0}"
)]
pub struct NotAStarListLevel(pub u32);

/// Every aggregate tile: levels `0..STAR_LIST_MIN_LEVEL`, row-major within a level.
#[must_use]
pub fn coarse_tiles() -> Vec<TileAddress> {
    (0..STAR_LIST_MIN_LEVEL)
        .flat_map(|level| {
            let n = tiles_per_axis(level);
            (0..n).flat_map(move |y| (0..n).map(move |x| TileAddress::new(level, x, y)))
        })
        .filter_map(Result::ok)
        .collect()
}

/// The tile index on one axis containing world coordinate `w`, clamped into the grid so a
/// bound at or beyond the galaxy edge still names a legal tile.
fn tile_index_for_world(level: u32, w: f64) -> u64 {
    let last = (tiles_per_axis(level) - 1) as f64;
    // In range after the clamp, so the cast is exact (NaN clamps to NaN and casts to 0).
    ((w + R_MAX) / tile_side(level)).floor().clamp(0.0, last) as u64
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
    if !(STAR_LIST_MIN_LEVEL..=MAX_LEVEL).contains(&level) {
        return Err(NotAStarListLevel(level));
    }
    let x0 = tile_index_for_world(level, region.min_x.min(region.max_x));
    let x1 = tile_index_for_world(level, region.min_x.max(region.max_x));
    let y0 = tile_index_for_world(level, region.min_y.min(region.max_y));
    let y1 = tile_index_for_world(level, region.min_y.max(region.max_y));
    Ok((y0..=y1)
        .flat_map(|y| (x0..=x1).map(move |x| TileAddress::new(level, x, y)))
        .filter_map(Result::ok)
        .take(MAX_ACTIVE_TILES)
        .collect())
}

/// Warms `tiles` for `seed`; returns how many were requested (hits included).
///
/// # Errors
/// The first [`TileCacheError`] if a tile could not be generated.
pub async fn warm(
    cache: &TileCache,
    seed: GameSeed,
    tiles: &[TileAddress],
) -> Result<usize, TileCacheError> {
    // The cache bounds concurrent generation itself; the futures are cheap to hold.
    try_join_all(tiles.iter().map(|&address| cache.get(seed, address))).await?;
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
        assert_eq!(tile_index_for_world(4, 0.0), 8);
        assert_eq!(tile_index_for_world(4, -0.001), 7);
        assert_eq!(tile_index_for_world(4, -1000.0), 0);
        assert_eq!(tile_index_for_world(4, -5000.0), 0);
        assert_eq!(tile_index_for_world(4, 999.9), 15);
        assert_eq!(tile_index_for_world(4, 1000.0), 15);
        assert_eq!(tile_index_for_world(4, 1e300), 15);
        assert_eq!(tile_index_for_world(4, f64::NAN), 0);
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
        assert_eq!(active_region_tiles(2, r), Err(NotAStarListLevel(2)));
        assert_eq!(active_region_tiles(0, r), Err(NotAStarListLevel(0)));
        assert_eq!(
            active_region_tiles(MAX_LEVEL + 1, r),
            Err(NotAStarListLevel(MAX_LEVEL + 1))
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
