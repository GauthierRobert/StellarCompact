//! Rough single-thread throughput of the hot paths. Not a rigorous benchmark —
//! a quick sanity check after touching the generators:
//!
//! ```text
//! cargo run -p stellar-galaxy --release --example throughput
//! ```

use std::hint::black_box;
use std::time::Instant;

use stellar_galaxy::{
    Biome, Cell, GameSeed, HomePlacementConfig, Star, TileAddress, catalog, home, lane, starfield,
};

fn timed<T>(label: &str, units: u64, unit: &str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = work();
    let secs = start.elapsed().as_secs_f64();
    println!(
        "{label:<44} {:>9.2} ms  {:>12.0} {unit}/s",
        secs * 1e3,
        units as f64 / secs
    );
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let seed = GameSeed::new(0xC0_FFEE);

    // Every cell of the galaxy square.
    let cells: Vec<Cell> = (-20..20)
        .flat_map(|x| (-20..20).map(move |y| Cell::new(x, y)))
        .collect();
    let stars = timed(
        "catalog: whole galaxy by cell",
        cells.len() as u64,
        "cells",
        || {
            cells
                .iter()
                .map(|&c| catalog::cell_stars(seed, c).count())
                .sum::<usize>()
        },
    );
    println!("  -> {stars} stars");

    for level in [3, 6, 12, 20] {
        let n = 1u64 << level;
        let tiles: Vec<TileAddress> = (0..4096u64)
            .map(|i| {
                let (x, y) = (
                    i.wrapping_mul(2_654_435_761) % n,
                    i.wrapping_mul(40_503) % n,
                );
                TileAddress::new(level, x, y)
            })
            .collect::<Result<_, _>>()?;
        let label = format!("catalog: {} star-list tiles at level {level}", tiles.len());
        timed(&label, tiles.len() as u64, "tiles", || {
            let mut total = 0usize;
            for tile in &tiles {
                catalog::for_each_in_bounds(seed, &tile.bounds(), |s| {
                    total += usize::from(black_box(s).brightness > 0.0);
                });
            }
            total
        });
    }

    let region: Vec<Star> = cells
        .iter()
        .flat_map(|&c| starfield::cell_stars(seed, c))
        .collect();
    let graph = timed(
        "lanes: whole-galaxy graph",
        region.len() as u64,
        "stars",
        || lane::generate(seed, &region),
    )?;
    println!(
        "  -> {} stars, {} lanes",
        graph.star_count(),
        graph.lane_count()
    );

    let config = HomePlacementConfig::new(8, 4, 2, 0.35, Biome::Oceanic)?;
    let homes = timed("homes: 8 factions on the whole galaxy", 1, "runs", || {
        home::place(seed, &graph, &config)
    })?;
    println!("  -> homes {:?}", homes.home_star_ids());
    Ok(())
}
