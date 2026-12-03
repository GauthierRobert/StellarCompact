//! The tile wire model (`docs/specs/rest-api.md`, "Galaxy tiles").
//!
//! A tile is either an [`AggregateTile`] (coarse zoom: density impostors and summary stats)
//! or a [`StarListTile`] (fine zoom: the procedural stars inside the footprint). Both are pure
//! functions of `(gameSeed, shape, level, x, y, schemaVersion)` — nothing mutable is ever part of a
//! tile, which is what makes the `immutable` caching contract sound.

use serde::{Serialize, Serializer};
use stellar_galaxy::{CatalogStar, SpectralClass, StarId, TileBounds};

/// Tile payload schema version; an input of the ETag.
///
/// Bump it whenever the payload shape or the generation output changes, so cached and CDN
/// copies of the old representation stop validating.
///
/// * `1` — the retired Java service: `localId` a signed 64-bit JSON number, `activeSystemId`
///   present on every star.
/// * `2` — `localId` is the star id's **unsigned decimal string** (a 64-bit id does not
///   survive a JSON number in a browser); `activeSystemId` is gone (a mutable pointer has no
///   place in an immutable body — the overlay layer carries the join).
/// * `3` — galaxy shapes: every tile names its `shape`; an aggregate tile also carries
///   `stars`, a capped sample of real catalog stars (brightest first), and
///   `colorStats.estimatedStars`.
pub const SCHEMA_VERSION: u32 = 3;

/// The LOD tile union, discriminated on the wire by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind")]
pub enum TilePayload {
    /// Coarse zoom (levels below the shape's first star-list level).
    #[serde(rename = "aggregate")]
    Aggregate(AggregateTile),
    /// Fine zoom (the shape's first star-list level and deeper).
    #[serde(rename = "starlist")]
    StarList(StarListTile),
}

/// Coarse-zoom aggregate: the galaxy glow and arm structure without listing stars.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AggregateTile {
    /// Quadtree level.
    pub level: u32,
    /// Tile column.
    pub x: u64,
    /// Tile row.
    pub y: u64,
    /// The galaxy shape (size class) the tile belongs to.
    pub shape: &'static str,
    /// World-space footprint.
    pub bbox: TileBounds,
    /// The densest sample points, brightest first (bounded).
    pub impostors: Vec<Impostor>,
    /// Representative stars: real catalog stars from a bounded, nested sample of the
    /// footprint's cells, brightest first, at most
    /// [`MAX_REPRESENTATIVES`](stellar_galaxy::aggregate::MAX_REPRESENTATIVES).
    pub stars: Vec<StarDto>,
    /// Density summary of the region.
    pub color_stats: ColorStats,
    /// [`SCHEMA_VERSION`].
    pub schema_version: u32,
}

/// A representative density sample used to paint the aggregate glow.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Impostor {
    /// Galaxy-space x.
    pub x: f64,
    /// Galaxy-space y.
    pub y: f64,
    /// Density at the sample.
    pub weight: f64,
}

/// Region density summary (drives the aggregate brightness/tint).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorStats {
    /// Mean density over the samples.
    pub avg_density: f64,
    /// Highest sampled density.
    pub peak_density: f64,
    /// Number of samples taken.
    pub sample_count: u32,
    /// Estimated number of stars in the footprint (it is never counted).
    pub estimated_stars: f64,
}

/// Fine-zoom star list: every catalog star inside the footprint, ordered by unsigned id.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StarListTile {
    /// Quadtree level.
    pub level: u32,
    /// Tile column.
    pub x: u64,
    /// Tile row.
    pub y: u64,
    /// The galaxy shape (size class) the tile belongs to.
    pub shape: &'static str,
    /// World-space footprint.
    pub bbox: TileBounds,
    /// The stars, sorted by unsigned id.
    pub stars: Vec<StarDto>,
    /// [`SCHEMA_VERSION`].
    pub schema_version: u32,
}

/// One procedural star of a fine tile.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StarDto {
    /// The star's stable seed-derived id, as its unsigned decimal string — the same form the
    /// TypeScript client generator uses for `CatalogStar.id` and the key of
    /// `GET /api/galaxy/{gameSeed}/system/{systemId}`.
    #[serde(serialize_with = "unsigned_decimal")]
    pub local_id: StarId,
    /// Galaxy-space x.
    pub x: f64,
    /// Galaxy-space y.
    pub y: f64,
    /// Morgan-Keenan class (`O`..`M`).
    pub spectral: SpectralClass,
    /// Relative luminosity (Sol is about 1.0).
    pub brightness: f64,
    /// Relative stellar radius (Sol is about 1.0).
    pub size: f64,
}

impl From<CatalogStar> for StarDto {
    fn from(star: CatalogStar) -> Self {
        Self {
            local_id: star.id,
            x: star.x,
            y: star.y,
            spectral: star.spectral,
            brightness: star.brightness,
            size: star.size,
        }
    }
}

/// Serialises a star id as its unsigned decimal string, without an intermediate `String`.
pub(crate) fn unsigned_decimal<S: Serializer>(
    id: &StarId,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&id.to_bits())
}
