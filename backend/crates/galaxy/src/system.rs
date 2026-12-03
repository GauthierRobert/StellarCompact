//! Star systems and planet rosters: the pure function
//! `(gameSeed, systemId) -> StarSystem`.
//!
//! Everything is derived from the system base hash `combine(seed, id)` and a
//! per-quantity [`Salt`]; each planet folds its orbit index into its own
//! sub-hash so planets are independent of one another.
//!
//! * spectral class: weighted pick, M-dominant ([`SpectralClass`]);
//! * brightness / size: linear in the class band;
//! * planet count: uniform in `MIN_PLANETS..=MAX_PLANETS`;
//! * biome: weighted by [`BIOME_WEIGHTS`] (mostly inhospitable);
//! * planet size: uniform over the four classes; slots uniform in the size's
//!   band, carried as orbital slots for gas giants and ground slots otherwise.
//!
//! [`Biome`] and [`Resource`] deliberately mirror the engine's enums by name
//! only: this crate stays independent of the engine, and the promotion
//! boundary maps them one-to-one by spelling.

use std::fmt;

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use thiserror::Error;

use crate::constants::{BIOME_WEIGHTS, MAX_PLANETS, MIN_PLANETS};
use crate::hash::{self, Salt};
use crate::star::{GameSeed, SpectralClass, StarId};

/// The four physical resources a planet can yield.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Resource {
    /// Energy.
    Energy,
    /// Minerals.
    Minerals,
    /// Food.
    Food,
    /// Tech.
    Tech,
}

impl Resource {
    /// Every resource in declaration order.
    pub const ALL: [Self; 4] = [Self::Energy, Self::Minerals, Self::Food, Self::Tech];

    /// Declaration index.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        self as usize
    }

    /// The wire spelling (`ENERGY`, `MINERALS`, `FOOD`, `TECH`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Energy => "ENERGY",
            Self::Minerals => "MINERALS",
            Self::Food => "FOOD",
            Self::Tech => "TECH",
        }
    }
}

impl fmt::Display for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// An immutable per-resource yield vector; resources not favoured read as 0.
///
/// Serialises as a JSON object holding only the non-zero entries, in
/// [`Resource`] declaration order (e.g. `{"MINERALS":3,"ENERGY":2}` is written
/// `{"ENERGY":2,"MINERALS":3}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ResourceYield {
    values: [i32; 4],
}

impl ResourceYield {
    /// The empty vector (untreated Toxic worlds produce nothing).
    #[must_use]
    pub const fn none() -> Self {
        Self { values: [0; 4] }
    }

    /// A single-resource yield.
    #[must_use]
    pub const fn of(resource: Resource, amount: i32) -> Self {
        Self::none().plus(resource, amount)
    }

    /// A flat yield across all four resources (the Terran generalist).
    #[must_use]
    pub const fn balanced(amount: i32) -> Self {
        Self {
            values: [amount; 4],
        }
    }

    /// A copy with `amount` added to `resource`.
    #[must_use]
    pub const fn plus(mut self, resource: Resource, amount: i32) -> Self {
        let slot = resource.ordinal();
        self.values[slot] = self.values[slot].saturating_add(amount);
        self
    }

    /// The yield for a resource (0 if not favoured).
    #[must_use]
    pub const fn get(&self, resource: Resource) -> i32 {
        self.values[resource.ordinal()]
    }

    /// The non-zero entries in [`Resource`] declaration order.
    pub fn iter(&self) -> impl Iterator<Item = (Resource, i32)> + '_ {
        Resource::ALL
            .into_iter()
            .map(|r| (r, self.get(r)))
            .filter(|&(_, v)| v != 0)
    }

    /// Sum over all four resources.
    #[must_use]
    pub fn total(&self) -> i64 {
        self.values.iter().map(|&v| i64::from(v)).sum()
    }
}

impl Serialize for ResourceYield {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.iter().count()))?;
        for (resource, amount) in self.iter() {
            map.serialize_entry(&resource, &amount)?;
        }
        map.end()
    }
}

/// The planet biomes. Names and order mirror the engine's `Biome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Biome {
    /// Comfortable cradle world; favours Food. Rare.
    Oceanic,
    /// Generalist cradle world with balanced yields. Rare.
    Terran,
    /// Favours Minerals.
    Arid,
    /// Favours Energy (solar).
    Desert,
    /// Hostile, high reward: Minerals + Energy.
    Volcanic,
    /// Sparse but valuable: favours Tech.
    Frozen,
    /// Yields nothing until terraformed.
    Toxic,
    /// No ground slots, orbital only (skimming Energy).
    GasGiant,
}

impl Biome {
    /// Every biome in declaration order (the order [`BIOME_WEIGHTS`] indexes).
    pub const ALL: [Self; 8] = [
        Self::Oceanic,
        Self::Terran,
        Self::Arid,
        Self::Desert,
        Self::Volcanic,
        Self::Frozen,
        Self::Toxic,
        Self::GasGiant,
    ];

    /// Declaration index.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        self as usize
    }

    /// The wire spelling (`OCEANIC` .. `GAS_GIANT`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Oceanic => "OCEANIC",
            Self::Terran => "TERRAN",
            Self::Arid => "ARID",
            Self::Desert => "DESERT",
            Self::Volcanic => "VOLCANIC",
            Self::Frozen => "FROZEN",
            Self::Toxic => "TOXIC",
            Self::GasGiant => "GAS_GIANT",
        }
    }

    /// Relative generation weight (out of 100).
    #[must_use]
    pub const fn weight(self) -> u32 {
        BIOME_WEIGHTS[self.ordinal()]
    }

    /// Whether the biome has no ground slots and is colonised from orbit only.
    #[must_use]
    pub const fn orbital_only(self) -> bool {
        matches!(self, Self::GasGiant)
    }

    /// The biome's favoured base yields: the procedural baseline a colonised
    /// planet starts from (the engine's balance profile stays authoritative
    /// for the live economy).
    #[must_use]
    pub const fn favoured_yields(self) -> ResourceYield {
        match self {
            Self::Oceanic => ResourceYield::of(Resource::Food, 3),
            Self::Terran => ResourceYield::balanced(2),
            Self::Arid => ResourceYield::of(Resource::Minerals, 3),
            Self::Desert => ResourceYield::of(Resource::Energy, 3),
            Self::Volcanic => ResourceYield::of(Resource::Minerals, 3).plus(Resource::Energy, 2),
            Self::Frozen => ResourceYield::of(Resource::Tech, 3),
            Self::Toxic => ResourceYield::none(),
            Self::GasGiant => ResourceYield::of(Resource::Energy, 4),
        }
    }

    /// Weighted pick over [`BIOME_WEIGHTS`] from a uniform `[0, 1)` roll.
    #[must_use]
    pub fn from_roll(roll: f64) -> Self {
        let total: u32 = BIOME_WEIGHTS.iter().sum();
        let target = roll * f64::from(total);
        let mut acc = 0.0;
        for biome in Self::ALL {
            acc += f64::from(biome.weight());
            if target < acc {
                return biome;
            }
        }
        Self::GasGiant // floating-point guard
    }
}

impl fmt::Display for Biome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A planet's physical size class, bounding its build slots. The bands are
/// monotonic and non-overlapping: a larger planet never has fewer slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlanetSize {
    /// Tiny / dwarf body: 1–2 slots.
    Small,
    /// Mid-size world: 3–4 slots.
    Medium,
    /// Large world: 5–6 slots.
    Large,
    /// Massive world / giant: 7–9 slots.
    Huge,
}

impl PlanetSize {
    /// Every size in declaration order.
    pub const ALL: [Self; 4] = [Self::Small, Self::Medium, Self::Large, Self::Huge];

    /// Declaration index.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        self as usize
    }

    /// The wire spelling (`SMALL`, `MEDIUM`, `LARGE`, `HUGE`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Small => "SMALL",
            Self::Medium => "MEDIUM",
            Self::Large => "LARGE",
            Self::Huge => "HUGE",
        }
    }

    /// Inclusive lower bound on slots.
    #[must_use]
    pub const fn min_slots(self) -> u32 {
        match self {
            Self::Small => 1,
            Self::Medium => 3,
            Self::Large => 5,
            Self::Huge => 7,
        }
    }

    /// Inclusive upper bound on slots.
    #[must_use]
    pub const fn max_slots(self) -> u32 {
        match self {
            Self::Small => 2,
            Self::Medium => 4,
            Self::Large => 6,
            Self::Huge => 9,
        }
    }

    /// Uniform pick over the four sizes from a `[0, 1)` roll.
    #[must_use]
    pub fn from_roll(roll: f64) -> Self {
        let idx = (roll * Self::ALL.len() as f64) as usize;
        Self::ALL[idx.min(Self::ALL.len() - 1)]
    }

    /// Inclusive uniform slot count within this size's band.
    fn slots_for_roll(self, roll: f64) -> u32 {
        let span = self.max_slots() - self.min_slots() + 1;
        (self.min_slots() + (roll * f64::from(span)) as u32).min(self.max_slots())
    }
}

impl fmt::Display for PlanetSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Why a [`Planet`] could not be constructed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InvalidPlanet {
    /// An orbital-only biome was given ground slots.
    #[error("orbital-only biome {biome} must have zero ground slots (got {ground_slots})")]
    GroundSlotsOnOrbitalOnlyBiome {
        /// The offending biome.
        biome: Biome,
        /// The rejected ground-slot count.
        ground_slots: u32,
    },
}

/// One planet of a [`StarSystem`]. Immutable; its base yields are always its
/// biome's favoured yields when produced by the generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Planet {
    orbit_index: u32,
    biome: Biome,
    size: PlanetSize,
    ground_slots: u32,
    orbital_slots: u32,
    base_yields: ResourceYield,
}

impl Planet {
    /// Builds a planet, enforcing that orbital-only biomes carry no ground slots.
    pub fn new(
        orbit_index: u32,
        biome: Biome,
        size: PlanetSize,
        ground_slots: u32,
        orbital_slots: u32,
        base_yields: ResourceYield,
    ) -> Result<Self, InvalidPlanet> {
        if biome.orbital_only() && ground_slots != 0 {
            return Err(InvalidPlanet::GroundSlotsOnOrbitalOnlyBiome {
                biome,
                ground_slots,
            });
        }
        Ok(Self {
            orbit_index,
            biome,
            size,
            ground_slots,
            orbital_slots,
            base_yields,
        })
    }

    /// Stable 0-based roster position (innermost first); the planet's address
    /// within its system.
    #[must_use]
    pub const fn orbit_index(&self) -> u32 {
        self.orbit_index
    }

    /// The planet's biome.
    #[must_use]
    pub const fn biome(&self) -> Biome {
        self.biome
    }

    /// Physical size class.
    #[must_use]
    pub const fn size(&self) -> PlanetSize {
        self.size
    }

    /// Ground build slots (0 for orbital-only biomes).
    #[must_use]
    pub const fn ground_slots(&self) -> u32 {
        self.ground_slots
    }

    /// Orbital build slots.
    #[must_use]
    pub const fn orbital_slots(&self) -> u32 {
        self.orbital_slots
    }

    /// Favoured base yields per resource.
    #[must_use]
    pub const fn base_yields(&self) -> ResourceYield {
        self.base_yields
    }

    /// Total build capacity (ground + orbital).
    #[must_use]
    pub const fn total_slots(&self) -> u32 {
        self.ground_slots + self.orbital_slots
    }
}

/// A star's visual slice: what the catalog and the renderer need.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct StarAttributes {
    /// Spectral class.
    pub spectral: SpectralClass,
    /// Relative luminosity (Sol is about 1.0).
    pub brightness: f64,
    /// Relative stellar radius (Sol is about 1.0).
    pub size: f64,
}

/// A fully derived system: a star plus its planet roster, innermost first.
/// The atomic unit of ownership; regenerated on demand, never stored.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StarSystem {
    /// The star's stable id.
    pub system_id: StarId,
    /// Spectral class.
    pub spectral: SpectralClass,
    /// Relative luminosity.
    pub brightness: f64,
    /// Relative stellar radius.
    pub size: f64,
    /// Planet roster, ordered by orbit index.
    pub planets: Vec<Planet>,
}

impl StarSystem {
    /// Number of planets.
    #[must_use]
    pub fn planet_count(&self) -> usize {
        self.planets.len()
    }

    /// Sum of every planet's base yields across all resources.
    #[must_use]
    pub fn aggregate_base_yield(&self) -> i64 {
        self.planets.iter().map(|p| p.base_yields().total()).sum()
    }
}

#[inline]
fn base_hash(seed: GameSeed, system_id: StarId) -> u64 {
    hash::combine([seed.to_bits(), system_id.to_bits()])
}

#[inline]
fn attributes_from(base: u64) -> StarAttributes {
    let spectral = SpectralClass::from_roll(hash::unit(base, Salt::SpectralClass));
    StarAttributes {
        spectral,
        brightness: lerp(
            spectral.min_brightness(),
            spectral.max_brightness(),
            hash::unit(base, Salt::Brightness),
        ),
        size: lerp(
            spectral.min_size(),
            spectral.max_size(),
            hash::unit(base, Salt::StarSize),
        ),
    }
}

/// Linear interpolation in `[lo, hi]` for a `[0, 1)` roll.
#[inline]
fn lerp(lo: f64, hi: f64, t: f64) -> f64 {
    lo + (hi - lo) * t
}

/// Derives only the star's visual attributes — the allocation-free fast path
/// the catalog and tile generation use. Identical to the corresponding fields
/// of [`generate`].
#[inline]
#[must_use]
pub fn star_attributes(seed: GameSeed, system_id: StarId) -> StarAttributes {
    attributes_from(base_hash(seed, system_id))
}

/// Generates the full system for a star id.
#[must_use]
pub fn generate(seed: GameSeed, system_id: StarId) -> StarSystem {
    let base = base_hash(seed, system_id);
    let attrs = attributes_from(base);
    let planets = (0..planet_count(base))
        .map(|orbit| generate_planet(base, orbit))
        .collect();
    StarSystem {
        system_id,
        spectral: attrs.spectral,
        brightness: attrs.brightness,
        size: attrs.size,
        planets,
    }
}

/// Uniform planet count in `MIN_PLANETS..=MAX_PLANETS`.
fn planet_count(base: u64) -> u32 {
    let u = hash::unit(base, Salt::PlanetCount);
    let span = MAX_PLANETS - MIN_PLANETS + 1;
    (MIN_PLANETS + (u * f64::from(span)) as u32).min(MAX_PLANETS)
}

/// One planet at a given orbit; all rolls decorrelated per orbit.
fn generate_planet(system_base: u64, orbit: u32) -> Planet {
    let planet_base = hash::combine([system_base, u64::from(orbit)]);
    let biome = Biome::from_roll(hash::unit(planet_base, Salt::Biome));
    let size = PlanetSize::from_roll(hash::unit(planet_base, Salt::PlanetSize));
    let band_slots = size.slots_for_roll(hash::unit(planet_base, Salt::SlotCount));
    // A gas giant's capacity is orbital; everything else builds on the ground.
    let (ground_slots, orbital_slots) = if biome.orbital_only() {
        (0, band_slots)
    } else {
        (band_slots, 0)
    };
    Planet {
        orbit_index: orbit,
        biome,
        size,
        ground_slots,
        orbital_slots,
        base_yields: biome.favoured_yields(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::star::{Star, StarCoords};

    const SEED: GameSeed = GameSeed::new(0xC0_FFEE);

    /// Pinned by the Java `SystemGeneratorTest.GOLDEN_SYSTEM_HASH`.
    const GOLDEN_SYSTEM_HASH: i64 = -7_505_506_005_924_917_595;

    fn sys(id: i64) -> StarSystem {
        generate(SEED, StarId::new(id))
    }

    /// Canonical order-sensitive fold of a system (the Java test's fold).
    fn fold_hash(s: &StarSystem) -> i64 {
        fn step(h: i64, v: i64) -> i64 {
            h.wrapping_mul(31).wrapping_add(v)
        }
        let mut h: i64 = 1_125_899_906_842_597;
        h = step(h, s.system_id.get());
        h = step(h, s.spectral.ordinal() as i64);
        h = step(h, s.brightness.to_bits().cast_signed());
        h = step(h, s.size.to_bits().cast_signed());
        for p in &s.planets {
            h = step(h, i64::from(p.orbit_index()));
            h = step(h, p.biome().ordinal() as i64);
            h = step(h, p.size().ordinal() as i64);
            h = step(h, i64::from(p.ground_slots()));
            h = step(h, i64::from(p.orbital_slots()));
            for r in Resource::ALL {
                h = step(h, i64::from(p.base_yields().get(r)));
            }
        }
        h
    }

    fn json<T: Serialize>(value: &T) -> String {
        serde_json::to_string(value).expect("serialisable")
    }

    fn batch_hash(seed: GameSeed) -> i64 {
        (0..256).fold(0i64, |h, id| {
            h.wrapping_mul(1_099_511_628_211)
                .wrapping_add(fold_hash(&generate(seed, StarId::new(id))))
        })
    }

    #[test]
    fn repeated_calls_are_identical() {
        assert_eq!(sys(12345), sys(12345));
        assert_eq!(fold_hash(&sys(12345)), fold_hash(&sys(12345)));
    }

    #[test]
    fn no_hidden_state() {
        let clean = sys(777);
        let mut acc = 0;
        for i in 0..100i64 {
            acc ^= fold_hash(&generate(
                GameSeed::new(SEED.get() ^ i),
                StarId::new(i * 31),
            ));
        }
        std::hint::black_box(acc);
        assert_eq!(clean, sys(777));
    }

    #[test]
    fn star_attributes_match_the_full_system() {
        let star = Star::new(StarId::new(98765), StarCoords::new(10.0, -20.0));
        let full = generate(SEED, star.id);
        let attrs = star_attributes(SEED, star.id);
        assert_eq!(attrs.spectral, full.spectral);
        assert_eq!(attrs.brightness.to_bits(), full.brightness.to_bits());
        assert_eq!(attrs.size.to_bits(), full.size.to_bits());
    }

    #[test]
    fn different_inputs_differ() {
        let h0 = fold_hash(&sys(1));
        let h1 = fold_hash(&generate(GameSeed::new(SEED.get() + 1), StarId::new(1)));
        let h2 = fold_hash(&sys(2));
        assert_ne!(h0, h1, "distinct seeds must differ");
        assert_ne!(h0, h2, "distinct ids must differ");
    }

    #[test]
    fn golden_system_hash() {
        assert_eq!(
            batch_hash(SEED),
            GOLDEN_SYSTEM_HASH,
            "roster output changed; this breaks replay of existing matches"
        );
    }

    #[test]
    fn planet_count_bounded() {
        for id in 0..5000 {
            let n = sys(id).planet_count() as u32;
            assert!(
                (MIN_PLANETS..=MAX_PLANETS).contains(&n),
                "out of bounds: {n}"
            );
        }
    }

    #[test]
    fn slot_placement_by_biome() {
        for id in 0..5000 {
            for p in &sys(id).planets {
                if p.biome() == Biome::GasGiant {
                    assert_eq!(p.ground_slots(), 0);
                    assert!(p.orbital_slots() > 0);
                } else {
                    assert_eq!(p.orbital_slots(), 0);
                    assert!(p.ground_slots() > 0);
                }
            }
        }
    }

    #[test]
    fn slots_respect_size_band() {
        for id in 0..8000 {
            for p in &sys(id).planets {
                let slots = p.total_slots();
                assert!(
                    (p.size().min_slots()..=p.size().max_slots()).contains(&slots),
                    "slots {slots} outside band for {}",
                    p.size()
                );
            }
        }
        assert!(PlanetSize::Small.max_slots() < PlanetSize::Medium.min_slots());
        assert!(PlanetSize::Medium.max_slots() < PlanetSize::Large.min_slots());
        assert!(PlanetSize::Large.max_slots() < PlanetSize::Huge.min_slots());
    }

    #[test]
    fn yields_match_biome() {
        let desert = (0..5000)
            .flat_map(|id| sys(id).planets)
            .find(|p| p.biome() == Biome::Desert)
            .expect("at least one Desert planet in the sample");
        assert!(desert.base_yields().get(Resource::Energy) > 0);
        for id in 0..500 {
            for p in &sys(id).planets {
                assert_eq!(p.base_yields(), p.biome().favoured_yields());
            }
        }
    }

    #[test]
    fn spectral_distribution_sane() {
        let total = 100_000;
        let mut counts = [0u32; 7];
        for id in 0..total {
            counts[star_attributes(SEED, StarId::new(id)).spectral.ordinal()] += 1;
        }
        let m = f64::from(counts[SpectralClass::M.ordinal()]) / total as f64;
        let o = f64::from(counts[SpectralClass::O.ordinal()]) / total as f64;
        assert!(m > 0.40, "M should dominate; was {m}");
        assert!(o < 0.01, "O should be rare; was {o}");
        assert!(counts[0] > 0, "O should still appear");
        assert!(
            counts.windows(2).all(|w| w[1] > w[0]),
            "monotone: {counts:?}"
        );
    }

    #[test]
    fn brightness_and_size_correlate_with_class() {
        let mut sums = [(0.0f64, 0.0f64, 0u32); 7];
        for id in 0..100_000 {
            let a = star_attributes(SEED, StarId::new(id));
            let acc = &mut sums[a.spectral.ordinal()];
            acc.0 += a.brightness;
            acc.1 += a.size;
            acc.2 += 1;
            assert!(
                (a.spectral.min_brightness()..=a.spectral.max_brightness()).contains(&a.brightness)
            );
            assert!((a.spectral.min_size()..=a.spectral.max_size()).contains(&a.size));
        }
        let mean = |c: SpectralClass| {
            let (b, s, n) = sums[c.ordinal()];
            (b / f64::from(n), s / f64::from(n))
        };
        let (o_bright, o_size) = mean(SpectralClass::O);
        let (m_bright, m_size) = mean(SpectralClass::M);
        assert!(o_bright > m_bright, "O must be brighter than M");
        assert!(o_size > m_size, "O must be bigger than M");
    }

    #[test]
    fn biome_distribution_plausible() {
        let mut counts = [0u32; 8];
        let mut total = 0u32;
        for id in 0..50_000 {
            for p in &sys(id).planets {
                counts[p.biome().ordinal()] += 1;
                total += 1;
            }
        }
        let share = |biomes: &[Biome]| {
            f64::from(biomes.iter().map(|b| counts[b.ordinal()]).sum::<u32>()) / f64::from(total)
        };
        let cradle = share(&[Biome::Oceanic, Biome::Terran]);
        assert!(
            cradle < 0.20,
            "cradle worlds should be a minority; was {cradle}"
        );
        assert!(
            cradle > 0.03,
            "cradle worlds should still appear; was {cradle}"
        );
        assert!(counts[Biome::Oceanic.ordinal()] > 0 && counts[Biome::Terran.ordinal()] > 0);
        let inhospitable = share(&[
            Biome::Volcanic,
            Biome::Frozen,
            Biome::Toxic,
            Biome::GasGiant,
        ]);
        assert!(inhospitable > cradle * 3.0);
        let toxic = counts[Biome::Toxic.ordinal()];
        assert!(
            counts.iter().all(|&c| toxic >= c),
            "Toxic should be most common"
        );
    }

    #[test]
    fn planet_count_spread() {
        let counts: Vec<u32> = (0..20_000)
            .map(|id| sys(id).planet_count() as u32)
            .collect();
        assert!(counts.contains(&MIN_PLANETS));
        assert!(counts.contains(&MAX_PLANETS));
    }

    #[test]
    fn planet_constructor_enforces_orbital_only() {
        let y = Biome::GasGiant.favoured_yields();
        assert!(Planet::new(0, Biome::GasGiant, PlanetSize::Huge, 0, 8, y).is_ok());
        assert_eq!(
            Planet::new(0, Biome::GasGiant, PlanetSize::Huge, 1, 8, y),
            Err(InvalidPlanet::GroundSlotsOnOrbitalOnlyBiome {
                biome: Biome::GasGiant,
                ground_slots: 1
            })
        );
    }

    #[test]
    fn yield_vectors_behave() {
        let v = Biome::Volcanic.favoured_yields();
        assert_eq!(v.get(Resource::Minerals), 3);
        assert_eq!(v.get(Resource::Energy), 2);
        assert_eq!(v.get(Resource::Food), 0);
        assert_eq!(v.total(), 5);
        assert_eq!(
            v.iter().collect::<Vec<_>>(),
            vec![(Resource::Energy, 2), (Resource::Minerals, 3)]
        );
        assert_eq!(ResourceYield::none().iter().count(), 0);
        assert_eq!(Biome::Terran.favoured_yields().total(), 8);
    }

    #[test]
    fn wire_spellings_match_the_java_enum_names() {
        assert_eq!(json(&Biome::GasGiant), "\"GAS_GIANT\"");
        assert_eq!(json(&Biome::Oceanic), "\"OCEANIC\"");
        assert_eq!(json(&Resource::Minerals), "\"MINERALS\"");
        assert_eq!(json(&PlanetSize::Huge), "\"HUGE\"");
        assert_eq!(json(&SpectralClass::K), "\"K\"");
        for b in Biome::ALL {
            assert_eq!(json(&b), format!("\"{}\"", b.name()));
        }
        for r in Resource::ALL {
            assert_eq!(json(&r), format!("\"{}\"", r.name()));
        }
        for s in PlanetSize::ALL {
            assert_eq!(json(&s), format!("\"{}\"", s.name()));
        }
        assert_eq!(
            json(&Biome::Volcanic.favoured_yields()),
            r#"{"ENERGY":2,"MINERALS":3}"#
        );
        let planet = Planet::new(
            2,
            Biome::Arid,
            PlanetSize::Medium,
            3,
            0,
            Biome::Arid.favoured_yields(),
        )
        .expect("valid planet");
        assert_eq!(
            json(&planet),
            r#"{"orbitIndex":2,"biome":"ARID","size":"MEDIUM","groundSlots":3,"orbitalSlots":0,"baseYields":{"MINERALS":3}}"#
        );
    }
}
