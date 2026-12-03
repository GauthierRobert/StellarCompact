//! Core value types: seeds, star identities, positions, cells and catalog stars.

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::constants::CELL_SIZE;

/// The per-match galaxy seed: 64 opaque bits.
///
/// Stored signed because that is how it travels (a JSON number / Java `long`);
/// hashing uses the raw bits, so `GameSeed::new(-1)` and
/// `GameSeed::from_bits(u64::MAX)` are the same seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GameSeed(i64);

impl GameSeed {
    /// Wraps a signed seed value.
    #[inline]
    #[must_use]
    pub const fn new(seed: i64) -> Self {
        Self(seed)
    }

    /// Reinterprets 64 raw bits as a seed.
    #[inline]
    #[must_use]
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits.cast_signed())
    }

    /// The signed value.
    #[inline]
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }

    /// The raw bits fed to the hash.
    #[inline]
    #[must_use]
    pub const fn to_bits(self) -> u64 {
        self.0.cast_unsigned()
    }
}

impl From<i64> for GameSeed {
    fn from(seed: i64) -> Self {
        Self(seed)
    }
}

impl fmt::Display for GameSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A star's stable 64-bit identity, hashed from `(gameSeed, cell, candidate)`.
/// It doubles as the per-star seed every system attribute is derived from.
///
/// # Two orderings — read this before sorting ids
///
/// `Ord` is the **signed** order (Java `long` natural order). The lane graph
/// and home placement canonicalise on it (node order, the `a < b` lane
/// orientation, tiebreaks), so it is the order that reproduces their output.
/// Tile star lists and the client use the **unsigned** order / decimal form
/// (`Long.compareUnsigned`, `Long.toUnsignedString`, the TypeScript `id`
/// string): use [`StarId::cmp_unsigned`] and [`StarId::to_unsigned_string`].
///
/// Serialises as the signed JSON number (the existing tile wire field
/// `localId`); `Display` prints the same signed value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StarId(i64);

impl StarId {
    /// Wraps a signed id value.
    #[inline]
    #[must_use]
    pub const fn new(id: i64) -> Self {
        Self(id)
    }

    /// Reinterprets 64 raw hash bits as an id.
    #[inline]
    #[must_use]
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits.cast_signed())
    }

    /// The signed value.
    #[inline]
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }

    /// The raw bits (the unsigned value the client sees).
    #[inline]
    #[must_use]
    pub const fn to_bits(self) -> u64 {
        self.0.cast_unsigned()
    }

    /// Unsigned comparison — the order of tile star lists.
    #[inline]
    #[must_use]
    pub fn cmp_unsigned(&self, other: &Self) -> Ordering {
        self.to_bits().cmp(&other.to_bits())
    }

    /// The unsigned decimal form used by the client and the parity fixtures.
    #[must_use]
    pub fn to_unsigned_string(self) -> String {
        self.to_bits().to_string()
    }

    /// Parses the unsigned decimal form; `None` if it is not a `u64`.
    #[must_use]
    pub fn from_unsigned_str(s: &str) -> Option<Self> {
        s.parse::<u64>().ok().map(Self::from_bits)
    }
}

impl From<i64> for StarId {
    fn from(id: i64) -> Self {
        Self(id)
    }
}

impl fmt::Display for StarId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A continuous position in galaxy space (origin at the galactic centre,
/// radius bounded by [`R_MAX`](crate::constants::R_MAX)).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StarCoords {
    /// Galaxy-space x.
    pub x: f64,
    /// Galaxy-space y.
    pub y: f64,
}

impl StarCoords {
    /// A position.
    #[inline]
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// A placed star: stable id plus position. The minimal output of placement;
/// visual attributes and planets are derived from [`Star::id`] on demand.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Star {
    /// Stable seed-derived identity / per-star seed.
    pub id: StarId,
    /// Position in galaxy space.
    pub pos: StarCoords,
}

impl Star {
    /// A star at a position.
    #[inline]
    #[must_use]
    pub const fn new(id: StarId, pos: StarCoords) -> Self {
        Self { id, pos }
    }
}

/// An integer address in the placement grid of square cells of side
/// [`CELL_SIZE`]. Placement is a pure function of `(seed, cell)` that touches
/// no other cell, which is what makes generation O(visible).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Cell {
    /// Cell column.
    pub x: i32,
    /// Cell row.
    pub y: i32,
}

impl Cell {
    /// A cell address.
    #[inline]
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    /// The cell containing a world position (saturating at the `i32` range).
    #[inline]
    #[must_use]
    pub fn containing(x: f64, y: f64) -> Self {
        Self::new(cell_index(x), cell_index(y))
    }

    /// World-space x of the cell's minimum corner.
    #[inline]
    #[must_use]
    pub fn origin_x(self) -> f64 {
        f64::from(self.x) * CELL_SIZE
    }

    /// World-space y of the cell's minimum corner.
    #[inline]
    #[must_use]
    pub fn origin_y(self) -> f64 {
        f64::from(self.y) * CELL_SIZE
    }
}

/// `(int) Math.floor(w / CELL_SIZE)`: saturating, NaN -> 0.
#[inline]
pub(crate) fn cell_index(w: f64) -> i32 {
    (w / CELL_SIZE).floor() as i32
}

/// A fully-derived catalog star: position plus the visual attributes the
/// renderer needs. This is the unit of the server/client parity contract — the
/// exact fields the TypeScript client regenerates for scenery it was never
/// sent. Planet rosters are zoom-gated detail derived from the same `id`
/// ([`crate::system::generate`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CatalogStar {
    /// Stable identity (same on both sides).
    pub id: StarId,
    /// Galaxy-space x.
    pub x: f64,
    /// Galaxy-space y.
    pub y: f64,
    /// Morgan-Keenan spectral class.
    pub spectral: SpectralClass,
    /// Relative luminosity (Sol, class G, is about 1.0).
    pub brightness: f64,
    /// Relative stellar radius (Sol is about 1.0).
    pub size: f64,
}

/// Morgan-Keenan spectral classes, hottest to coolest.
///
/// Each class has a selection weight (out of [`SpectralClass::TOTAL_WEIGHT`])
/// and `[min, max]` bands for relative brightness and size. The weights are a
/// stylised main-sequence mix: M dwarfs dominate, O stars are rare but
/// observable, and counts are monotone O < B < A < F < G < K < M. Bands are
/// monotone too, so a hotter class is always brighter and bigger.
///
/// | Class | weight | brightness | size |
/// |---|---|---|---|
/// | O | 1 | 12.0–30.0 | 6.0–10.0 |
/// | B | 12 | 5.0–12.0 | 3.0–6.0 |
/// | A | 30 | 2.5–5.0 | 1.6–3.0 |
/// | F | 60 | 1.3–2.5 | 1.1–1.6 |
/// | G | 100 | 0.7–1.3 | 0.9–1.1 |
/// | K | 220 | 0.3–0.7 | 0.6–0.9 |
/// | M | 577 | 0.05–0.3 | 0.3–0.6 |
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SpectralClass {
    /// Blue; hottest, largest, brightest; vanishingly rare.
    O,
    /// Blue-white; rare.
    B,
    /// White.
    A,
    /// Yellow-white.
    F,
    /// Yellow, Sol-like.
    G,
    /// Orange dwarf; common.
    K,
    /// Red dwarf; coolest, smallest, dimmest; by far the most common.
    M,
}

/// Per-class generation parameters.
struct ClassBand {
    weight: u32,
    brightness: (f64, f64),
    size: (f64, f64),
}

impl SpectralClass {
    /// Every class in declaration (CDF) order.
    pub const ALL: [Self; 7] = [
        Self::O,
        Self::B,
        Self::A,
        Self::F,
        Self::G,
        Self::K,
        Self::M,
    ];

    /// Sum of all class weights: the denominator of the weighted pick.
    pub const TOTAL_WEIGHT: u32 = 1000;

    const fn band(self) -> ClassBand {
        let (weight, brightness, size) = match self {
            Self::O => (1, (12.0, 30.0), (6.0, 10.0)),
            Self::B => (12, (5.0, 12.0), (3.0, 6.0)),
            Self::A => (30, (2.5, 5.0), (1.6, 3.0)),
            Self::F => (60, (1.3, 2.5), (1.1, 1.6)),
            Self::G => (100, (0.7, 1.3), (0.9, 1.1)),
            Self::K => (220, (0.3, 0.7), (0.6, 0.9)),
            Self::M => (577, (0.05, 0.3), (0.3, 0.6)),
        };
        ClassBand {
            weight,
            brightness,
            size,
        }
    }

    /// Relative selection weight.
    #[must_use]
    pub const fn weight(self) -> u32 {
        self.band().weight
    }

    /// Lower bound of the class's relative brightness band.
    #[must_use]
    pub const fn min_brightness(self) -> f64 {
        self.band().brightness.0
    }

    /// Upper bound of the class's relative brightness band.
    #[must_use]
    pub const fn max_brightness(self) -> f64 {
        self.band().brightness.1
    }

    /// Lower bound of the class's relative size band.
    #[must_use]
    pub const fn min_size(self) -> f64 {
        self.band().size.0
    }

    /// Upper bound of the class's relative size band.
    #[must_use]
    pub const fn max_size(self) -> f64 {
        self.band().size.1
    }

    /// Declaration index, O = 0 .. M = 6 (the renderer's palette index).
    #[must_use]
    pub const fn ordinal(self) -> usize {
        self as usize
    }

    /// The wire spelling: the single letter.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::O => "O",
            Self::B => "B",
            Self::A => "A",
            Self::F => "F",
            Self::G => "G",
            Self::K => "K",
            Self::M => "M",
        }
    }

    /// Picks a class from a uniform `[0, 1)` roll by walking the weighted CDF
    /// in declaration order; a roll that rounds past the end falls to `M`.
    #[must_use]
    pub fn from_roll(roll: f64) -> Self {
        let target = roll * f64::from(Self::TOTAL_WEIGHT);
        let mut acc = 0.0;
        for class in Self::ALL {
            acc += f64::from(class.weight());
            if target < acc {
                return class;
            }
        }
        Self::M
    }
}

impl fmt::Display for SpectralClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_weight_is_the_sum_of_class_weights() {
        let sum: u32 = SpectralClass::ALL.iter().map(|c| c.weight()).sum();
        assert_eq!(sum, SpectralClass::TOTAL_WEIGHT);
    }

    #[test]
    fn from_roll_walks_the_cdf() {
        assert_eq!(SpectralClass::from_roll(0.0), SpectralClass::O);
        assert_eq!(SpectralClass::from_roll(0.000_999), SpectralClass::O);
        assert_eq!(SpectralClass::from_roll(0.001), SpectralClass::B);
        assert_eq!(SpectralClass::from_roll(0.422_999), SpectralClass::K);
        assert_eq!(SpectralClass::from_roll(0.423), SpectralClass::M);
        assert_eq!(SpectralClass::from_roll(1.0), SpectralClass::M);
    }

    #[test]
    fn ids_have_signed_and_unsigned_views() {
        let id = StarId::from_bits(17_328_507_225_695_688_935);
        assert!(id.get() < 0);
        assert_eq!(id.to_unsigned_string(), "17328507225695688935");
        assert_eq!(StarId::from_unsigned_str("17328507225695688935"), Some(id));
        assert_eq!(StarId::from_unsigned_str("-1"), None);
        let small = StarId::new(5);
        assert!(id < small, "signed order");
        assert_eq!(id.cmp_unsigned(&small), Ordering::Greater);
    }

    #[test]
    fn cells_floor_toward_negative_infinity() {
        assert_eq!(Cell::containing(0.0, -0.1), Cell::new(0, -1));
        assert_eq!(Cell::containing(49.999, 50.0), Cell::new(0, 1));
        assert_eq!(Cell::new(-7, 5).origin_x(), -350.0);
    }

    #[test]
    fn wire_spellings_are_pinned() {
        for class in SpectralClass::ALL {
            assert_eq!(class.to_string(), class.name());
        }
        assert_eq!(SpectralClass::K.ordinal(), 5);
    }
}
