//! The match service behind the foundation's STOMP and tile seams: the SUBSCRIBE gate, the
//! `SEND /app/games/{id}/spectate` handler and the active-system index.

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use serde::Deserialize;
use stellar_galaxy::{GameSeed, StarId};

use super::service::{MatchService, parse_game_id};
use crate::{
    stomp::{
        AppMessageError, AppMessageHandler, Decision, DefaultSubscriptionPolicy, SessionInfo,
        SubscriptionAuthorizer,
        topics::{self, Destination},
    },
    tiles::ActiveSystemIndex,
};

/// Largest spectate body accepted.
const MAX_SPECTATE_BODY: usize = 512;

/// The SUBSCRIBE gate of a server with a match store.
///
/// The decision itself is the foundation's [`DefaultSubscriptionPolicy`] (default deny, owner
/// only). This wrapper only makes sure the ownership index it reads is hydrated: seat owners
/// of a match that is stored but not in memory (after a restart or an idle eviction) are
/// loaded before an owner-view subscription is decided.
#[derive(Debug, Clone)]
pub struct MatchSubscriptionAuthorizer {
    matches: MatchService,
    policy: DefaultSubscriptionPolicy,
}

impl MatchSubscriptionAuthorizer {
    /// A gate over `policy`, hydrating from `matches`.
    #[must_use]
    pub fn new(matches: MatchService, policy: DefaultSubscriptionPolicy) -> Self {
        Self { matches, policy }
    }
}

#[async_trait]
impl SubscriptionAuthorizer for MatchSubscriptionAuthorizer {
    async fn authorize(&self, session: &SessionInfo, destination: &str) -> Decision {
        if let Some(Destination::FactionView { .. }) = topics::parse(destination)
            && session.principal.is_some()
            && let Some(game_id) = session.game_id.as_deref()
            && let Ok(id) = parse_game_id(game_id)
        {
            // Loading hydrates the ownership index; a failure simply leaves the default deny.
            let _ = self.matches.entry(id).await;
        }
        self.policy.decide(session, destination)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpectateBody {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

/// Validates `SEND /app/games/{gameId}/spectate` `{minX,minY,maxX,maxY}`.
///
/// The bbox is advisory: overlay pointers on `/topic/games/{id}/overlay` are a few bytes per
/// tick and the client fetches the delta with its own bbox, so nothing is kept per session.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpectateHandler;

#[async_trait]
impl AppMessageHandler for SpectateHandler {
    async fn handle(
        &self,
        _session: &SessionInfo,
        destination: &str,
        body: Bytes,
    ) -> Result<(), AppMessageError> {
        let Some(Destination::Spectate { game_id }) = topics::parse(destination) else {
            return Err(AppMessageError(
                "unknown application destination".to_owned(),
            ));
        };
        if parse_game_id(game_id).is_err() {
            return Err(AppMessageError("unknown game".to_owned()));
        }
        if body.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        if body.len() > MAX_SPECTATE_BODY {
            return Err(AppMessageError("spectate body too large".to_owned()));
        }
        let bbox: SpectateBody = serde_json::from_slice(&body).map_err(|_| {
            AppMessageError("spectate body must be {minX,minY,maxX,maxY}".to_owned())
        })?;
        let finite = [bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y]
            .iter()
            .all(|v| v.is_finite());
        if !finite || bbox.min_x > bbox.max_x || bbox.min_y > bbox.max_y {
            return Err(AppMessageError(
                "spectate bbox must be finite with min <= max".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The active-system index over the matches held in memory.
#[derive(Debug, Clone)]
pub struct LiveActiveSystems(pub MatchService);

impl ActiveSystemIndex for LiveActiveSystems {
    fn active_system_id(&self, seed: GameSeed, star: StarId) -> Option<i64> {
        self.0
            .is_active_star(seed.get(), &star.to_unsigned_string())
            .then(|| star.get())
    }
}

/// The default seams of a server with a match service.
#[must_use]
pub fn active_index(matches: &MatchService) -> Arc<dyn ActiveSystemIndex> {
    Arc::new(LiveActiveSystems(matches.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SessionInfo {
        SessionInfo {
            id: 1,
            principal: None,
            game_id: None,
        }
    }

    async fn send(destination: &str, body: &'static str) -> Result<(), AppMessageError> {
        SpectateHandler
            .handle(&session(), destination, Bytes::from_static(body.as_bytes()))
            .await
    }

    #[tokio::test]
    async fn spectate_bodies_are_validated() {
        let dest = "/app/games/7f1c2a52-5d8e-4c53-9d1b-0f6c1a2b3c4d/spectate";
        assert!(
            send(dest, r#"{"minX":-1,"minY":-1,"maxX":1,"maxY":1}"#)
                .await
                .is_ok()
        );
        assert!(send(dest, "").await.is_ok());
        assert!(
            send(dest, r#"{"minX":2,"minY":-1,"maxX":1,"maxY":1}"#)
                .await
                .is_err()
        );
        assert!(send(dest, r#"{"minX":"a"}"#).await.is_err());
        assert!(send(dest, "not json").await.is_err());
        assert!(send("/app/games/not-a-uuid/spectate", "").await.is_err());
        assert!(send("/app/other", "").await.is_err());
    }
}
