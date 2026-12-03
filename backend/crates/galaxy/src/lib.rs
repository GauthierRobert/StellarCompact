//! Procedural galaxy for Stellar Compact: the pure, deterministic library that
//! turns `(gameSeed, position)` into stars, systems, lanes and home placements,
//! plus the quadtree/Hilbert tile addressing used to serve them.
//!
//! Nothing here is stored: the catalog is a closed-form function of the seed,
//! so billions of potential stars cost nothing until a cell is asked for
//! (`docs/architecture/02-galaxy-scale.md`). The crate has no I/O, no clock, no
//! unseeded randomness and no hash-ordered collections.
//!
//! # Cross-language contract
//!
//! The Angular client regenerates scenery with its own TypeScript port
//! (`frontend/src/app/features/galaxy/catalog-generator.ts`) of the algorithm
//! specified in `docs/specs/procedural-catalog-algorithm.md`. This crate is
//! bit-identical to it (and to the retired Java module it was ported from):
//!
//! * integer hashing is wrapping `u64` SplitMix64 ([`hash`]);
//! * unit doubles are the top 53 hash bits times `2^-53` (exact);
//! * all other arithmetic is plain IEEE-754 `f64` in the same evaluation order;
//! * transcendental functions go through the `libm` crate and only ever feed
//!   the density accept/reject comparison ([`density`]), never an emitted value.
//!
//! `tests/ts_parity.rs` asserts this against vectors produced by the real
//! TypeScript generator; `tests/java_reference.rs` against the Java module.
//!
//! # Map
//!
//! | Module | Contents |
//! |---|---|
//! | [`hash`] | SplitMix64 mixing, [`Salt`] sub-streams |
//! | [`constants`] | fixed galaxy-shape and generation constants |
//! | [`density`] | log-spiral + bulge + halo density field |
//! | [`star`] | [`GameSeed`], [`StarId`], [`Cell`], [`Star`], [`CatalogStar`], [`SpectralClass`] |
//! | [`starfield`] | per-cell star placement |
//! | [`catalog`] | fully-derived catalog stars per cell / bounding box |
//! | [`system`] | star systems and planet rosters |
//! | [`lane`] | natural-lane graph and its generator |
//! | [`pathfinder`] | shortest path by lane ticks |
//! | [`home`] | balanced, separated home-system placement |
//! | [`tile`] | quadtree addressing, tile bounds, Hilbert curve |
//! | [`shape`] | [`GalaxyShape`]: size classes, scale-invariant density, shape-derived LOD |
//! | [`aggregate`] | bounded-cost summaries of coarse tiles (impostors + representative stars) |
//!
//! # Example
//!
//! ```
//! use stellar_galaxy::{catalog, home, lane, pathfinder, starfield, system};
//! use stellar_galaxy::{Biome, Cell, GameSeed, HomePlacementConfig, TileAddress};
//!
//! let seed = GameSeed::new(0xC0FFEE);
//!
//! // A star-list tile: every catalog star in its footprint, in wire order.
//! let tile = TileAddress::new(3, 4, 4)?;
//! let stars = catalog::tile_stars(seed, &tile.bounds());
//! assert!(stars.iter().all(|s| tile.bounds().contains(s.x, s.y)));
//!
//! // A playable region: its stars, lane graph, a route and two fair homes.
//! let region: Vec<_> = (-4..=4)
//!     .flat_map(|x| (-4..=4).map(move |y| Cell::new(x, y)))
//!     .flat_map(|cell| starfield::cell_stars(seed, cell))
//!     .collect();
//! let graph = lane::generate(seed, &region)?;
//! let (from, to) = (graph.star_ids()[0], graph.star_ids()[graph.star_count() - 1]);
//! let route = pathfinder::shortest_path(&graph, from, to).expect("regions are connected");
//! assert_eq!(route.nodes.first(), Some(&from));
//!
//! let config = HomePlacementConfig::new(2, 3, 2, 0.35, Biome::Oceanic)?;
//! let homes = home::place(seed, &graph, &config)?;
//! let capital = system::generate(seed, homes.home_star_ids()[0]);
//! assert!(capital.planets.iter().any(|p| p.biome() == Biome::Oceanic));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod aggregate;
pub mod catalog;
pub mod constants;
pub mod density;
pub mod hash;
pub mod home;
pub mod lane;
pub mod pathfinder;
pub mod shape;
pub mod star;
pub mod starfield;
pub mod system;
pub mod tile;

mod javafp;

pub use hash::Salt;
pub use home::{HomeConfigError, HomePlacement, HomePlacementConfig, HomePlacementError};
pub use lane::{Lane, LaneError, LaneGraph, LaneGraphError};
pub use pathfinder::Path;
pub use shape::GalaxyShape;
pub use star::{CatalogStar, Cell, GameSeed, SpectralClass, Star, StarCoords, StarId};
pub use system::{
    Biome, InvalidPlanet, Planet, PlanetSize, Resource, ResourceYield, StarAttributes, StarSystem,
};
pub use tile::{TileAddress, TileBounds, TileError};
