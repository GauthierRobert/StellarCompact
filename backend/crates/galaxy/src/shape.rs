//! The galaxy *shape*: how big a galaxy is, and everything that follows from
//! its size — world extent, the scale-invariant density field, the tile grid
//! and the level at which tiles switch from aggregates to star lists.
//!
//! # One family of galaxies
//!
//! Every shape is the [`SMALL`](GalaxyShape::SMALL) galaxy magnified by a
//! power of two: `r_max = R_MAX * 2^k`. The placement grid is unchanged
//! (`CELL_SIZE`, `MAX_CANDIDATES_PER_CELL`), so local star density, lane
//! lengths and system spacing are the same in every class — only the *extent*
//! grows. The density field is evaluated in normalised coordinates
//! (`density_at(x / 2^k, y / 2^k)`), so every class is the same four-armed
//! spiral, and because multiplying by `2^-k` is exact in IEEE-754 the `SMALL`
//! class (`k = 0`) is bit-identical to the original fixed-size galaxy.
//!
//! Expected star counts therefore scale by exactly `4^k`:
//!
//! | class | `k` | `r_max` | expected stars | first star-list level |
//! |---|---|---|---|---|
//! | `small` | 0 | 1 000 | ~6.8e2 | 3 |
//! | `medium` | 4 | 16 000 | ~1.8e5 | 7 |
//! | `large` | 7 | 128 000 | ~1.1e7 | 10 |
//! | `colossal` | 11 | 2 048 000 | ~2.9e9 | 14 |
//!
//! # LOD pyramid
//!
//! Level `L` dices `[-r_max, r_max]^2` into `2^L` tiles per axis. A level is
//! served as a star list only when the *peak* expected star count of one of
//! its tiles (every cell at mean candidate count, acceptance 1) fits
//! [`STAR_LIST_BUDGET`]; every coarser level is an aggregate. That rule yields
//! level 3 for `small` (the historical constant) and `3 + k` in general, so a
//! star-list tile never spans more than 5 x 5 cells in any class.

use crate::constants::{CELL_SIZE, MAX_CANDIDATES_PER_CELL, R_MAX};
use crate::density;
use crate::tile::{MAX_LEVEL, TileAddress, TileBounds, TileError, tiles_per_axis};

/// Peak expected stars a single star-list tile may hold (see the module docs).
pub const STAR_LIST_BUDGET: u64 = 512;

/// Expected star count of the `small` galaxy: the integral of
/// `density / DENSITY_PEAK` over the disc times the mean candidate density
/// (`MAX_CANDIDATES_PER_CELL / 2` per cell). Every other class is this times
/// `4^k`. Pinned by `expected_small_count_matches_the_density_integral`.
pub const SMALL_EXPECTED_STARS: f64 = 683.2;

/// A galaxy size class. Cheap to copy; compare with `==`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GalaxyShape {
    scale_exp: u8,
}

impl Default for GalaxyShape {
    fn default() -> Self {
        Self::SMALL
    }
}

impl GalaxyShape {
    /// The original galaxy: radius 1 000, about 7e2 stars.
    pub const SMALL: Self = Self { scale_exp: 0 };
    /// Radius 16 000, about 1.8e5 stars.
    pub const MEDIUM: Self = Self { scale_exp: 4 };
    /// Radius 128 000, about 1.1e7 stars.
    pub const LARGE: Self = Self { scale_exp: 7 };
    /// Radius 2 048 000, about 2.9e9 stars.
    pub const COLOSSAL: Self = Self { scale_exp: 11 };

    /// Every named class, smallest first.
    pub const ALL: [Self; 4] = [Self::SMALL, Self::MEDIUM, Self::LARGE, Self::COLOSSAL];

    /// The wire name (`small` | `medium` | `large` | `colossal`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self.scale_exp {
            0 => "small",
            4 => "medium",
            7 => "large",
            _ => "colossal",
        }
    }

    /// Parses a wire name (case-insensitive, surrounding whitespace ignored).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|shape| shape.name().eq_ignore_ascii_case(name))
    }

    /// `k`: the galaxy is the small one magnified `2^k` times.
    #[must_use]
    pub const fn scale_exp(self) -> u32 {
        self.scale_exp as u32
    }

    /// A stable small integer identifying the class in cache keys and ETags
    /// (`0` for `small`).
    #[must_use]
    pub const fn id(self) -> u64 {
        self.scale_exp as u64
    }

    /// `2^k`.
    #[must_use]
    pub fn scale(self) -> f64 {
        (1u64 << self.scale_exp) as f64
    }

    /// `2^-k`: the exact factor that maps world to normalised coordinates.
    #[must_use]
    pub fn inv_scale(self) -> f64 {
        1.0 / self.scale()
    }

    /// Galactic radius in galaxy units.
    #[must_use]
    pub fn r_max(self) -> f64 {
        R_MAX * self.scale()
    }

    /// Placement cells per axis of the bounding square.
    #[must_use]
    pub const fn cells_per_axis(self) -> u64 {
        // 2 * R_MAX / CELL_SIZE = 40 for the small galaxy.
        40u64 << self.scale_exp
    }

    /// Expected number of stars in the whole galaxy (seed-independent mean).
    #[must_use]
    pub fn expected_star_count(self) -> f64 {
        SMALL_EXPECTED_STARS * self.scale() * self.scale()
    }

    /// The density field of this galaxy: the shared spiral evaluated in
    /// normalised coordinates; `0` outside `r_max`.
    #[inline]
    #[must_use]
    pub fn density_at(self, x: f64, y: f64) -> f64 {
        let inv = self.inv_scale();
        density::density_at(x * inv, y * inv)
    }

    // --- tile pyramid ---

    /// Deepest level served. At the deepest level a tile is far smaller than
    /// a placement cell in every class (3.9 units for `colossal`).
    #[must_use]
    pub const fn max_level(self) -> u32 {
        MAX_LEVEL
    }

    /// Side length of a tile at `level`.
    #[must_use]
    pub fn tile_side(self, level: u32) -> f64 {
        (2.0 * self.r_max()) / tiles_per_axis(level) as f64
    }

    /// Peak expected stars in one tile at `level`, times `4^level` (kept as
    /// an integer so the rule is exact): every cell at the mean candidate
    /// count, every candidate accepted.
    const fn peak_tile_stars_scaled(self) -> u64 {
        let cells = self.cells_per_axis();
        cells * cells * (MAX_CANDIDATES_PER_CELL as u64 / 2)
    }

    /// First level served as a star list: the coarsest level whose peak
    /// expected tile population fits [`STAR_LIST_BUDGET`].
    #[must_use]
    pub const fn star_list_min_level(self) -> u32 {
        let total = self.peak_tile_stars_scaled();
        let mut level = 0;
        while level < MAX_LEVEL && total > (STAR_LIST_BUDGET << (2 * level)) {
            level += 1;
        }
        level
    }

    /// Whether `level` is served as a star list (vs an aggregate).
    #[must_use]
    pub const fn is_star_list_level(self, level: u32) -> bool {
        level >= self.star_list_min_level()
    }

    /// Peak expected stars in one tile at `level` (see [`STAR_LIST_BUDGET`]).
    #[must_use]
    pub fn peak_expected_tile_stars(self, level: u32) -> f64 {
        self.peak_tile_stars_scaled() as f64 / (tiles_per_axis(level) as f64).powi(2)
    }

    /// World-space footprint of a tile.
    #[must_use]
    pub fn tile_bounds(self, address: TileAddress) -> TileBounds {
        let side = self.tile_side(address.level());
        let r_max = self.r_max();
        let min_x = -r_max + address.x() as f64 * side;
        let min_y = -r_max + address.y() as f64 * side;
        TileBounds::new(min_x, min_y, min_x + side, min_y + side)
    }

    /// The tile at `level` containing a world position, clamped to the grid.
    pub fn tile_containing(
        self,
        level: u32,
        world_x: f64,
        world_y: f64,
    ) -> Result<TileAddress, TileError> {
        if level > MAX_LEVEL {
            return Err(TileError::LevelOutOfRange {
                level,
                max: MAX_LEVEL,
            });
        }
        let last = tiles_per_axis(level) - 1;
        let side = self.tile_side(level);
        let r_max = self.r_max();
        // The saturating cast clamps the low side (and NaN) to 0.
        let axis = |w: f64| (((w + r_max) / side).floor() as u64).min(last);
        TileAddress::new(level, axis(world_x), axis(world_y))
    }

    /// Placement cells per tile axis at `level` (fractional below a cell).
    #[must_use]
    pub fn cells_per_tile_axis(self, level: u32) -> f64 {
        self.tile_side(level) / CELL_SIZE
    }
}

impl std::fmt::Display for GalaxyShape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::DENSITY_PEAK;
    use crate::tile::STAR_LIST_MIN_LEVEL;

    #[test]
    fn small_is_the_historical_galaxy() {
        let s = GalaxyShape::SMALL;
        assert_eq!(s.r_max(), R_MAX);
        assert_eq!(s.star_list_min_level(), STAR_LIST_MIN_LEVEL);
        assert_eq!(s.cells_per_axis(), 40);
        assert_eq!(s.id(), 0);
        assert_eq!(GalaxyShape::default(), s);
        for (level, x, y) in [(0, 0, 0), (3, 4, 4), (7, 100, 3), (20, 1_048_575, 0)] {
            let addr = TileAddress::new(level, x, y).expect("valid");
            assert_eq!(s.tile_bounds(addr), addr.bounds());
        }
        for (x, y) in [(0.0, 0.0), (310.5, -77.25), (999.0, 0.0), (800.0, 800.0)] {
            assert_eq!(
                s.density_at(x, y).to_bits(),
                density::density_at(x, y).to_bits()
            );
        }
    }

    #[test]
    fn names_round_trip() {
        for shape in GalaxyShape::ALL {
            assert_eq!(GalaxyShape::from_name(shape.name()), Some(shape));
            assert_eq!(shape.to_string(), shape.name());
        }
        assert_eq!(
            GalaxyShape::from_name(" Colossal "),
            Some(GalaxyShape::COLOSSAL)
        );
        assert_eq!(GalaxyShape::from_name("gigantic"), None);
        assert_eq!(GalaxyShape::from_name(""), None);
    }

    #[test]
    fn lod_boundary_is_derived_from_the_budget() {
        for shape in GalaxyShape::ALL {
            let min = shape.star_list_min_level();
            assert_eq!(min, 3 + shape.scale_exp(), "{shape}");
            assert!(shape.peak_expected_tile_stars(min) <= STAR_LIST_BUDGET as f64);
            assert!(shape.peak_expected_tile_stars(min - 1) > STAR_LIST_BUDGET as f64);
            // A star-list tile never spans more than 5 x 5 cells.
            assert_eq!(shape.cells_per_tile_axis(min), 5.0);
            assert!(min < shape.max_level());
            assert!(!shape.is_star_list_level(min - 1));
            assert!(shape.is_star_list_level(min));
            // The deepest level is sub-cell.
            assert!(shape.tile_side(shape.max_level()) < CELL_SIZE / 10.0);
        }
        assert_eq!(GalaxyShape::COLOSSAL.star_list_min_level(), 14);
    }

    #[test]
    fn tile_edges_are_exact_at_every_level_of_the_largest_class() {
        let shape = GalaxyShape::COLOSSAL;
        assert_eq!(shape.r_max(), 2_048_000.0);
        for level in 0..=shape.max_level() {
            let n = tiles_per_axis(level);
            let side = shape.tile_side(level);
            // side is a dyadic rational far inside f64's exact range.
            assert_eq!(side * n as f64, 2.0 * shape.r_max());
            for i in [0, n / 3, n / 2, n - 1] {
                let a = TileAddress::new(level, i, i).expect("valid");
                let b = shape.tile_bounds(a);
                assert_eq!(b.max_x - b.min_x, side, "level {level}");
                // Adjacent tiles share their edge bit-for-bit.
                if i + 1 < n {
                    let next = TileAddress::new(level, i + 1, i).expect("valid");
                    assert_eq!(shape.tile_bounds(next).min_x.to_bits(), b.max_x.to_bits());
                }
                // A point inside maps back to the tile.
                let (cx, cy) = (b.min_x + side * 0.5, b.min_y + side * 0.5);
                assert_eq!(shape.tile_containing(level, cx, cy), Ok(a));
            }
        }
        let last = tiles_per_axis(20) - 1;
        let rim = TileAddress::new(20, last, last).expect("valid");
        assert_eq!(shape.tile_bounds(rim).max_x, shape.r_max());
        assert_eq!(
            shape.tile_containing(20, 1e12, -1e12).map(|a| a.x()),
            Ok(last)
        );
        assert!(shape.tile_containing(21, 0.0, 0.0).is_err());
    }

    #[test]
    fn density_is_scale_invariant() {
        for shape in GalaxyShape::ALL {
            let k = shape.scale();
            for (x, y) in [(0.0, 0.0), (310.5, -77.25), (-640.0, 512.125), (999.0, 0.0)] {
                assert_eq!(
                    shape.density_at(x * k, y * k).to_bits(),
                    density::density_at(x, y).to_bits(),
                    "{shape} at ({x},{y})"
                );
            }
            assert_eq!(shape.density_at(shape.r_max() * 1.001, 0.0), 0.0);
            assert!(shape.density_at(shape.r_max() * 0.999, 0.0) > 0.0);
        }
    }

    /// Midpoint quadrature of the acceptance field over the small disc.
    #[test]
    fn expected_small_count_matches_the_density_integral() {
        let n = 800;
        let step = 2.0 * R_MAX / f64::from(n);
        let mut sum = 0.0;
        for iy in 0..n {
            for ix in 0..n {
                let x = -R_MAX + (f64::from(ix) + 0.5) * step;
                let y = -R_MAX + (f64::from(iy) + 0.5) * step;
                sum += density::density_at(x, y) / DENSITY_PEAK;
            }
        }
        let per_area = f64::from(MAX_CANDIDATES_PER_CELL) / 2.0 / (CELL_SIZE * CELL_SIZE);
        let expected = sum * step * step * per_area;
        assert!(
            (expected - SMALL_EXPECTED_STARS).abs() < 0.002 * SMALL_EXPECTED_STARS,
            "integral gives {expected}"
        );
        assert!(GalaxyShape::COLOSSAL.expected_star_count() >= 1e9);
        assert!(GalaxyShape::LARGE.expected_star_count() >= 1e7);
    }
}
