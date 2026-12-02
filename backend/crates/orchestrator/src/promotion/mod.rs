//! Promotion and demotion: the bridge between a procedural star and an active,
//! simulated system.
//!
//! The galaxy holds billions of stars that exist only as a function of the seed.
//! The simulation touches a small set of *active* systems stored in
//! [`GameState`]. Promotion materialises one star's roster into an
//! [`ActiveSystem`]; demotion drops the row and the star is scenery again.
//!
//! Every function here takes an explicit [`SystemId`]; nothing enumerates the
//! catalog. Promotion invents no data — the roster comes from
//! [`stellar_galaxy::system::generate`] — so the same `(seed, id)` always yields
//! the same system, and promote → demote → promote round-trips exactly.

use stellar_engine::state::{
    ActiveSystem, Biome, Coords, FactionId, GameState, Planet, PlanetId, SystemId,
};
use stellar_galaxy::{GameSeed, StarId};

/// A [`SystemId`] is not the address of a procedural star.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    /// The id does not start with [`SystemAddress::PREFIX`].
    #[error("SystemId '{0}' is not a galaxy-derived id (missing prefix 'sys-')")]
    MissingPrefix(SystemId),
    /// The part after the prefix is not an unsigned 64-bit decimal.
    #[error("SystemId '{0}' has a non-numeric star-id body")]
    NotAStarId(SystemId),
}

/// The lossless mapping between a star's 64-bit id and the [`SystemId`] its
/// active system is keyed by: `"sys-"` followed by the id as unsigned decimal.
#[derive(Debug, Clone, Copy)]
pub struct SystemAddress;

impl SystemAddress {
    /// Prefix marking a galaxy-derived system id.
    pub const PREFIX: &'static str = "sys-";

    /// The system id of star `star`.
    #[must_use]
    pub fn to_system_id(star: StarId) -> SystemId {
        SystemId::new(format!("{}{}", Self::PREFIX, star.to_unsigned_string()))
    }

    /// The star a system id addresses — the exact inverse of
    /// [`to_system_id`](Self::to_system_id).
    ///
    /// # Errors
    /// [`AddressError`] if `id` was not produced by `to_system_id`.
    pub fn to_star_id(id: &SystemId) -> Result<StarId, AddressError> {
        let body = id
            .as_str()
            .strip_prefix(Self::PREFIX)
            .ok_or_else(|| AddressError::MissingPrefix(id.clone()))?;
        // Unsigned decimal digits only (an optional leading '+' is accepted, as
        // by the reference parser).
        let digits = body.strip_prefix('+').unwrap_or(body);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AddressError::NotAStarId(id.clone()));
        }
        StarId::from_unsigned_str(digits).ok_or_else(|| AddressError::NotAStarId(id.clone()))
    }
}

/// Materialises and removes active systems. Stateless and pure.
#[derive(Debug, Clone, Copy, Default)]
pub struct PromotionService;

impl PromotionService {
    /// Loyalty of a freely founded (not captured) system: full.
    pub const FOUNDING_LOYALTY: f64 = 1.0;

    /// The service.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// The active system for star `id`, owned by `owner`, built purely from the
    /// seed: one planet per procedural planet (same biome, total slot count, id
    /// `"{system}-p{orbit}"`), no buildings, zero population, full loyalty.
    ///
    /// # Errors
    /// [`AddressError`] if `id` does not address a star.
    pub fn promote(
        &self,
        game_seed: i64,
        id: &SystemId,
        owner: &FactionId,
    ) -> Result<ActiveSystem, AddressError> {
        let star = SystemAddress::to_star_id(id)?;
        let source = stellar_galaxy::system::generate(GameSeed::new(game_seed), star);
        let planets = source
            .planets
            .iter()
            .map(|p| {
                Planet::new(
                    PlanetId::new(format!("{id}-p{}", p.orbit_index())),
                    engine_biome(p.biome()),
                    // Slot counts are single digits; saturate rather than wrap.
                    i32::try_from(p.total_slots()).unwrap_or(i32::MAX),
                    0,
                    Vec::new(),
                )
            })
            .collect();
        let bits = star.to_bits();
        Ok(ActiveSystem {
            id: id.clone(),
            name: format!("System {}", star.to_unsigned_string()),
            // High / low 32 bits: a stable integer address for the engine.
            coords: Coords::new(i64::from((bits >> 32) as u32), i64::from(bits as u32)),
            owner: Some(owner.clone()),
            planets,
            population: 0,
            loyalty: Self::FOUNDING_LOYALTY,
        })
    }

    /// `state` with star `id` promoted (seeded by the state's own game seed) and
    /// owned by `owner`. Replaces an existing row with the same id.
    ///
    /// # Errors
    /// [`AddressError`] if `id` does not address a star.
    pub fn promote_into(
        &self,
        state: GameState,
        id: &SystemId,
        owner: &FactionId,
    ) -> Result<GameState, AddressError> {
        let system = self.promote(state.game_seed, id, owner)?;
        Ok(state.with_system(system))
    }

    /// `state` without the active row for `id` (a no-op if absent). The star
    /// stays fully regenerable from the seed.
    #[must_use]
    pub fn demote(&self, state: GameState, id: &SystemId) -> GameState {
        state.without_system(id)
    }
}

/// The engine biome of a galaxy biome. Exhaustive: the two enums are kept in
/// lock-step and a new biome on either side fails to compile here.
const fn engine_biome(biome: stellar_galaxy::Biome) -> Biome {
    use stellar_galaxy::Biome as G;
    match biome {
        G::Oceanic => Biome::Oceanic,
        G::Terran => Biome::Terran,
        G::Arid => Biome::Arid,
        G::Desert => Biome::Desert,
        G::Volcanic => Biome::Volcanic,
        G::Frozen => Biome::Frozen,
        G::Toxic => Biome::Toxic,
        G::GasGiant => Biome::GasGiant,
    }
}
