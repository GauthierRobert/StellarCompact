//! Star placement: the pure function `(gameSeed, cell) -> stars`.
//!
//! A cell hashes to a bounded number of candidate positions (uniform in
//! `0..=MAX_CANDIDATES_PER_CELL`); each candidate is kept with probability
//! `density_at(x, y) / DENSITY_PEAK`. Shape therefore comes entirely from the
//! density field: dense bulge, four wound arms, sparse halo, nothing beyond
//! `R_MAX`. Stars come out in candidate-index order.
//!
//! Placement reads only its arguments and never another cell, so a viewport
//! costs O(cells on screen) regardless of catalog size.

use std::iter::FusedIterator;

use crate::constants::{CELL_SIZE, DENSITY_PEAK, MAX_CANDIDATES_PER_CELL};
use crate::density::density_at;
use crate::hash::{self, Salt};
use crate::shape::GalaxyShape;
use crate::star::{Cell, GameSeed, Star, StarCoords, StarId};
use crate::tile::TileBounds;

/// The stars of one cell, in candidate order. Allocates exactly once.
#[must_use]
pub fn generate(seed: GameSeed, cell: Cell) -> Vec<Star> {
    cell_stars(seed, cell).collect()
}

/// Allocation-free iterator over the stars of one cell of the small galaxy.
#[must_use]
pub fn cell_stars(seed: GameSeed, cell: Cell) -> CellStars {
    cell_stars_in(seed, GalaxyShape::SMALL, cell)
}

/// The stars of one cell of a galaxy of the given shape, in candidate order.
#[must_use]
pub fn generate_in(seed: GameSeed, shape: GalaxyShape, cell: Cell) -> Vec<Star> {
    cell_stars_in(seed, shape, cell).collect()
}

/// Allocation-free iterator over the stars of one cell of a galaxy of the
/// given shape. Placement hashing is shape-independent; only the density
/// field the candidates are tested against is scaled (see [`GalaxyShape`]).
#[must_use]
pub fn cell_stars_in(seed: GameSeed, shape: GalaxyShape, cell: Cell) -> CellStars {
    let cell_hash = hash::combine([
        seed.to_bits(),
        hash::signed(i64::from(cell.x)),
        hash::signed(i64::from(cell.y)),
    ]);
    CellStars {
        cell_hash,
        origin_x: cell.origin_x(),
        origin_y: cell.origin_y(),
        next: 0,
        candidates: candidate_count(cell_hash),
        inv_scale: shape.inv_scale(),
        clip: None,
    }
}

/// Number of candidate positions a cell offers before density rejection.
fn candidate_count(cell_hash: u64) -> u32 {
    let u = hash::unit(cell_hash, Salt::CellCount);
    // Truncation toward zero of a value in [0, 13): Java's `(int)` cast.
    (u * f64::from(MAX_CANDIDATES_PER_CELL + 1)) as u32
}

/// Iterator over the accepted stars of one cell (see [`cell_stars`]).
#[derive(Debug, Clone)]
pub struct CellStars {
    cell_hash: u64,
    origin_x: f64,
    origin_y: f64,
    next: u32,
    candidates: u32,
    /// `2^-k`: world -> normalised density coordinates (exactly 1 for small).
    inv_scale: f64,
    clip: Option<TileBounds>,
}

impl CellStars {
    /// Restricts the iterator to stars inside `bounds` (min-inclusive,
    /// max-exclusive). Yields exactly the stars a post-filter would, but
    /// candidates outside the box skip the density evaluation and the accept
    /// and id hashes — the common case for deep-zoom tiles much smaller than a
    /// cell.
    #[must_use]
    pub fn clipped_to(mut self, bounds: TileBounds) -> Self {
        self.clip = Some(bounds);
        self
    }
}

impl Iterator for CellStars {
    type Item = Star;

    fn next(&mut self) -> Option<Star> {
        while self.next < self.candidates {
            let index = self.next;
            self.next += 1;

            // Each candidate gets its own decorrelated sub-stream off the cell hash.
            let cand_hash = hash::combine([self.cell_hash, u64::from(index)]);
            let fx = hash::unit(cand_hash, Salt::StarX);
            let fy = hash::unit(cand_hash, Salt::StarY);
            let x = self.origin_x + fx * CELL_SIZE;
            let y = self.origin_y + fy * CELL_SIZE;

            if self.clip.is_some_and(|b| !b.contains(x, y)) {
                continue;
            }

            let accept = density_at(x * self.inv_scale, y * self.inv_scale) / DENSITY_PEAK;
            let roll = hash::unit(cand_hash, Salt::DensityAccept);
            if roll >= accept {
                continue; // rejected by the density field
            }

            let id = StarId::from_bits(hash::combine([cand_hash, Salt::StarId.value()]));
            return Some(Star::new(id, StarCoords::new(x, y)));
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some((self.candidates - self.next) as usize))
    }
}

impl FusedIterator for CellStars {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::{ARM_HALF_WIDTH, ARM_LOG_BIAS, ARM_LOG_SCALE, ARMS, R_MAX, WIND};

    const SEED: GameSeed = GameSeed::new(0xC0_FFEE);

    /// Pinned by the Java `StarFieldGeneratorTest.GOLDEN_PATCH_HASH`.
    const GOLDEN_PATCH_HASH: i64 = 8_405_097_635_591_554_367;

    /// Canonical order-sensitive fold of a star list (the Java test's fold).
    fn fold_hash(stars: &[Star]) -> i64 {
        let mut h: i64 = 1_125_899_906_842_597;
        for s in stars {
            h = h.wrapping_mul(31).wrapping_add(s.id.get());
            h = h
                .wrapping_mul(31)
                .wrapping_add(s.pos.x.to_bits().cast_signed());
            h = h
                .wrapping_mul(31)
                .wrapping_add(s.pos.y.to_bits().cast_signed());
        }
        h
    }

    fn patch_hash(seed: GameSeed) -> i64 {
        let mut h: i64 = 0;
        for cx in -5..=5 {
            for cy in -5..=5 {
                h = h
                    .wrapping_mul(1_099_511_628_211)
                    .wrapping_add(fold_hash(&generate(seed, Cell::new(cx, cy))));
            }
        }
        h
    }

    /// Total stars in the 3x3 block of cells around a world position.
    fn count_near(x: f64, y: f64) -> usize {
        let c = Cell::containing(x, y);
        let mut total = 0;
        for dx in -1..=1 {
            for dy in -1..=1 {
                total += cell_stars(SEED, Cell::new(c.x + dx, c.y + dy)).count();
            }
        }
        total
    }

    /// Whether (x, y) lies within ~half an arm-width of the nearest arm crest.
    fn on_arm_crest(x: f64, y: f64, r: f64) -> bool {
        let phase = WIND * crate::density::ln(r.max(1.0) / R_MAX * ARM_LOG_SCALE + ARM_LOG_BIAS);
        let theta = libm::atan2(y, x);
        let spacing = 2.0 * std::f64::consts::PI / f64::from(ARMS);
        let delta = theta - phase;
        let delta = delta - spacing * (delta / spacing + 0.5).floor();
        delta.abs() < ARM_HALF_WIDTH * 0.6
    }

    #[test]
    fn repeated_calls_are_identical() {
        let cell = Cell::new(3, -2);
        let a = generate(SEED, cell);
        let b = generate(SEED, cell);
        assert_eq!(a, b);
        assert_eq!(fold_hash(&a), fold_hash(&b));
    }

    #[test]
    fn no_hidden_state() {
        let target = Cell::new(1, 1);
        let clean = generate(SEED, target);
        let mut acc = 0;
        for i in 0..50 {
            let seed = GameSeed::new(SEED.get() ^ i64::from(i));
            acc ^= fold_hash(&generate(seed, Cell::new(i, -i)));
        }
        std::hint::black_box(acc);
        assert_eq!(clean, generate(SEED, target));
    }

    #[test]
    fn different_seeds_differ() {
        assert_ne!(patch_hash(SEED), patch_hash(GameSeed::new(SEED.get() + 1)));
    }

    #[test]
    fn golden_patch_hash() {
        assert_eq!(
            patch_hash(SEED),
            GOLDEN_PATCH_HASH,
            "placement output changed; this breaks parity with the client"
        );
    }

    #[test]
    fn bulge_denser_than_halo() {
        let bulge = count_near(0.0, 0.0);
        let halo = count_near(850.0, 0.0);
        assert!(bulge > halo * 3, "bulge={bulge} halo={halo}");
    }

    #[test]
    fn arm_denser_than_inter_arm() {
        let r = 450.0;
        let (mut arm_total, mut arm_samples) = (0usize, 0usize);
        let (mut inter_total, mut inter_samples) = (0usize, 0usize);
        for deg in (0..360).step_by(5) {
            let th = f64::from(deg).to_radians();
            let (x, y) = (libm::cos(th) * r, libm::sin(th) * r);
            let c = count_near(x, y);
            if on_arm_crest(x, y, r) {
                arm_total += c;
                arm_samples += 1;
            } else {
                inter_total += c;
                inter_samples += 1;
            }
        }
        let arm_avg = arm_total as f64 / arm_samples as f64;
        let inter_avg = inter_total as f64 / inter_samples as f64;
        assert!(arm_avg > inter_avg, "armAvg={arm_avg} interAvg={inter_avg}");
    }

    #[test]
    fn no_stars_beyond_radius() {
        let cells_across = (R_MAX * 1.4 / CELL_SIZE).ceil() as i32;
        for cx in (-cells_across..=cells_across).step_by(3) {
            for cy in (-cells_across..=cells_across).step_by(3) {
                for s in cell_stars(SEED, Cell::new(cx, cy)) {
                    let rr = libm::hypot(s.pos.x, s.pos.y);
                    assert!(rr <= R_MAX + 1e-9, "star outside R_MAX at r={rr}");
                }
            }
        }
    }

    #[test]
    fn output_is_bounded_per_cell() {
        for cx in -20..=20 {
            for cy in -20..=20 {
                let n = cell_stars(SEED, Cell::new(cx, cy)).count();
                assert!(n <= MAX_CANDIDATES_PER_CELL as usize);
            }
        }
    }

    #[test]
    fn clipping_equals_post_filtering() {
        let bounds = TileBounds::new(-37.5, -12.25, 61.0, 80.0);
        for cx in -2..=2 {
            for cy in -2..=2 {
                let cell = Cell::new(cx, cy);
                let filtered: Vec<Star> = cell_stars(SEED, cell)
                    .filter(|s| bounds.contains(s.pos.x, s.pos.y))
                    .collect();
                let clipped: Vec<Star> = cell_stars(SEED, cell).clipped_to(bounds).collect();
                assert_eq!(clipped, filtered);
            }
        }
    }
}
