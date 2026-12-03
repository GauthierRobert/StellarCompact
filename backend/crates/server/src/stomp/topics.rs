//! STOMP destination vocabulary (`docs/specs/websocket-protocol.md`) — the single place
//! destinations are built and parsed, shared by publishers and the subscription gate.

/// Broker prefix for public spectate topics.
pub const TOPIC_PREFIX: &str = "/topic";
/// Broker prefix for point-to-point queues.
pub const QUEUE_PREFIX: &str = "/queue";
/// Prefix for client → server application messages.
pub const APP_PREFIX: &str = "/app";
/// Prefix that makes a destination per-user.
pub const USER_PREFIX: &str = "/user";

/// Upper bound on any id segment accepted from a client.
pub const MAX_ID_LEN: usize = 64;

/// `/topic/games/{gameId}/ticks`
#[must_use]
pub fn ticks(game_id: &str) -> String {
    format!("{TOPIC_PREFIX}/games/{game_id}/ticks")
}

/// `/topic/games/{gameId}/events`
#[must_use]
pub fn events(game_id: &str) -> String {
    format!("{TOPIC_PREFIX}/games/{game_id}/events")
}

/// `/topic/games/{gameId}/overlay`
#[must_use]
pub fn overlay(game_id: &str) -> String {
    format!("{TOPIC_PREFIX}/games/{game_id}/overlay")
}

/// The user-relative destination a view is *published* to
/// (`Hub::publish_to_user(owner, &faction_view_user_destination(id), …)`):
/// `/queue/faction/{factionId}/view`.
#[must_use]
pub fn faction_view_user_destination(faction_id: &str) -> String {
    format!("{QUEUE_PREFIX}/faction/{faction_id}/view")
}

/// The destination the owning client *subscribes* to: `/user/queue/faction/{factionId}/view`.
#[must_use]
pub fn faction_view_subscription(faction_id: &str) -> String {
    format!("{USER_PREFIX}{QUEUE_PREFIX}/faction/{faction_id}/view")
}

/// `/app/games/{gameId}/spectate`
#[must_use]
pub fn spectate_destination(game_id: &str) -> String {
    format!("{APP_PREFIX}/games/{game_id}/spectate")
}

/// Whether `id` is acceptable as a game/faction id segment coming from a client:
/// 1–64 characters of `[A-Za-z0-9_.-]`.
#[must_use]
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// The public stream kinds of a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameTopicKind {
    /// Tick heartbeats.
    Ticks,
    /// Public events.
    Events,
    /// Overlay delta pointers.
    Overlay,
}

/// A destination recognised by the default subscription policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination<'a> {
    /// `/topic/games/{gameId}/{ticks|events|overlay}`
    GameTopic {
        /// The game.
        game_id: &'a str,
        /// Which stream.
        kind: GameTopicKind,
    },
    /// `/user/queue/faction/{factionId}/view`
    FactionView {
        /// The faction whose private view this is.
        faction_id: &'a str,
    },
    /// `/app/games/{gameId}/spectate`
    Spectate {
        /// The game.
        game_id: &'a str,
    },
}

/// Parses a destination. Anything not exactly one of the known shapes — including the
/// "resolved" `/queue/faction/{id}/view` form, extra segments, or malformed ids — is `None`
/// (and therefore denied by the default policy).
#[must_use]
pub fn parse(destination: &str) -> Option<Destination<'_>> {
    if let Some(rest) = destination.strip_prefix("/topic/games/") {
        let (game_id, kind) = rest.split_once('/')?;
        let kind = match kind {
            "ticks" => GameTopicKind::Ticks,
            "events" => GameTopicKind::Events,
            "overlay" => GameTopicKind::Overlay,
            _ => return None,
        };
        return is_valid_id(game_id).then_some(Destination::GameTopic { game_id, kind });
    }
    if let Some(rest) = destination.strip_prefix("/user/queue/faction/") {
        let faction_id = rest.strip_suffix("/view")?;
        return is_valid_id(faction_id).then_some(Destination::FactionView { faction_id });
    }
    if let Some(rest) = destination.strip_prefix("/app/games/") {
        let game_id = rest.strip_suffix("/spectate")?;
        return is_valid_id(game_id).then_some(Destination::Spectate { game_id });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builders_match_the_spec() {
        assert_eq!(ticks("g1"), "/topic/games/g1/ticks");
        assert_eq!(events("g1"), "/topic/games/g1/events");
        assert_eq!(overlay("g1"), "/topic/games/g1/overlay");
        assert_eq!(
            faction_view_user_destination("f1"),
            "/queue/faction/f1/view"
        );
        assert_eq!(
            faction_view_subscription("f1"),
            "/user/queue/faction/f1/view"
        );
        assert_eq!(spectate_destination("g1"), "/app/games/g1/spectate");
    }

    #[test]
    fn parse_round_trips_builders() {
        assert_eq!(
            parse(&ticks("g1")),
            Some(Destination::GameTopic {
                game_id: "g1",
                kind: GameTopicKind::Ticks
            })
        );
        assert_eq!(
            parse(&events("g1")),
            Some(Destination::GameTopic {
                game_id: "g1",
                kind: GameTopicKind::Events
            })
        );
        assert_eq!(
            parse(&overlay("g1")),
            Some(Destination::GameTopic {
                game_id: "g1",
                kind: GameTopicKind::Overlay
            })
        );
        assert_eq!(
            parse(&faction_view_subscription("faction-1")),
            Some(Destination::FactionView {
                faction_id: "faction-1"
            })
        );
        assert_eq!(
            parse(&spectate_destination("g1")),
            Some(Destination::Spectate { game_id: "g1" })
        );
    }

    #[test]
    fn everything_else_is_unknown() {
        for d in [
            "",
            "/",
            "/topic",
            "/topic/games/g1",
            "/topic/games/g1/secrets",
            "/topic/games/g1/ticks/extra",
            "/topic/games//ticks",
            "/topic/games/a b/ticks",
            "/topic/other",
            "/queue/faction/f1/view",
            "/user/queue/faction/f1",
            "/user/queue/faction//view",
            "/user/queue/faction/f1/x/view",
            "/user/queue/other",
            "/user/topic/games/g1/ticks",
            "/app/games/g1/other",
            "topic/games/g1/ticks",
            "/topic/games/*/ticks",
        ] {
            assert_eq!(parse(d), None, "{d:?}");
        }
        assert_eq!(parse(&ticks(&"x".repeat(65))), None);
    }
}
