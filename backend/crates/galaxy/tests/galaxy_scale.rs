//! The scale claims of `docs/architecture/02-galaxy-scale.md`, measured.
//!
//! Nobody can enumerate a billion-star galaxy, so its population is *estimated*: a
//! deterministic uniform sample of placement cells is generated with the real catalog
//! generator and scaled by the number of cells. The estimate must agree with the analytic
//! expectation ([`GalaxyShape::expected_star_count`]) for every class, and the small galaxy —
//! the only one small enough — is also counted exactly.

use stellar_galaxy::hash;
use stellar_galaxy::{Cell, GalaxyShape, GameSeed, catalog, starfield};

const SEED: GameSeed = GameSeed::new(0xC0_FFEE);

/// Monte-Carlo estimate of the star count: mean stars per uniformly sampled cell of the
/// bounding square, times the number of cells. Returns `(estimate, standard error)`.
fn estimate(seed: GameSeed, shape: GalaxyShape, samples: u64) -> (f64, f64) {
    let n = shape.cells_per_axis();
    let half = i64::try_from(n / 2).expect("fits");
    let (mut sum, mut sum_sq) = (0.0_f64, 0.0_f64);
    for i in 0..samples {
        let h = hash::combine([0x5CA1E, shape.id(), i]);
        let cx = i64::try_from(hash::mix(h) % n).expect("fits") - half;
        let cy = i64::try_from(hash::mix(h ^ 0xA5A5_A5A5) % n).expect("fits") - half;
        let cell = Cell::new(
            i32::try_from(cx).expect("cell"),
            i32::try_from(cy).expect("cell"),
        );
        let count = starfield::cell_stars_in(seed, shape, cell).count() as f64;
        sum += count;
        sum_sq += count * count;
    }
    let samples_f = samples as f64;
    let mean = sum / samples_f;
    let variance = (sum_sq / samples_f - mean * mean).max(0.0);
    let cells = (n as f64) * (n as f64);
    (mean * cells, (variance / samples_f).sqrt() * cells)
}

#[test]
fn star_counts_match_the_expectation_in_every_class() {
    for shape in GalaxyShape::ALL {
        // The small galaxy has only 1600 cells; sample the others 150k times.
        let samples = if shape == GalaxyShape::SMALL {
            40_000
        } else {
            150_000
        };
        let (got, stderr) = estimate(SEED, shape, samples);
        let want = shape.expected_star_count();
        eprintln!(
            "{shape:>9}: expected {want:>14.4e}  estimated {got:>14.4e} ± {stderr:.2e}  ({samples} cells sampled of {:.3e})",
            (shape.cells_per_axis() as f64).powi(2)
        );
        // Within 4 standard errors and, independently, within 5%. (For `small` the cells
        // themselves are one realisation of the field, so its tolerance is the looser one.)
        let tolerance = if shape == GalaxyShape::SMALL {
            0.10 * want
        } else {
            (4.0 * stderr).min(0.05 * want)
        };
        assert!(
            (got - want).abs() < tolerance,
            "{shape}: estimated {got:.4e}, expected {want:.4e} (stderr {stderr:.2e})"
        );
    }
}

#[test]
fn colossal_is_a_billion_star_galaxy() {
    let shape = GalaxyShape::COLOSSAL;
    assert!(shape.expected_star_count() > 2.8e9);
    // A second seed and sample: the estimate's lower 4-sigma bound clears a billion.
    let (got, stderr) = estimate(GameSeed::new(-12_345), shape, 100_000);
    assert!(got - 4.0 * stderr > 1.0e9, "{got:.4e} ± {stderr:.2e}");
    assert!(GalaxyShape::LARGE.expected_star_count() > 1.0e7);
}

#[test]
fn the_small_galaxy_counted_exactly_is_the_historical_one() {
    let mut total = 0usize;
    for cx in -20..20 {
        for cy in -20..20 {
            let cell = Cell::new(cx, cy);
            let stars: Vec<_> = catalog::cell_stars_in(SEED, GalaxyShape::SMALL, cell).collect();
            // Bit-identical to the shape-less generator.
            assert_eq!(stars, catalog::generate_cell(SEED, cell));
            total += stars.len();
        }
    }
    let want = GalaxyShape::SMALL.expected_star_count();
    assert!(
        (total as f64 - want).abs() < 0.1 * want,
        "{total} stars vs expected {want}"
    );
}

/// Every class is the same spiral: a patch of cells at a normalised position in a big
/// galaxy holds as many stars as the density field of the small galaxy predicts there.
#[test]
fn local_density_follows_the_scale_invariant_field() {
    use stellar_galaxy::constants::{CELL_SIZE, DENSITY_PEAK, MAX_CANDIDATES_PER_CELL};
    use stellar_galaxy::density;

    for shape in [GalaxyShape::LARGE, GalaxyShape::COLOSSAL] {
        let half = f64::from(i32::try_from(shape.cells_per_axis()).expect("fits")) / 2.0;
        // Normalised probes: bulge, mid disc, outer disc, beyond the rim.
        for (u, v) in [
            (0.0, 0.0),
            (0.3, 0.1),
            (-0.5, 0.45),
            (0.9, 0.0),
            (0.0, 1.05),
        ] {
            let (cx, cy) = ((u * half) as i32, (v * half) as i32);
            let (mut total, mut predicted) = (0usize, 0.0_f64);
            for dx in 0..24 {
                for dy in 0..24 {
                    let cell = Cell::new(cx + dx, cy + dy);
                    total += starfield::cell_stars_in(SEED, shape, cell).count();
                    let (x, y) = (
                        (f64::from(cell.x) + 0.5) * CELL_SIZE * shape.inv_scale(),
                        (f64::from(cell.y) + 0.5) * CELL_SIZE * shape.inv_scale(),
                    );
                    predicted += f64::from(MAX_CANDIDATES_PER_CELL) / 2.0
                        * density::density_at(x, y)
                        / DENSITY_PEAK;
                }
            }
            let total = total as f64;
            assert!(
                (total - predicted).abs() <= 0.2 * predicted + 12.0,
                "{shape} at ({u},{v}): {total} stars, field predicts {predicted:.1}"
            );
            if v > 1.0 {
                assert_eq!(total, 0.0, "nothing beyond the rim");
            }
        }
    }
}
