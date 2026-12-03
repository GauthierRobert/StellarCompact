//! The authorization and application-message seams of the STOMP endpoint.

use std::{fmt, sync::Arc};

use async_trait::async_trait;
use bytes::Bytes;

use super::topics::{self, Destination};
use crate::ownership::OwnershipLookup;

/// What the server knows about a live session. Everything here was pinned at the HTTP
/// handshake and is immutable for the life of the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// Hub-assigned id, unique for the process lifetime.
    pub id: u64,
    /// The **verified** principal (JWT `sub`), or `None` for an anonymous spectator.
    pub principal: Option<String>,
    /// The game the session was opened for (`?gameId=`), if any.
    pub game_id: Option<String>,
}

/// The outcome of a subscription check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Create the subscription.
    Allow,
    /// Drop the SUBSCRIBE. The reason is logged server-side only.
    Deny(&'static str),
}

/// Called for **every** SUBSCRIBE before any route is created. Implementations must default
/// to [`Decision::Deny`] for anything they do not explicitly recognise.
#[async_trait]
pub trait SubscriptionAuthorizer: Send + Sync + fmt::Debug {
    /// May `session` subscribe to `destination`?
    async fn authorize(&self, session: &SessionInfo, destination: &str) -> Decision;
}

/// The default policy (`docs/specs/websocket-protocol.md` — "Security"):
///
/// | destination | rule |
/// |---|---|
/// | `/topic/games/{gameId}/{ticks,events,overlay}` | anyone (public common knowledge) |
/// | `/user/queue/faction/{factionId}/view` | only the verified principal that owns `(session.gameId, factionId)` |
/// | anything else | **deny** |
#[derive(Debug, Clone)]
pub struct DefaultSubscriptionPolicy {
    ownership: Arc<dyn OwnershipLookup>,
}

impl DefaultSubscriptionPolicy {
    /// A policy backed by `ownership`.
    #[must_use]
    pub fn new(ownership: Arc<dyn OwnershipLookup>) -> Self {
        Self { ownership }
    }

    /// The synchronous decision (the trait method only wraps it).
    #[must_use]
    pub fn decide(&self, session: &SessionInfo, destination: &str) -> Decision {
        match topics::parse(destination) {
            Some(Destination::GameTopic { .. }) => Decision::Allow,
            Some(Destination::FactionView { faction_id }) => {
                let Some(principal) = session.principal.as_deref().filter(|p| !p.is_empty()) else {
                    return Decision::Deny("owner view requires an authenticated session");
                };
                let Some(game_id) = session.game_id.as_deref() else {
                    return Decision::Deny("owner view requires a session bound to a game");
                };
                match self.ownership.owner_of(game_id, faction_id) {
                    Some(owner) if owner == principal => Decision::Allow,
                    Some(_) => Decision::Deny("principal does not own this faction"),
                    None => Decision::Deny("faction has no registered owner in this game"),
                }
            }
            Some(Destination::Spectate { .. }) | None => {
                Decision::Deny("destination is not subscribable")
            }
        }
    }
}

#[async_trait]
impl SubscriptionAuthorizer for DefaultSubscriptionPolicy {
    async fn authorize(&self, session: &SessionInfo, destination: &str) -> Decision {
        self.decide(session, destination)
    }
}

/// A client `SEND` the application refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AppMessageError(pub String);

/// Handles client → server `SEND /app/...` frames (e.g. `/app/games/{gameId}/spectate` with a
/// JSON bbox body). Called inline on the session task: implementations must be quick and must
/// treat `body` as untrusted input.
#[async_trait]
pub trait AppMessageHandler: Send + Sync + fmt::Debug {
    /// Handles one message. `destination` always starts with `/app/`.
    ///
    /// # Errors
    /// An [`AppMessageError`] rejects the message: it is dropped, and the client is told only
    /// if it asked for a receipt.
    async fn handle(
        &self,
        session: &SessionInfo,
        destination: &str,
        body: Bytes,
    ) -> Result<(), AppMessageError>;

    /// The session ended (for any reason); drop per-session state keyed by `session.id`.
    fn on_disconnect(&self, _session: &SessionInfo) {}
}

/// Accepts and ignores every application message.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopAppMessageHandler;

#[async_trait]
impl AppMessageHandler for NoopAppMessageHandler {
    async fn handle(
        &self,
        _session: &SessionInfo,
        _destination: &str,
        _body: Bytes,
    ) -> Result<(), AppMessageError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    //! Port of `OwnerViewAuthorizationInterceptorTest` (plus the default-deny cases the Rust
    //! policy adds).

    use super::*;
    use crate::ownership::{InMemoryOwnershipRegistry, OwnershipRegistry};

    const GAME: &str = "game-A";

    fn policy() -> (Arc<InMemoryOwnershipRegistry>, DefaultSubscriptionPolicy) {
        let registry = Arc::new(InMemoryOwnershipRegistry::new());
        let policy = DefaultSubscriptionPolicy::new(registry.clone());
        (registry, policy)
    }

    fn session(principal: Option<&str>, game_id: Option<&str>) -> SessionInfo {
        SessionInfo {
            id: 1,
            principal: principal.map(str::to_owned),
            game_id: game_id.map(str::to_owned),
        }
    }

    fn denied(decision: &Decision) -> bool {
        matches!(decision, Decision::Deny(_))
    }

    #[test]
    fn owner_may_subscribe_to_own_view() {
        let (registry, policy) = policy();
        registry.bind("alice", GAME, "faction-1").unwrap();
        assert_eq!(
            policy.decide(
                &session(Some("alice"), Some(GAME)),
                "/user/queue/faction/faction-1/view"
            ),
            Decision::Allow
        );
    }

    #[test]
    fn non_owner_is_denied_another_faction_view() {
        let (registry, policy) = policy();
        registry.bind("alice", GAME, "faction-1").unwrap();
        registry.bind("bob", GAME, "faction-2").unwrap();
        assert!(denied(&policy.decide(
            &session(Some("bob"), Some(GAME)),
            "/user/queue/faction/faction-1/view"
        )));
    }

    #[test]
    fn unauthenticated_principal_is_denied() {
        let (registry, policy) = policy();
        registry.bind("alice", GAME, "faction-1").unwrap();
        assert!(denied(&policy.decide(
            &session(None, Some(GAME)),
            "/user/queue/faction/faction-1/view"
        )));
        assert!(denied(&policy.decide(
            &session(Some(""), Some(GAME)),
            "/user/queue/faction/faction-1/view"
        )));
    }

    #[test]
    fn cross_game_ownership_does_not_leak() {
        let (registry, policy) = policy();
        registry.bind("alice", GAME, "faction-1").unwrap();
        assert!(denied(&policy.decide(
            &session(Some("alice"), Some("game-B")),
            "/user/queue/faction/faction-1/view"
        )));
        assert!(denied(&policy.decide(
            &session(Some("alice"), None),
            "/user/queue/faction/faction-1/view"
        )));
    }

    #[test]
    fn unbound_faction_is_denied() {
        let (_registry, policy) = policy();
        assert!(denied(&policy.decide(
            &session(Some("alice"), Some(GAME)),
            "/user/queue/faction/faction-9/view"
        )));
    }

    #[test]
    fn public_topic_subscription_is_always_admitted() {
        let (_registry, policy) = policy();
        for kind in ["ticks", "events", "overlay"] {
            let destination = format!("/topic/games/{GAME}/{kind}");
            assert_eq!(
                policy.decide(&session(None, Some(GAME)), &destination),
                Decision::Allow
            );
            assert_eq!(
                policy.decide(&session(None, None), &destination),
                Decision::Allow
            );
        }
    }

    #[test]
    fn resolved_user_queue_form_is_also_gated() {
        let (registry, policy) = policy();
        registry.bind("alice", GAME, "faction-1").unwrap();
        // The Java interceptor gated this form; here it is not a subscribable destination at
        // all — for the attacker *and* for the owner.
        assert!(denied(&policy.decide(
            &session(Some("bob"), Some(GAME)),
            "/queue/faction/faction-1/view"
        )));
        assert!(denied(&policy.decide(
            &session(Some("alice"), Some(GAME)),
            "/queue/faction/faction-1/view"
        )));
    }

    #[test]
    fn everything_unrecognised_is_denied() {
        let (registry, policy) = policy();
        registry.bind("alice", GAME, "faction-1").unwrap();
        let alice = session(Some("alice"), Some(GAME));
        for destination in [
            "",
            "/topic/games/game-A/secrets",
            "/topic/admin",
            "/user/queue/other",
            "/user/queue/faction/faction-1/view/extra",
            "/app/games/game-A/spectate",
            "/queue/anything",
            "/topic/games/game-A/ticks/../../x",
        ] {
            assert!(
                denied(&policy.decide(&alice, destination)),
                "{destination:?}"
            );
        }
    }
}
