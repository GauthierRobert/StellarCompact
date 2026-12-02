//! Fixed generation constants: the shape of the starfield and of the map
//! skeleton built on it.
//!
//! These are not gameplay tunables (those live in the engine's balance
//! profiles). They are part of the determinism contract shared verbatim with
//! the TypeScript client (`CATALOG_CONSTANTS` in `catalog-generator.ts`) and
//! `docs/specs/procedural-catalog-algorithm.md` section 7 — changing any of
//! them changes every generated galaxy and must be done on both sides at once.

// --- Disc geometry (PoC `GALAXY.meta`) ---

/// Maximum galactic radius, in galaxy units.
pub const R_MAX: f64 = 1000.0;
/// Number of spiral arms.
pub const ARMS: u32 = 4;
/// Spiral winding tightness.
pub const WIND: f64 = 2.7;
/// Target visible star count across the disc; informs the density scale.
pub const TARGET_STAR_COUNT: u32 = 5000;

// --- Arm geometry: phase = WIND * ln(r / R_MAX * ARM_LOG_SCALE + ARM_LOG_BIAS) ---

/// Radial scale inside the log-spiral phase.
pub const ARM_LOG_SCALE: f64 = 4.0;
/// Bias inside the log-spiral phase.
pub const ARM_LOG_BIAS: f64 = 1.0;
/// Angular half-width (radians) at which arm membership has fallen to ~1/e.
pub const ARM_HALF_WIDTH: f64 = 0.32;
/// Peak density contribution of sitting on an arm crest.
pub const ARM_WEIGHT: f64 = 1.0;

// --- Bulge / halo ---

/// Radius of the dense central bulge.
pub const BULGE_RADIUS: f64 = 180.0;
/// Peak density contribution at the centre of the bulge.
pub const BULGE_WEIGHT: f64 = 1.4;
/// Constant background density inside `R_MAX` (sparse halo / field stars).
pub const HALO_FLOOR: f64 = 0.06;
/// Exponential scale length of the disc's radial fall-off.
pub const DISC_SCALE_LENGTH: f64 = 420.0;

// --- Cell grid / sampling ---

/// Side length of a placement cell.
pub const CELL_SIZE: f64 = 50.0;
/// Maximum candidate stars hashed per cell before density rejection.
pub const MAX_CANDIDATES_PER_CELL: u32 = 12;
/// Upper bound on the density field (bulge core plus a safety margin), so
/// acceptance probabilities stay strictly below 1.
pub const DENSITY_PEAK: f64 = HALO_FLOOR + ARM_WEIGHT + BULGE_WEIGHT + 0.05;

// --- System & planet rosters ---

/// Inclusive minimum planets per system (no empty systems).
pub const MIN_PLANETS: u32 = 1;
/// Inclusive maximum planets per system.
pub const MAX_PLANETS: u32 = 8;
/// Generation weights per [`Biome`](crate::Biome) in declaration order
/// (Oceanic, Terran, Arid, Desert, Volcanic, Frozen, Toxic, Gas giant): hostile
/// worlds dominate, the two cradle biomes are a 10% minority.
pub const BIOME_WEIGHTS: [u32; 8] = [4, 6, 16, 16, 14, 16, 18, 10];

// --- Natural lane graph ---

/// Maximum proximity lanes a star initiates (k of the k-nearest build).
pub const LANE_MAX_NEIGHBOURS: usize = 4;
/// Maximum length of a proximity lane; farther stars are joined only by the
/// connectivity pass.
pub const LANE_MAX_RADIUS: f64 = 140.0;
/// Travel cost: ticks per galaxy unit of lane length.
pub const LANE_TICKS_PER_UNIT: f64 = 0.05;
/// Floor on a lane's travel cost: no lane is instantaneous.
pub const LANE_MIN_TICKS: u32 = 1;
