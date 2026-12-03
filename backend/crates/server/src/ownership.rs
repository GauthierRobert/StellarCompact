//! Who owns which faction seat — the server-held source of truth for owner-only delivery.
//!
//! Keyed by `(gameId, factionId)` so faction-1 in game A is unrelated to faction-1 in game B.
//! A seat nobody owns (a bot) has no entry and therefore no private view is ever published
//! or subscribable for it.

use std::{collections::BTreeMap, fmt, sync::RwLock};

/// The read-only lookup the STOMP subscription gate depends on.
pub trait OwnershipLookup: Send + Sync + fmt::Debug {
    /// The principal owning `faction_id` in `game_id`, if any.
    fn owner_of(&self, game_id: &str, faction_id: &str) -> Option<String>;
}

/// One seat owned by a principal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OwnedFaction {
    /// The game.
    pub game_id: String,
    /// The faction within that game.
    pub faction_id: String,
}

/// `bind` was called with a blank principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("principal name must be non-blank")]
pub struct BlankPrincipal;

/// The mutable registry (bindings are made by the faction-config flow).
pub trait OwnershipRegistry: OwnershipLookup {
    /// Binds (or re-binds) the owner of a seat.
    ///
    /// # Errors
    /// [`BlankPrincipal`] when `principal` is empty/whitespace.
    fn bind(&self, principal: &str, game_id: &str, faction_id: &str) -> Result<(), BlankPrincipal>;

    /// Removes the owner of one seat, returning the previous owner.
    fn unbind(&self, game_id: &str, faction_id: &str) -> Option<String>;

    /// Removes every binding of a game (match deleted/finished).
    fn clear_game(&self, game_id: &str);

    /// Whether `principal` is the registered owner of the seat. Default deny.
    fn owns(&self, principal: &str, game_id: &str, faction_id: &str) -> bool {
        !principal.is_empty() && self.owner_of(game_id, faction_id).as_deref() == Some(principal)
    }

    /// Reverse lookup: every seat `principal` owns, sorted by `(game_id, faction_id)` for
    /// stable output. Unknown or blank principal ⇒ empty.
    fn factions_owned_by(&self, principal: &str) -> Vec<OwnedFaction>;
}

/// Process-local registry. The number of entries is bounded by the number of seats of live
/// matches.
#[derive(Debug, Default)]
pub struct InMemoryOwnershipRegistry {
    owners: RwLock<BTreeMap<(String, String), String>>,
}

impl InMemoryOwnershipRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<(String, String), String>> {
        self.owners.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<(String, String), String>> {
        self.owners.write().unwrap_or_else(|e| e.into_inner())
    }
}

impl OwnershipLookup for InMemoryOwnershipRegistry {
    fn owner_of(&self, game_id: &str, faction_id: &str) -> Option<String> {
        self.read()
            .get(&(game_id.to_owned(), faction_id.to_owned()))
            .cloned()
    }
}

impl OwnershipRegistry for InMemoryOwnershipRegistry {
    fn bind(&self, principal: &str, game_id: &str, faction_id: &str) -> Result<(), BlankPrincipal> {
        if principal.trim().is_empty() {
            return Err(BlankPrincipal);
        }
        self.write().insert(
            (game_id.to_owned(), faction_id.to_owned()),
            principal.to_owned(),
        );
        Ok(())
    }

    fn unbind(&self, game_id: &str, faction_id: &str) -> Option<String> {
        self.write()
            .remove(&(game_id.to_owned(), faction_id.to_owned()))
    }

    fn clear_game(&self, game_id: &str) {
        self.write().retain(|(game, _), _| game != game_id);
    }

    fn factions_owned_by(&self, principal: &str) -> Vec<OwnedFaction> {
        if principal.trim().is_empty() {
            return Vec::new();
        }
        // BTreeMap iteration is already ordered by (game_id, faction_id).
        self.read()
            .iter()
            .filter(|(_, owner)| owner.as_str() == principal)
            .map(|((game_id, faction_id), _)| OwnedFaction {
                game_id: game_id.clone(),
                faction_id: faction_id.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_and_lookup() {
        let r = InMemoryOwnershipRegistry::new();
        r.bind("alice", "game-A", "faction-1").unwrap();
        assert_eq!(r.owner_of("game-A", "faction-1").as_deref(), Some("alice"));
        assert!(r.owns("alice", "game-A", "faction-1"));
        assert!(!r.owns("bob", "game-A", "faction-1"));
        assert!(
            !r.owns("alice", "game-B", "faction-1"),
            "ownership is per game"
        );
        assert!(
            !r.owns("alice", "game-A", "faction-2"),
            "unbound seat: default deny"
        );
        assert!(!r.owns("", "game-A", "faction-1"));
        assert_eq!(r.owner_of("game-A", "faction-9"), None);
    }

    #[test]
    fn blank_principal_is_refused() {
        let r = InMemoryOwnershipRegistry::new();
        assert_eq!(r.bind("", "g", "f"), Err(BlankPrincipal));
        assert_eq!(r.bind("   ", "g", "f"), Err(BlankPrincipal));
        assert_eq!(r.owner_of("g", "f"), None);
    }

    #[test]
    fn rebind_replaces_owner() {
        let r = InMemoryOwnershipRegistry::new();
        r.bind("alice", "g", "f").unwrap();
        r.bind("bob", "g", "f").unwrap();
        assert!(r.owns("bob", "g", "f"));
        assert!(!r.owns("alice", "g", "f"));
        assert_eq!(r.unbind("g", "f").as_deref(), Some("bob"));
        assert_eq!(r.owner_of("g", "f"), None);
    }

    #[test]
    fn clear_game_only_touches_that_game() {
        let r = InMemoryOwnershipRegistry::new();
        r.bind("alice", "game-A", "faction-1").unwrap();
        r.bind("alice", "game-B", "faction-1").unwrap();
        r.clear_game("game-A");
        assert!(!r.owns("alice", "game-A", "faction-1"));
        assert!(r.owns("alice", "game-B", "faction-1"));
    }

    #[test]
    fn reverse_lookup_is_sorted_and_scoped() {
        let r = InMemoryOwnershipRegistry::new();
        r.bind("alice", "game-B", "faction-2").unwrap();
        r.bind("alice", "game-A", "faction-3").unwrap();
        r.bind("alice", "game-A", "faction-1").unwrap();
        r.bind("bob", "game-A", "faction-2").unwrap();
        let seats: Vec<(String, String)> = r
            .factions_owned_by("alice")
            .into_iter()
            .map(|o| (o.game_id, o.faction_id))
            .collect();
        assert_eq!(
            seats,
            [
                ("game-A".to_owned(), "faction-1".to_owned()),
                ("game-A".to_owned(), "faction-3".to_owned()),
                ("game-B".to_owned(), "faction-2".to_owned()),
            ]
        );
        assert!(r.factions_owned_by("carol").is_empty());
        assert!(r.factions_owned_by("").is_empty());
    }
}
