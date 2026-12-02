//! The seam between procedural scenery and live, persisted systems.

use std::fmt;

use stellar_galaxy::{GameSeed, StarId};

/// Answers "has this procedural star been promoted to a live system, and which one?".
///
/// The match service supplies the real index once promotion is wired; until then
/// [`NoActiveSystems`] reports every star as scenery.
///
/// # This never feeds a tile body
///
/// Promotion changes during a match, while a tile is cached as `immutable` for a year, keyed
/// by `(gameSeed, level, x, y, schemaVersion)`. A pointer baked into that body would be stale
/// in every browser and CDN the moment a star is promoted. (The retired Java service did
/// bake `activeSystemId` into its cached tiles; it only went unnoticed because nothing was
/// ever promoted there.) So tiles carry the star id (`localId`) and nothing else; the dynamic
/// overlay layer — `no-store`, keyed by system id — carries the star id of each active
/// system, and the client joins the two. This index is for those dynamic, uncached readers.
pub trait ActiveSystemIndex: fmt::Debug + Send + Sync {
    /// The live system id of `star` in the galaxy of `seed`, or `None` for pure scenery.
    fn active_system_id(&self, seed: GameSeed, star: StarId) -> Option<i64>;
}

/// The default index: nothing has been promoted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoActiveSystems;

impl ActiveSystemIndex for NoActiveSystems {
    fn active_system_id(&self, _seed: GameSeed, _star: StarId) -> Option<i64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_index_reports_scenery() {
        assert_eq!(
            NoActiveSystems.active_system_id(GameSeed::new(42), StarId::new(7)),
            None
        );
    }
}
