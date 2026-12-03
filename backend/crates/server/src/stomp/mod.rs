//! STOMP 1.2 (subset) over WebSocket at `GET /ws` — the live tick stream
//! (`docs/specs/websocket-protocol.md`). Compatible with `@stomp/stompjs` v7.
//!
//! * [`frame`] — the codec;
//! * [`hub`] — the in-process broker ([`Hub::publish`], [`Hub::publish_to_user`]);
//! * [`authz`](SubscriptionAuthorizer) — the default-deny subscription gate and the
//!   client→server message seam;
//! * [`topics`] — destination builders/parsers;
//! * `session` — the per-connection task.
//!
//! ## Identity
//!
//! Identity is pinned **at the HTTP handshake** and never changes afterwards:
//!
//! ```text
//! GET /ws?access_token=<jwt>&gameId=<id>
//! ```
//!
//! * `access_token` (or an `Authorization: Bearer` header, for non-browser clients), when
//!   present, MUST verify — otherwise the upgrade is refused with 401. Its `sub` becomes the
//!   session principal.
//! * without a token the session is an anonymous spectator;
//! * a `principal=` query parameter is **ignored** (the former unauthenticated stand-in);
//! * `gameId` scopes owner-view authorization to one game.

mod authz;
pub mod frame;
pub mod hub;
mod session;
pub mod topics;

use axum::{
    extract::{State, WebSocketUpgrade, ws::rejection::WebSocketUpgradeRejection},
    response::Response,
};
use http::HeaderMap;
use serde::Deserialize;
use tracing::Instrument;

pub use authz::{
    AppMessageError, AppMessageHandler, Decision, DefaultSubscriptionPolicy, NoopAppMessageHandler,
    SessionInfo, SubscriptionAuthorizer,
};
pub use hub::{
    Delivery, Hub, HubConfig, HubFull, HubSession, HubStats, KickReason, PublishOutcome,
    SubscribeError,
};

use crate::{app::AppState, auth::bearer_token, error::ApiError, extract::ApiQuery};

/// WebSocket subprotocols accepted, in server preference order.
pub const SUBPROTOCOLS: [&str; 3] = ["v12.stomp", "v11.stomp", "v10.stomp"];

/// Handshake query string. Unknown parameters (notably `principal`) are ignored on purpose.
#[derive(Deserialize)]
pub(crate) struct HandshakeQuery {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default, rename = "gameId")]
    game_id: Option<String>,
}

/// `GET /ws` — verifies identity, then upgrades to a STOMP session.
pub(crate) async fn upgrade(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<HandshakeQuery>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    // 1. Identity. A presented token that does not verify is fatal — never a silent downgrade
    //    to "anonymous", and never a fallback to an unverified name.
    let query_token = query
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let token = match query_token {
        Some(token) => Some(token),
        None => bearer_token(&headers)?,
    };
    let principal = match token {
        Some(token) => match state.jwt.verify(token) {
            Ok(claims) => Some(claims.sub),
            Err(error) => {
                metrics::counter!("stomp_handshakes_rejected_total", "reason" => "bad_token")
                    .increment(1);
                tracing::warn!(%error, "rejecting live-stream handshake: token did not verify");
                return Err(crate::auth::unauthorized_for(error));
            }
        },
        None => None,
    };

    // 2. Game scope.
    let game_id = query.game_id.filter(|g| !g.is_empty());
    if let Some(game_id) = &game_id
        && !topics::is_valid_id(game_id)
    {
        return Err(ApiError::bad_request(
            "gameId must be 1-64 characters of [A-Za-z0-9_.-]",
        ));
    }

    // 3. Transport.
    let ws = ws.map_err(|_| ApiError::bad_request("this endpoint requires a WebSocket upgrade"))?;
    if state.shutdown.is_cancelled() {
        return Err(ApiError::unavailable("the server is shutting down"));
    }
    let registration = state
        .hub
        .register_scoped(principal.as_deref(), game_id.as_deref())
        .map_err(|_| {
            metrics::counter!("stomp_handshakes_rejected_total", "reason" => "capacity")
                .increment(1);
            ApiError::unavailable("the live stream is at capacity; retry shortly")
        })?;

    let info = SessionInfo {
        id: registration.id(),
        principal,
        game_id,
    };
    let span = tracing::info_span!(
        "stomp_session",
        session = info.id,
        principal = info.principal.as_deref().unwrap_or(""),
        game_id = info.game_id.as_deref().unwrap_or(""),
    );
    let settings = state.settings.stomp.clone();
    let max = settings.max_frame_bytes;
    let deps = session::SessionDeps {
        settings,
        authorizer: state.authorizer.clone(),
        app_messages: state.app_messages.clone(),
        shutdown: state.shutdown.clone(),
    };
    let tracker = state.sessions.clone();
    Ok(ws
        .protocols(SUBPROTOCOLS)
        .max_message_size(max)
        .max_frame_size(max)
        .on_upgrade(move |socket| {
            tracker.track_future(session::run(socket, registration, info, deps).instrument(span))
        }))
}
