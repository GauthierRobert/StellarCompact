//! Bounded-cost summaries of coarse (aggregate) tiles.
//!
//! An aggregate tile can cover billions of stars, so it is never enumerated.
//! Its summary has two parts, both a pure function of `(seed, shape, bounds)`
//! and both capped independently of the tile's true population:
//!
//! * **Impostors** — the density field sampled on an
//!   [`IMPOSTOR_GRID`]` x `[`IMPOSTOR_GRID`] grid of cell centres over the
//!   footprint, brightest first, at most [`MAX_IMPOSTORS`]. Seed-independent:
//!   the glow of the galaxy's fixed shape at this tile's resolution.
//! * **Representative stars** — *real* catalog stars from a deterministic
//!   lattice of at most [`REP_GRID`]` x `[`REP_GRID`] placement cells, the
//!   [`MAX_REPRESENTATIVES`] brightest kept. The lattice is nested: the cells
//!   a tile samples are a subset of the cells its four children sample, and at
//!   the last aggregate level the lattice covers every cell, so the stars seen
//!   at one level are still there one level down. Zooming in only ever adds
//!   stars — the aggregate-to-star-list transition does not pop.
//!
//! Work per tile is at most `REP_GRID^2` cells (`<= 256 * 12` candidates) plus
//! `IMPOSTOR_GRID^2` density samples, at every level of every shape.

use crate::catalog::{self, CellRange};
use crate::constants::{CELL_SIZE, DENSITY_PEAK, MAX_CANDIDATES_PER_CELL};
use crate::shape::GalaxyShape;
use crate::star::{CatalogStar, Cell, GameSeed};
use crate::tile::TileBounds;

/// Density samples per axis.
pub const IMPOSTOR_GRID: u32 = 8;
/// Cap on impostors per aggregate tile.
pub const MAX_IMPOSTORS: usize = 64;
/// Sampled placement cells per axis for representative stars.
pub const REP_GRID: u32 = 16;
/// Cap on representative stars per aggregate tile.
pub const MAX_REPRESENTATIVES: usize = 128;

/// One density sample: a point of the glow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DensitySample {
    /// Galaxy-space x.
    pub x: f64,
    /// Galaxy-space y.
    pub y: f64,
    /// Density at the sample.
    pub weight: f64,
}

/// The summary of one aggregate tile.
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    /// Non-zero density samples, brightest first (ties in row-major order).
    pub impostors: Vec<DensitySample>,
    /// Mean density over all samples.
    pub avg_density: f64,
    /// Highest sampled density.
    pub peak_density: f64,
    /// Number of density samples taken.
    pub sample_count: u32,
    /// Representative catalog stars, brightest first (ties by unsigned id).
    pub representatives: Vec<CatalogStar>,
    /// Placement cells generated for the representative sample.
    pub sampled_cells: u32,
    /// Placement cells the footprint covers.
    pub covered_cells: u64,
    /// Estimated stars in the footprint (mean sampled acceptance times the
    /// mean candidate count of the covered cells).
    pub estimated_stars: f64,
}

/// Summarises the footprint `bounds` of a galaxy of the given shape.
#[must_use]
pub fn summarise(seed: GameSeed, shape: GalaxyShape, bounds: &TileBounds) -> Aggregate {
    let step_x = (bounds.max_x - bounds.min_x) / f64::from(IMPOSTOR_GRID);
    let step_y = (bounds.max_y - bounds.min_y) / f64::from(IMPOSTOR_GRID);

    let mut impostors = Vec::with_capacity((IMPOSTOR_GRID * IMPOSTOR_GRID) as usize);
    let mut sum = 0.0_f64;
    let mut peak = 0.0_f64;
    let mut samples = 0_u32;
    for iy in 0..IMPOSTOR_GRID {
        for ix in 0..IMPOSTOR_GRID {
            let x = bounds.min_x + (f64::from(ix) + 0.5) * step_x;
            let y = bounds.min_y + (f64::from(iy) + 0.5) * step_y;
            let weight = shape.density_at(x, y);
            sum += weight;
            samples += 1;
            if weight > peak {
                peak = weight;
            }
            if weight > 0.0 {
                impostors.push(DensitySample { x, y, weight });
            }
        }
    }
    // Stable sort over a deterministic sample order: ties keep row-major order.
    impostors.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    impostors.truncate(MAX_IMPOSTORS);
    let avg_density = if samples == 0 {
        0.0
    } else {
        sum / f64::from(samples)
    };

    let range = CellRange::covering(bounds);
    let covered_cells = range.cell_count();
    let (representatives, sampled_cells) = representatives(seed, shape, bounds, &range);
    let area_cells =
        (bounds.max_x - bounds.min_x) * (bounds.max_y - bounds.min_y) / (CELL_SIZE * CELL_SIZE);
    let estimated_stars =
        area_cells * (f64::from(MAX_CANDIDATES_PER_CELL) / 2.0) * (avg_density / DENSITY_PEAK);

    Aggregate {
        impostors,
        avg_density,
        peak_density: peak,
        sample_count: samples,
        representatives,
        sampled_cells,
        covered_cells,
        estimated_stars,
    }
}

/// The lattice offsets along one axis: every cell when the span fits the
/// grid, else `floor(i * span / REP_GRID)` — a formula under which a tile's
/// offsets are exactly the even-indexed offsets of the child covering them.
fn lattice(span: u64) -> impl Iterator<Item = u64> {
    let grid = u64::from(REP_GRID);
    let count = span.min(grid);
    (0..count).map(move |i| if span <= grid { i } else { i * span / grid })
}

/// The representative sample and the number of cells generated for it.
fn representatives(
    seed: GameSeed,
    shape: GalaxyShape,
    bounds: &TileBounds,
    range: &CellRange,
) -> (Vec<CatalogStar>, u32) {
    let span = |lo: i32, hi: i32| u64::try_from(i64::from(hi) - i64::from(lo) + 1).unwrap_or(0);
    let (span_x, span_y) = (
        span(range.min_x, range.max_x),
        span(range.min_y, range.max_y),
    );
    let cell_at = |base: i32, offset: u64| {
        i32::try_from(i64::from(base) + i64::try_from(offset).unwrap_or(0)).unwrap_or(i32::MAX)
    };
    let mut stars = Vec::new();
    let mut sampled = 0_u32;
    for oy in lattice(span_y) {
        for ox in lattice(span_x) {
            let cell = Cell::new(cell_at(range.min_x, ox), cell_at(range.min_y, oy));
            sampled += 1;
            stars.extend(
                catalog::cell_stars_in(seed, shape, cell).filter(|s| bounds.contains(s.x, s.y)),
            );
        }
    }
    stars.sort_unstable_by(|a, b| {
        b.brightness
            .total_cmp(&a.brightness)
            .then_with(|| a.id.cmp_unsigned(&b.id))
    });
    stars.truncate(MAX_REPRESENTATIVES);
    (stars, sampled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile::TileAddress;

    const SEED: GameSeed = GameSeed::new(0xC0_FFEE);

    fn summary(shape: GalaxyShape, level: u32, x: u64, y: u64) -> Aggregate {
        let addr = TileAddress::new(level, x, y).expect("valid");
        summarise(SEED, shape, &shape.tile_bounds(addr))
    }

    #[test]
    fn work_is_bounded_at_every_aggregate_level_of_every_shape() {
        for shape in GalaxyShape::ALL {
            for level in 0..shape.star_list_min_level() {
                let mid = (1u64 << level) / 2;
                let agg = summary(shape, level, mid, mid);
                assert!(agg.sampled_cells <= REP_GRID * REP_GRID, "{shape} L{level}");
                assert!(agg.representatives.len() <= MAX_REPRESENTATIVES);
                assert!(agg.impostors.len() <= MAX_IMPOSTORS);
                assert_eq!(agg.sample_count, IMPOSTOR_GRID * IMPOSTOR_GRID);
                assert!(
                    !agg.representatives.is_empty(),
                    "{shape} L{level}: the core tile has stars"
                );
                assert!(
                    agg.representatives
                        .windows(2)
                        .all(|w| w[0].brightness >= w[1].brightness)
                );
            }
        }
    }

    #[test]
    fn representatives_are_real_catalog_stars_inside_the_tile() {
        let shape = GalaxyShape::COLOSSAL;
        let addr = TileAddress::new(9, 300, 211).expect("valid");
        let bounds = shape.tile_bounds(addr);
        let agg = summarise(SEED, shape, &bounds);
        assert!(!agg.representatives.is_empty());
        for star in &agg.representatives {
            assert!(bounds.contains(star.x, star.y));
            let cell = Cell::containing(star.x, star.y);
            assert!(
                catalog::cell_stars_in(SEED, shape, cell).any(|s| s == *star),
                "a representative is a star of its own cell"
            );
        }
    }

    /// The no-pop property: every cell a tile samples is sampled by the child
    /// that covers it, so a star can only be displaced by a brighter one.
    #[test]
    fn the_sample_lattice_is_nested_between_levels() {
        for span in [20u64, 40, 80, 160, 5 << 12] {
            let parent: Vec<u64> = lattice(span).collect();
            let child: Vec<u64> = lattice(span / 2).collect();
            for (i, offset) in parent.iter().enumerate() {
                let half = span / 2;
                let (quadrant, local) = (offset / half, offset % half);
                assert!(
                    child.contains(&local),
                    "span {span}: parent offset #{i} ({offset}) in child {quadrant}"
                );
            }
        }
        // Small spans are enumerated completely.
        assert_eq!(lattice(10).collect::<Vec<_>>(), (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn the_last_aggregate_level_keeps_the_brightest_stars_of_the_whole_tile() {
        for shape in [GalaxyShape::SMALL, GalaxyShape::COLOSSAL] {
            let level = shape.star_list_min_level() - 1;
            let mid = (1u64 << level) / 2;
            let addr = TileAddress::new(level, mid, mid).expect("valid");
            let bounds = shape.tile_bounds(addr);
            let agg = summarise(SEED, shape, &bounds);
            assert_eq!(u64::from(agg.sampled_cells), agg.covered_cells);
            let mut all = catalog::tile_stars_in(SEED, shape, &bounds);
            all.sort_unstable_by(|a, b| {
                b.brightness
                    .total_cmp(&a.brightness)
                    .then_with(|| a.id.cmp_unsigned(&b.id))
            });
            all.truncate(MAX_REPRESENTATIVES);
            assert_eq!(agg.representatives, all);
        }
    }

    #[test]
    fn impostors_are_seed_independent_and_scale_invariant() {
        let small = summary(GalaxyShape::SMALL, 2, 1, 2);
        let other = summarise(
            GameSeed::new(-99),
            GalaxyShape::SMALL,
            &TileAddress::new(2, 1, 2).expect("valid").bounds(),
        );
        assert_eq!(small.impostors, other.impostors);
        let big = summary(GalaxyShape::COLOSSAL, 2, 1, 2);
        let k = GalaxyShape::COLOSSAL.scale();
        assert_eq!(small.impostors.len(), big.impostors.len());
        for (a, b) in small.impostors.iter().zip(&big.impostors) {
            assert_eq!(a.weight.to_bits(), b.weight.to_bits());
            assert_eq!((a.x * k, a.y * k), (b.x, b.y));
        }
        assert_eq!(small.avg_density.to_bits(), big.avg_density.to_bits());
    }

    #[test]
    fn the_root_estimate_is_the_expected_star_count() {
        for shape in GalaxyShape::ALL {
            let agg = summary(shape, 0, 0, 0);
            let expected = shape.expected_star_count();
            // 64 samples of a spiral: a coarse estimate, right to ~25%.
            assert!(
                (agg.estimated_stars - expected).abs() < 0.25 * expected,
                "{shape}: {} vs {expected}",
                agg.estimated_stars
            );
        }
    }
}
