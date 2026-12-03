//! The O(visible) catalog facade: fully-derived [`CatalogStar`]s for a cell or
//! a world-space bounding box.
//!
//! This is the function both the server and the TypeScript client implement
//! identically (`docs/specs/procedural-catalog-algorithm.md`): placement from
//! [`crate::starfield`] joined with the visual slice of [`crate::system`]. It
//! adds no randomness of its own.
//!
//! Tile generation is the hot path at scale, so everything here is available
//! in a streaming, allocation-free form ([`cell_stars`], [`for_each_in_bounds`])
//! next to the `Vec` conveniences.

use crate::shape::GalaxyShape;
use crate::star::{CatalogStar, Cell, GameSeed, Star, cell_index};
use crate::starfield;
use crate::system::star_attributes;
use crate::tile::TileBounds;

/// The catalog stars of one cell, in placement (candidate-index) order.
#[must_use]
pub fn generate_cell(seed: GameSeed, cell: Cell) -> Vec<CatalogStar> {
    cell_stars(seed, cell).collect()
}

/// Allocation-free iterator over the catalog stars of one cell.
pub fn cell_stars(seed: GameSeed, cell: Cell) -> impl Iterator<Item = CatalogStar> {
    starfield::cell_stars(seed, cell).map(move |star| derive_star(seed, star))
}

/// The catalog stars of one cell of a galaxy of the given shape.
pub fn cell_stars_in(
    seed: GameSeed,
    shape: GalaxyShape,
    cell: Cell,
) -> impl Iterator<Item = CatalogStar> {
    starfield::cell_stars_in(seed, shape, cell).map(move |star| derive_star(seed, star))
}

/// Joins a placed star with its derived spectral class, brightness and size.
#[inline]
#[must_use]
pub fn derive_star(seed: GameSeed, star: Star) -> CatalogStar {
    let attrs = star_attributes(seed, star.id);
    CatalogStar {
        id: star.id,
        x: star.pos.x,
        y: star.pos.y,
        spectral: attrs.spectral,
        brightness: attrs.brightness,
        size: attrs.size,
    }
}

/// The inclusive block of cells overlapping a bounding box.
///
/// The upper edge is nudged in by `1e-9` so a box whose exclusive max lies
/// exactly on a cell boundary does not pull in the next row/column (the same
/// rule the tile service has always used).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellRange {
    /// First cell column.
    pub min_x: i32,
    /// First cell row.
    pub min_y: i32,
    /// Last cell column (inclusive).
    pub max_x: i32,
    /// Last cell row (inclusive).
    pub max_y: i32,
}

impl CellRange {
    /// The cells overlapping `bounds`.
    #[must_use]
    pub fn covering(bounds: &TileBounds) -> Self {
        Self {
            min_x: cell_index(bounds.min_x),
            min_y: cell_index(bounds.min_y),
            max_x: cell_index(bounds.max_x - 1e-9),
            max_y: cell_index(bounds.max_y - 1e-9),
        }
    }

    /// Number of cells in the range (0 if it is empty/inverted).
    #[must_use]
    pub fn cell_count(&self) -> u64 {
        let span = |lo: i32, hi: i32| u64::try_from(i64::from(hi) - i64::from(lo) + 1).unwrap_or(0);
        span(self.min_x, self.max_x).saturating_mul(span(self.min_y, self.max_y))
    }

    /// The cells in row-major order (rows ascending, columns ascending within).
    pub fn cells(&self) -> impl Iterator<Item = Cell> + use<> {
        let (min_x, max_x) = (self.min_x, self.max_x);
        (self.min_y..=self.max_y).flat_map(move |y| (min_x..=max_x).map(move |x| Cell::new(x, y)))
    }
}

/// Streams every catalog star inside `bounds` (min-inclusive, max-exclusive)
/// to `visit`, without allocating.
///
/// Order is deterministic: cells in row-major order, candidate order within a
/// cell. Work is proportional to the cells the box overlaps — callers decide
/// which boxes are small enough to enumerate (the tile scheme only lists stars
/// from [`STAR_LIST_MIN_LEVEL`](crate::tile::STAR_LIST_MIN_LEVEL) down).
pub fn for_each_in_bounds(seed: GameSeed, bounds: &TileBounds, visit: impl FnMut(CatalogStar)) {
    for_each_in_bounds_in(seed, GalaxyShape::SMALL, bounds, visit);
}

/// [`for_each_in_bounds`] for a galaxy of the given shape.
pub fn for_each_in_bounds_in(
    seed: GameSeed,
    shape: GalaxyShape,
    bounds: &TileBounds,
    mut visit: impl FnMut(CatalogStar),
) {
    for cell in CellRange::covering(bounds).cells() {
        for star in starfield::cell_stars_in(seed, shape, cell).clipped_to(*bounds) {
            visit(derive_star(seed, star));
        }
    }
}

/// Every catalog star inside `bounds`, in [`for_each_in_bounds`] order.
#[must_use]
pub fn stars_in_bounds(seed: GameSeed, bounds: &TileBounds) -> Vec<CatalogStar> {
    let mut out = Vec::new();
    for_each_in_bounds(seed, bounds, |star| out.push(star));
    out
}

/// The star list of a tile footprint as the tile service serves it: every
/// star inside `bounds`, sorted by **unsigned** id so the order is independent
/// of cell iteration.
#[must_use]
pub fn tile_stars(seed: GameSeed, bounds: &TileBounds) -> Vec<CatalogStar> {
    tile_stars_in(seed, GalaxyShape::SMALL, bounds)
}

/// [`tile_stars`] for a galaxy of the given shape.
#[must_use]
pub fn tile_stars_in(seed: GameSeed, shape: GalaxyShape, bounds: &TileBounds) -> Vec<CatalogStar> {
    let mut out = Vec::new();
    for_each_in_bounds_in(seed, shape, bounds, |star| out.push(star));
    out.sort_unstable_by(|a, b| a.id.cmp_unsigned(&b.id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::MAX_CANDIDATES_PER_CELL;
    use crate::system;
    use crate::tile::TileAddress;

    const SEED: GameSeed = GameSeed::new(0xC0_FFEE);

    #[test]
    fn generation_is_per_cell_and_bounded() {
        let target = Cell::new(2, 2);
        let clean = generate_cell(SEED, target);
        for cx in -20..=20 {
            for cy in -20..=20 {
                let other = generate_cell(SEED, Cell::new(cx, cy));
                assert!(other.len() <= MAX_CANDIDATES_PER_CELL as usize);
            }
        }
        assert_eq!(clean, generate_cell(SEED, target));
    }

    #[test]
    fn catalog_star_joins_placement_and_system() {
        for star in starfield::generate(SEED, Cell::new(0, 0)) {
            let derived = derive_star(SEED, star);
            let sys = system::generate(SEED, star.id);
            assert_eq!(derived.id, star.id);
            assert_eq!((derived.x, derived.y), (star.pos.x, star.pos.y));
            assert_eq!(derived.spectral, sys.spectral);
            assert_eq!(derived.brightness.to_bits(), sys.brightness.to_bits());
            assert_eq!(derived.size.to_bits(), sys.size.to_bits());
        }
    }

    #[test]
    fn cell_range_matches_the_tile_service_rule() {
        let b = TileBounds::new(-250.0, 0.0, 0.0, 250.0);
        let r = CellRange::covering(&b);
        assert_eq!((r.min_x, r.max_x, r.min_y, r.max_y), (-5, -1, 0, 4));
        assert_eq!(r.cell_count(), 25);
        assert_eq!(r.cells().count(), 25);
        assert_eq!(r.cells().next(), Some(Cell::new(-5, 0)));
        assert_eq!(r.cells().nth(1), Some(Cell::new(-4, 0)));
    }

    #[test]
    fn bounds_query_equals_filtering_whole_cells() {
        let addr = TileAddress::new(5, 17, 14).expect("valid tile");
        let bounds = addr.bounds();
        let mut expected = Vec::new();
        for cell in CellRange::covering(&bounds).cells() {
            expected.extend(
                generate_cell(SEED, cell)
                    .into_iter()
                    .filter(|s| bounds.contains(s.x, s.y)),
            );
        }
        assert!(!expected.is_empty());
        assert_eq!(stars_in_bounds(SEED, &bounds), expected);
    }

    #[test]
    fn sibling_tiles_partition_their_parent() {
        let parent = TileAddress::new(3, 4, 3).expect("valid tile");
        let mut from_children: Vec<CatalogStar> = (0..4u64)
            .flat_map(|i| {
                let child = TileAddress::new(4, 8 + (i & 1), 6 + (i >> 1)).expect("valid tile");
                tile_stars(SEED, &child.bounds())
            })
            .collect();
        from_children.sort_unstable_by(|a, b| a.id.cmp_unsigned(&b.id));
        assert_eq!(from_children, tile_stars(SEED, &parent.bounds()));
    }

    #[test]
    fn tile_stars_are_sorted_unsigned() {
        let bounds = TileAddress::new(3, 4, 4).expect("valid tile").bounds();
        let stars = tile_stars(SEED, &bounds);
        assert!(stars.len() > 10);
        assert!(
            stars
                .windows(2)
                .all(|w| w[0].id.to_bits() < w[1].id.to_bits())
        );
    }
}
