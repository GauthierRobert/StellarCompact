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
//! Identity is pinned once per connection — at the HTTP handshake (an `Authorization: Bearer`
//! header, non-browser clients) or in the STOMP `CONNECT` frame (`Authorization: Bearer <jwt>`
//! or `passcode: <jwt>`, browsers) — and never changes afterwards:
//!
//! ```text
//! GET /ws?gameId=<id>
//! CONNECT
//! Authorization:Bearer <jwt>
//! ```
//!
//! * a presented token MUST verify — otherwise the upgrade is refused with 401, or the
//!   CONNECT is answered with ERROR and the socket is closed;
//! * a token in the URL (`?access_token=`) is **refused** (400): URLs end up in access logs,
//!   proxies and browser history;
//! * without a token the session is an anonymous spectator;
//! * a `principal=` query parameter is **ignored** (the former unauthenticated stand-in);
//! * `gameId` scopes owner-view authorization to one game.
//!
//! ## Admission
//!
//! A connection is counted against `stomp.max_sessions` and `stomp.max_sessions_per_ip` at
//! the upgrade, then against `stomp.max_sessions_per_principal` or the smaller anonymous pool
//! (`stomp.max_anonymous_sessions`) once it has said who it is. Every session has a read
//! deadline (`stomp.idle_timeout`) whether or not it negotiated heart-beats.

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
    AdmissionError, Delivery, Hub, HubConfig, HubFull, HubSession, HubStats, KickReason,
    PublishOutcome, SubscribeError,
};

use crate::{app::AppState, auth::bearer_token, error::ApiError, extract::ApiQuery, net::ClientIp};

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
    client: ClientIp,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    // 1. Identity. A presented token that does not verify is fatal — never a silent downgrade
    //    to "anonymous", and never a fallback to an unverified name. A token in the URL is
    //    refused outright: the browser client sends it in the STOMP CONNECT frame instead.
    if query.access_token.is_some() {
        metrics::counter!("stomp_handshakes_rejected_total", "reason" => "token_in_url")
            .increment(1);
        return Err(ApiError::bad_request(
            "access_token must not be sent in the URL; send it in the STOMP CONNECT frame \
             (Authorization: Bearer <token>)",
        ));
    }
    let principal = match bearer_token(&headers)? {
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
    let refuse = |error: AdmissionError| {
        let reason = match error {
            AdmissionError::Full => "capacity",
            AdmissionError::PerIp => "per_ip",
            AdmissionError::PerPrincipal => "per_principal",
            AdmissionError::AnonymousFull => "anonymous_pool",
            AdmissionError::IdentityConflict => "identity",
        };
        metrics::counter!("stomp_handshakes_rejected_total", "reason" => reason).increment(1);
        match error {
            AdmissionError::Full | AdmissionError::AnonymousFull => {
                ApiError::unavailable("the live stream is at capacity; retry shortly")
            }
            AdmissionError::PerIp | AdmissionError::PerPrincipal => ApiError::too_many_requests(
                "too many live-stream connections for this client; close one and retry",
            ),
            AdmissionError::IdentityConflict => ApiError::unauthorized("conflicting identities"),
        }
    };
    let registration = state
        .hub
        .admit(client.key(), game_id.as_deref())
        .map_err(refuse)?;
    if let Some(principal) = &principal {
        // A header-authenticated client is placed in its principal's budget right away; an
        // unauthenticated one is placed at CONNECT (it may still present a token there).
        registration.authenticate(Some(principal)).map_err(refuse)?;
    }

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
        jwt: state.jwt.clone(),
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
