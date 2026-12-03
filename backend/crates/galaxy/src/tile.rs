//! Quadtree LOD tiling over the galaxy square, and the Hilbert curve that
//! orders tiles for cache/CDN locality.
//!
//! # Addressing
//!
//! The galaxy lives in `[-R_MAX, R_MAX]` on each axis. Level `L` dices that
//! square into `2^L` tiles per axis (slippy-map `z/x/y` in spirit), so tile
//! `(x, y)` spans `[-R_MAX + i * side, -R_MAX + (i + 1) * side)` with
//! `side = 2 * R_MAX / 2^L`.
//!
//! # LOD split
//!
//! Levels below [`STAR_LIST_MIN_LEVEL`] summarise their region as a density
//! aggregate; levels from it down to [`MAX_LEVEL`] list individual stars.
//! [`is_star_list_level`] is the single source of truth for that boundary.
//!
//! Use the validated [`TileAddress`] for anything that comes from a request;
//! the free functions mirror the original stateless scheme and trust their
//! caller.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::constants::R_MAX;

/// Deepest quadtree level served. A level-20 tile spans about 0.0019 galaxy
/// units — far below a placement cell — and its Hilbert index fits in 40 bits.
pub const MAX_LEVEL: u32 = 20;

/// First level served as a star list rather than an aggregate. A level-3 tile
/// spans 250 units.
pub const STAR_LIST_MIN_LEVEL: u32 = 3;

/// Why a tile address or Hilbert coordinate was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TileError {
    /// The level exceeds what the operation supports.
    #[error("level out of range [0,{max}]: {level}")]
    LevelOutOfRange {
        /// The rejected level.
        level: u32,
        /// The largest accepted level.
        max: u32,
    },
    /// The tile coordinate lies outside the level's grid.
    #[error("tile out of range for level {level}: ({x},{y})")]
    TileOutOfRange {
        /// The level.
        level: u32,
        /// The rejected column.
        x: u64,
        /// The rejected row.
        y: u64,
    },
    /// The Hilbert index is not below `4^level`.
    #[error("hilbert index out of range for level {level}: {index}")]
    IndexOutOfRange {
        /// The level.
        level: u32,
        /// The rejected index.
        index: u64,
    },
}

/// An axis-aligned box in galaxy units: the world-space footprint of a tile.
/// Min-inclusive, max-exclusive, so adjacent tiles partition the plane.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TileBounds {
    /// Inclusive minimum x.
    pub min_x: f64,
    /// Inclusive minimum y.
    pub min_y: f64,
    /// Exclusive maximum x.
    pub max_x: f64,
    /// Exclusive maximum y.
    pub max_y: f64,
}

impl TileBounds {
    /// A box from its corners.
    #[inline]
    #[must_use]
    pub const fn new(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Self {
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    /// Whether a point lies inside (a point on a shared edge belongs to
    /// exactly one of the two tiles).
    #[inline]
    #[must_use]
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.min_x && px < self.max_x && py >= self.min_y && py < self.max_y
    }
}

/// Number of tiles per axis at `level` (`2^level`); `level` must be below 64.
#[inline]
#[must_use]
pub const fn tiles_per_axis(level: u32) -> u64 {
    1 << level
}

/// Side length, in galaxy units, of a tile at `level`.
#[inline]
#[must_use]
pub fn tile_side(level: u32) -> f64 {
    (2.0 * R_MAX) / tiles_per_axis(level) as f64
}

/// Whether `(level, x, y)` is a legal address in the served scheme.
#[must_use]
pub const fn is_valid(level: u32, x: u64, y: u64) -> bool {
    if level > MAX_LEVEL {
        return false;
    }
    let n = tiles_per_axis(level);
    x < n && y < n
}

/// Whether `level` is served as a star list (vs a density aggregate).
#[inline]
#[must_use]
pub const fn is_star_list_level(level: u32) -> bool {
    level >= STAR_LIST_MIN_LEVEL
}

/// The world-space footprint of a tile address (not validated).
#[must_use]
pub fn bounds(level: u32, x: u64, y: u64) -> TileBounds {
    let side = tile_side(level);
    let min_x = -R_MAX + x as f64 * side;
    let min_y = -R_MAX + y as f64 * side;
    TileBounds::new(min_x, min_y, min_x + side, min_y + side)
}

/// The Hilbert index of a tile within its level: the locality-preserving 1-D
/// key for cache addressing and CDN prefix ordering.
pub fn hilbert_index(level: u32, x: u64, y: u64) -> Result<u64, TileError> {
    hilbert::index(level, x, y)
}

/// A validated tile address: `level <= MAX_LEVEL` and `x, y < 2^level`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct TileAddress {
    level: u32,
    x: u32,
    y: u32,
}

impl TileAddress {
    /// The single level-0 tile covering the whole galaxy.
    pub const ROOT: Self = Self {
        level: 0,
        x: 0,
        y: 0,
    };

    /// Validates an address.
    pub fn new(level: u32, x: u64, y: u64) -> Result<Self, TileError> {
        if level > MAX_LEVEL {
            return Err(TileError::LevelOutOfRange {
                level,
                max: MAX_LEVEL,
            });
        }
        let n = tiles_per_axis(level);
        match (u32::try_from(x), u32::try_from(y)) {
            (Ok(tx), Ok(ty)) if x < n && y < n => Ok(Self {
                level,
                x: tx,
                y: ty,
            }),
            _ => Err(TileError::TileOutOfRange { level, x, y }),
        }
    }

    /// The tile at `level` containing a world position, clamped to the grid
    /// (positions outside the galaxy square map to the nearest edge tile).
    pub fn containing(level: u32, world_x: f64, world_y: f64) -> Result<Self, TileError> {
        if level > MAX_LEVEL {
            return Err(TileError::LevelOutOfRange {
                level,
                max: MAX_LEVEL,
            });
        }
        let last = tiles_per_axis(level) - 1;
        let side = tile_side(level);
        // The saturating cast clamps the low side (and NaN) to 0.
        let axis = |w: f64| (((w + R_MAX) / side).floor() as u64).min(last);
        Self::new(level, axis(world_x), axis(world_y))
    }

    /// The tile at `level` with the given Hilbert index.
    pub fn from_hilbert(level: u32, index: u64) -> Result<Self, TileError> {
        if level > MAX_LEVEL {
            return Err(TileError::LevelOutOfRange {
                level,
                max: MAX_LEVEL,
            });
        }
        let (x, y) = hilbert::coords(level, index)?;
        Self::new(level, x, y)
    }

    /// Quadtree level.
    #[must_use]
    pub const fn level(&self) -> u32 {
        self.level
    }

    /// Tile column.
    #[must_use]
    pub const fn x(&self) -> u64 {
        self.x as u64
    }

    /// Tile row.
    #[must_use]
    pub const fn y(&self) -> u64 {
        self.y as u64
    }

    /// World-space footprint.
    #[must_use]
    pub fn bounds(&self) -> TileBounds {
        bounds(self.level, self.x(), self.y())
    }

    /// Whether this tile is served as a star list.
    #[must_use]
    pub const fn is_star_list(&self) -> bool {
        is_star_list_level(self.level)
    }

    /// Hilbert index within the level (infallible for a validated address).
    #[must_use]
    pub fn hilbert_index(&self) -> u64 {
        hilbert::index_unchecked(self.level, self.x(), self.y())
    }

    /// The enclosing tile one level up, or `None` at the root.
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        (self.level > 0).then(|| Self {
            level: self.level - 1,
            x: self.x >> 1,
            y: self.y >> 1,
        })
    }

    /// The four tiles one level down, or `None` at [`MAX_LEVEL`].
    #[must_use]
    pub fn children(&self) -> Option<[Self; 4]> {
        (self.level < MAX_LEVEL).then(|| {
            let (level, x, y) = (self.level + 1, self.x << 1, self.y << 1);
            [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| Self {
                level,
                x: x + dx,
                y: y + dy,
            })
        })
    }
}

/// Hilbert space-filling curve over a `2^level x 2^level` grid.
///
/// Unlike Z/Morton order, consecutive Hilbert indices are always 4-neighbour
/// tiles, so a viewport rectangle maps to a few short contiguous index runs.
/// The classic iterative `xy2d` / `d2xy` pair is used, so the two directions
/// are exact inverses by construction. Levels up to [`hilbert::MAX_LEVEL`] are
/// supported, well beyond any served level.
pub mod hilbert {
    use super::TileError;

    /// Deepest level the curve supports (`4^31` fits a signed 64-bit value).
    pub const MAX_LEVEL: u32 = 31;

    fn side(level: u32) -> Result<u64, TileError> {
        if level > MAX_LEVEL {
            return Err(TileError::LevelOutOfRange {
                level,
                max: MAX_LEVEL,
            });
        }
        Ok(1 << level)
    }

    /// Maps tile `(x, y)` to its distance along the order-`level` curve, in
    /// `[0, 4^level)`.
    pub fn index(level: u32, x: u64, y: u64) -> Result<u64, TileError> {
        let n = side(level)?;
        if x >= n || y >= n {
            return Err(TileError::TileOutOfRange { level, x, y });
        }
        Ok(index_unchecked(level, x, y))
    }

    /// [`index`] for inputs already known to be in range.
    pub(super) fn index_unchecked(level: u32, x: u64, y: u64) -> u64 {
        let (mut lx, mut ly) = (x, y);
        let mut d = 0u64;
        let mut s = (1u64 << level) / 2;
        while s > 0 {
            let rx = u64::from(lx & s > 0);
            let ry = u64::from(ly & s > 0);
            d += s * s * ((3 * rx) ^ ry);
            if ry == 0 {
                if rx == 1 {
                    // Reflect. The reference leaves bits at and above `s` set
                    // (going negative in signed arithmetic); only the bits
                    // below `s` are read afterwards, so wrapping is identical.
                    lx = (s - 1).wrapping_sub(lx);
                    ly = (s - 1).wrapping_sub(ly);
                }
                std::mem::swap(&mut lx, &mut ly);
            }
            s /= 2;
        }
        d
    }

    /// Inverse of [`index`]: maps a curve distance back to its tile `(x, y)`.
    pub fn coords(level: u32, d: u64) -> Result<(u64, u64), TileError> {
        let n = side(level)?;
        if d >= n * n {
            return Err(TileError::IndexOutOfRange { level, index: d });
        }
        let (mut x, mut y) = (0u64, 0u64);
        let mut t = d;
        let mut s = 1u64;
        while s < n {
            let rx = 1 & (t / 2);
            let ry = 1 & (t ^ rx);
            if ry == 0 {
                if rx == 1 {
                    x = s - 1 - x;
                    y = s - 1 - y;
                }
                std::mem::swap(&mut x, &mut y);
            }
            x += s * rx;
            y += s * ry;
            t /= 4;
            s *= 2;
        }
        Ok((x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::CELL_SIZE;
    use std::collections::BTreeSet;

    // --- Hilbert curve ---

    #[test]
    fn round_trips_for_every_tile_at_several_levels() {
        for level in 0..=8 {
            let n = 1u64 << level;
            for y in 0..n {
                for x in 0..n {
                    let d = hilbert::index(level, x, y).expect("in range");
                    assert_eq!(hilbert::coords(level, d), Ok((x, y)), "level {level}");
                }
            }
        }
    }

    #[test]
    fn index_is_a_permutation() {
        for level in 0..=6 {
            let n = 1u64 << level;
            let mut seen = BTreeSet::new();
            for y in 0..n {
                for x in 0..n {
                    let d = hilbert::index(level, x, y).expect("in range");
                    assert!(d < n * n);
                    assert!(seen.insert(d), "index {d} unique");
                }
            }
            assert_eq!(seen.len() as u64, n * n);
        }
    }

    #[test]
    fn consecutive_indices_are_spatially_adjacent() {
        for level in 1..=8 {
            let total = 1u64 << (2 * level);
            let mut prev = hilbert::coords(level, 0).expect("in range");
            for d in 1..total {
                let cur = hilbert::coords(level, d).expect("in range");
                let manhattan = prev.0.abs_diff(cur.0) + prev.1.abs_diff(cur.1);
                assert_eq!(manhattan, 1, "adjacency at level {level} step {d}");
                prev = cur;
            }
        }
    }

    #[test]
    fn level_0_is_the_single_tile_at_index_zero() {
        assert_eq!(hilbert::index(0, 0, 0), Ok(0));
        assert_eq!(hilbert::coords(0, 0), Ok((0, 0)));
    }

    #[test]
    fn rejects_out_of_range_inputs() {
        assert_eq!(
            hilbert::index(2, 4, 0),
            Err(TileError::TileOutOfRange {
                level: 2,
                x: 4,
                y: 0
            })
        );
        assert_eq!(
            hilbert::index(32, 0, 0),
            Err(TileError::LevelOutOfRange { level: 32, max: 31 })
        );
        assert_eq!(
            hilbert::coords(2, 16),
            Err(TileError::IndexOutOfRange {
                level: 2,
                index: 16
            })
        );
    }

    #[test]
    fn hilbert_goldens() {
        // The order-1 and order-2 curves of the reference implementation.
        let order1: Vec<_> = (0..4).map(|d| hilbert::coords(1, d).expect("ok")).collect();
        assert_eq!(order1, [(0, 0), (0, 1), (1, 1), (1, 0)]);
        let order2: Vec<_> = (0..16)
            .map(|d| hilbert::coords(2, d).expect("ok"))
            .collect();
        assert_eq!(
            order2,
            [
                (0, 0),
                (1, 0),
                (1, 1),
                (0, 1),
                (0, 2),
                (0, 3),
                (1, 3),
                (1, 2),
                (2, 2),
                (2, 3),
                (3, 3),
                (3, 2),
                (3, 1),
                (2, 1),
                (2, 0),
                (3, 0),
            ]
        );
        assert_eq!(
            hilbert::index(20, 1_048_575, 1_048_575),
            Ok(733_007_751_850)
        );
        assert_eq!(hilbert::index(31, (1 << 31) - 1, 0), Ok((1 << 62) - 1));
    }

    #[test]
    fn deepest_levels_round_trip() {
        for level in [20, 31] {
            let n = 1u64 << level;
            for (x, y) in [
                (0, 0),
                (n - 1, 0),
                (0, n - 1),
                (n - 1, n - 1),
                (n / 3, n / 7),
            ] {
                let d = hilbert::index(level, x, y).expect("in range");
                assert_eq!(hilbert::coords(level, d), Ok((x, y)));
            }
        }
    }

    // --- Quadtree scheme ---

    #[test]
    fn level_to_payload_kind_boundary_is_exact() {
        for level in 0..STAR_LIST_MIN_LEVEL {
            assert!(!is_star_list_level(level), "level {level} is aggregate");
        }
        for level in STAR_LIST_MIN_LEVEL..=MAX_LEVEL {
            assert!(is_star_list_level(level), "level {level} is star list");
        }
    }

    #[test]
    fn level_0_single_tile_covers_whole_galaxy() {
        assert_eq!(tiles_per_axis(0), 1);
        assert_eq!(
            bounds(0, 0, 0),
            TileBounds::new(-R_MAX, -R_MAX, R_MAX, R_MAX)
        );
        assert_eq!(TileAddress::ROOT.bounds(), bounds(0, 0, 0));
    }

    #[test]
    fn tiles_per_axis_and_side_halve_each_level() {
        assert_eq!(tiles_per_axis(3), 8);
        assert_eq!(tiles_per_axis(10), 1024);
        assert_eq!(tile_side(0), 2.0 * R_MAX);
        assert_eq!(tile_side(1), R_MAX);
    }

    #[test]
    fn deepest_level_tile_is_finer_than_a_placement_cell() {
        assert!(tile_side(MAX_LEVEL) < CELL_SIZE);
    }

    #[test]
    fn adjacent_tiles_tile_the_plane_without_gap_or_overlap() {
        let t0 = bounds(4, 0, 0);
        let t1 = bounds(4, 1, 0);
        assert_eq!(t0.max_x, t1.min_x);
        assert!(!t0.contains(t0.max_x, t0.min_y));
        assert!(t1.contains(t1.min_x, t1.min_y));
    }

    #[test]
    fn validity_is_bounded_by_level_and_axis_count() {
        assert!(!is_valid(MAX_LEVEL + 1, 0, 0));
        assert!(!is_valid(1, 2, 0));
        assert!(is_valid(1, 1, 1));
        let max_at_deep = tiles_per_axis(MAX_LEVEL) - 1;
        assert!(is_valid(MAX_LEVEL, max_at_deep, max_at_deep));
        assert!(TileAddress::new(MAX_LEVEL, max_at_deep, max_at_deep).is_ok());
        assert_eq!(
            TileAddress::new(MAX_LEVEL + 1, 0, 0),
            Err(TileError::LevelOutOfRange {
                level: MAX_LEVEL + 1,
                max: MAX_LEVEL
            })
        );
        assert_eq!(
            TileAddress::new(1, 2, 0),
            Err(TileError::TileOutOfRange {
                level: 1,
                x: 2,
                y: 0
            })
        );
        assert!(TileAddress::new(3, u64::MAX, 0).is_err());
    }

    #[test]
    fn hilbert_index_delegates_to_the_curve() {
        for level in 0..=5 {
            let n = 1u64 << level;
            for y in 0..n {
                for x in 0..n {
                    let addr = TileAddress::new(level, x, y).expect("valid");
                    let d = hilbert::index(level, x, y).expect("in range");
                    assert_eq!(hilbert_index(level, x, y), Ok(d));
                    assert_eq!(addr.hilbert_index(), d);
                    assert_eq!(TileAddress::from_hilbert(level, d), Ok(addr));
                }
            }
        }
    }

    #[test]
    fn containing_clamps_to_the_grid() {
        let at = |level, x, y| TileAddress::containing(level, x, y).expect("valid level");
        assert_eq!(at(0, 123.0, -5.0), TileAddress::ROOT);
        assert_eq!(
            at(1, -0.001, 0.0),
            TileAddress::new(1, 0, 1).expect("valid")
        );
        assert_eq!(
            at(3, -5000.0, 5000.0),
            TileAddress::new(3, 0, 7).expect("valid")
        );
        assert_eq!(
            at(3, R_MAX, f64::NAN),
            TileAddress::new(3, 7, 0).expect("valid")
        );
        let deep = at(MAX_LEVEL, 12.345, -678.9);
        assert!(deep.bounds().contains(12.345, -678.9));
        assert!(TileAddress::containing(MAX_LEVEL + 1, 0.0, 0.0).is_err());
    }

    #[test]
    fn parents_and_children_nest() {
        let tile = TileAddress::new(5, 13, 22).expect("valid");
        let kids = tile.children().expect("not the deepest level");
        let b = tile.bounds();
        for kid in kids {
            assert_eq!(kid.parent(), Some(tile));
            let kb = kid.bounds();
            assert!(kb.min_x >= b.min_x && kb.max_x <= b.max_x);
            assert!(kb.min_y >= b.min_y && kb.max_y <= b.max_y);
        }
        assert_eq!(TileAddress::ROOT.parent(), None);
        let deepest = TileAddress::new(MAX_LEVEL, 0, 0).expect("valid");
        assert_eq!(deepest.children(), None);
    }
}
