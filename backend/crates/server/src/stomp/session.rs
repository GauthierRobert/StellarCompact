//! The per-connection STOMP session task.
//!
//! One task owns the socket. It multiplexes, in priority order: global shutdown, a hub kick,
//! inbound frames, the CONNECT deadline, the client heart-beat deadline, the server heart-beat
//! timer and the session's outbound queue. Every socket write is bounded by
//! `stomp.write_timeout`, so a peer that stops reading cannot pin the task: its queue fills,
//! the hub starts dropping for it and eventually kicks it.
//!
//! Framing assumption (true for `@stomp/stompjs` and every mainstream client): one WebSocket
//! message carries zero or more *complete* STOMP frames. A frame split across WebSocket
//! messages is a protocol error.

use std::{sync::Arc, time::Duration};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use bytes::Bytes;
use tokio::time::{Instant, Interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use super::{
    authz::{AppMessageHandler, Decision, SessionInfo, SubscriptionAuthorizer},
    frame::{Command, Decoded, Frame, Limits, decode},
    hub::{AdmissionError, HubSession, SubscribeError},
    topics::APP_PREFIX,
};
use crate::{
    auth::{JwtError, JwtService},
    config::StompSettings,
};

/// Server name advertised in CONNECTED.
const SERVER_NAME: &str = "stellar-compact";
/// Farewell frames (ERROR + close) get a short, separate budget.
const FAREWELL_TIMEOUT: Duration = Duration::from_secs(1);
/// Negotiated heart-beat intervals are clamped to this (keeps deadline arithmetic trivially
/// overflow-free whatever the client sends).
const MAX_HEARTBEAT_MS: u64 = 60 * 60 * 1000;
const MAX_SUBSCRIPTION_ID_BYTES: usize = 128;
const MAX_DESTINATION_BYTES: usize = 256;

/// WebSocket close codes used by the server.
mod close_code {
    pub(super) const NORMAL: u16 = 1000;
    pub(super) const GOING_AWAY: u16 = 1001;
    pub(super) const PROTOCOL: u16 = 1002;
    pub(super) const POLICY: u16 = 1008;
    pub(super) const TRY_AGAIN_LATER: u16 = 1013;
}

/// Everything a session needs besides its socket and hub registration.
#[derive(Debug, Clone)]
pub(crate) struct SessionDeps {
    pub(crate) settings: StompSettings,
    pub(crate) authorizer: Arc<dyn SubscriptionAuthorizer>,
    pub(crate) app_messages: Arc<dyn AppMessageHandler>,
    pub(crate) shutdown: CancellationToken,
    pub(crate) jwt: Arc<JwtService>,
}

/// Why the session loop ended.
#[derive(Debug)]
enum End {
    /// The client sent DISCONNECT.
    Disconnect,
    /// The peer closed the socket (or the transport failed).
    PeerGone,
    /// The client broke the protocol.
    Protocol(String),
    /// The client exceeded a limit.
    Policy(&'static str),
    /// No CONNECT within the window.
    ConnectTimeout,
    /// Negotiated client heart-beats stopped.
    HeartbeatTimeout,
    /// Nothing was heard from the peer for `stomp.idle_timeout` (no heart-beats negotiated,
    /// and the server's pings went unanswered).
    IdleTimeout,
    /// The CONNECT credentials did not verify.
    Unauthorized(&'static str),
    /// The client's session budget is spent (per principal / anonymous pool).
    Refused(&'static str),
    /// A write did not complete within `write_timeout`.
    WriteTimeout,
    /// The server is shutting down.
    Shutdown,
    /// The hub disconnected this session (slow consumer).
    Kicked,
}

impl End {
    const fn label(&self) -> &'static str {
        match self {
            Self::Disconnect => "disconnect",
            Self::PeerGone => "peer_gone",
            Self::Protocol(_) => "protocol_error",
            Self::Policy(_) => "policy",
            Self::ConnectTimeout => "connect_timeout",
            Self::HeartbeatTimeout => "heartbeat_timeout",
            Self::IdleTimeout => "idle_timeout",
            Self::Unauthorized(_) => "unauthorized",
            Self::Refused(_) => "refused",
            Self::WriteTimeout => "write_timeout",
            Self::Shutdown => "shutdown",
            Self::Kicked => "slow_consumer",
        }
    }
}

/// A classic token bucket for inbound frames.
#[derive(Debug)]
struct TokenBucket {
    tokens: f64,
    burst: f64,
    per_second: f64,
    refilled_at: Instant,
}

impl TokenBucket {
    fn new(per_second: u32, burst: u32) -> Self {
        Self {
            tokens: f64::from(burst),
            burst: f64::from(burst),
            per_second: f64::from(per_second),
            refilled_at: Instant::now(),
        }
    }

    fn try_take(&mut self) -> bool {
        let now = Instant::now();
        let elapsed = now.duration_since(self.refilled_at).as_secs_f64();
        self.refilled_at = now;
        self.tokens = (self.tokens + elapsed * self.per_second).min(self.burst);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Parses a `heart-beat` header value `cx,cy` (milliseconds).
fn parse_heartbeat(value: &str) -> Option<(u64, u64)> {
    let (cx, cy) = value.split_once(',')?;
    Some((cx.trim().parse().ok()?, cy.trim().parse().ok()?))
}

/// The STOMP heart-beat rule: an interval is active only if both sides want it, and is then
/// the larger of the two values.
fn negotiate_interval(sender_can_ms: u64, receiver_wants_ms: u64) -> Option<Duration> {
    (sender_can_ms > 0 && receiver_wants_ms > 0)
        .then(|| Duration::from_millis(sender_can_ms.max(receiver_wants_ms).min(MAX_HEARTBEAT_MS)))
}

/// Picks the highest protocol version both sides support.
fn negotiate_version(accept_version: Option<&str>) -> Option<&'static str> {
    // A 1.0 client sends no accept-version header.
    let offered = accept_version.unwrap_or("1.0");
    ["1.2", "1.1", "1.0"]
        .into_iter()
        .find(|v| offered.split(',').any(|o| o.trim() == *v))
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn tick_opt(interval: &mut Option<Interval>) {
    match interval {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending().await,
    }
}

struct Session {
    socket: WebSocket,
    registration: HubSession,
    kick: CancellationToken,
    info: SessionInfo,
    deps: SessionDeps,
    limits: Limits,
    bucket: TokenBucket,
    connected: bool,
    /// Expected client heart-beat interval, once negotiated.
    client_heartbeat: Option<Duration>,
    read_deadline: Option<Instant>,
    server_heartbeat: Option<Interval>,
    /// WebSocket pings sent when the client's own heart-beats do not prove liveness within
    /// `stomp.idle_timeout`.
    keepalive: Option<Interval>,
    wrote_since_tick: bool,
}

/// Runs one session to completion. Always returns; never panics on peer input.
pub(crate) async fn run(
    socket: WebSocket,
    registration: HubSession,
    info: SessionInfo,
    deps: SessionDeps,
) {
    let limits = Limits {
        max_frame_bytes: deps.settings.max_frame_bytes,
        ..Limits::default()
    };
    let bucket = TokenBucket::new(
        deps.settings.inbound_frames_per_second,
        deps.settings.inbound_burst,
    );
    let mut session = Session {
        socket,
        kick: registration.kick_token(),
        registration,
        info,
        deps,
        limits,
        bucket,
        connected: false,
        client_heartbeat: None,
        read_deadline: None,
        server_heartbeat: None,
        keepalive: None,
        wrote_since_tick: false,
    };
    tracing::debug!("live-stream session opened");
    let end = session.serve().await;
    session.finish(end).await;
}

impl Session {
    async fn serve(&mut self) -> End {
        let connect_deadline = Instant::now() + self.deps.settings.connect_timeout;
        loop {
            let connected = self.connected;
            let read_deadline = self.read_deadline;
            tokio::select! {
                biased;
                () = self.deps.shutdown.cancelled() => return End::Shutdown,
                () = self.kick.cancelled() => return End::Kicked,
                // Inbound is polled before the deadlines so data that arrived while a write
                // was in progress is never mistaken for a missed heart-beat.
                message = self.socket.recv() => {
                    let step = match message {
                        Some(Ok(message)) => self.on_ws_message(message).await,
                        Some(Err(_)) | None => Err(End::PeerGone),
                    };
                    if let Err(end) = step {
                        return end;
                    }
                }
                () = tokio::time::sleep_until(connect_deadline), if !connected => {
                    return End::ConnectTimeout;
                }
                () = sleep_until_opt(read_deadline), if read_deadline.is_some() => {
                    return if self.keepalive.is_some() {
                        End::IdleTimeout
                    } else {
                        End::HeartbeatTimeout
                    };
                }
                () = tick_opt(&mut self.keepalive), if self.keepalive.is_some() => {
                    if let Err(end) = self.write_ping().await {
                        return end;
                    }
                }
                () = tick_opt(&mut self.server_heartbeat), if self.server_heartbeat.is_some() => {
                    if !self.wrote_since_tick && let Err(end) = self.write_text("\n".to_owned()).await {
                        return end;
                    }
                    self.wrote_since_tick = false;
                }
                outbound = self.registration.recv(), if connected => {
                    let Some(outbound) = outbound else {
                        return End::Shutdown;
                    };
                    if let Err(end) = self.write_text(outbound.into_frame_text()).await {
                        return end;
                    }
                }
            }
        }
    }

    /// Writes one text message, bounded by the write timeout and abortable by a hub kick.
    async fn write_text(&mut self, text: String) -> Result<(), End> {
        let send = self.socket.send(Message::Text(text.into()));
        let result = tokio::select! {
            biased;
            () = self.kick.cancelled() => return Err(End::Kicked),
            result = tokio::time::timeout(self.deps.settings.write_timeout, send) => result,
        };
        match result {
            Ok(Ok(())) => {
                self.wrote_since_tick = true;
                Ok(())
            }
            Ok(Err(_)) => Err(End::PeerGone),
            Err(_) => Err(End::WriteTimeout),
        }
    }

    /// A WebSocket ping: every conforming peer (browsers included) answers with a pong, which
    /// counts as activity. A peer that is gone, or holds the socket without servicing it,
    /// does not — and runs into the idle deadline.
    async fn write_ping(&mut self) -> Result<(), End> {
        let send = self.socket.send(Message::Ping(Bytes::new()));
        match tokio::time::timeout(self.deps.settings.write_timeout, send).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(End::PeerGone),
            Err(_) => Err(End::WriteTimeout),
        }
    }

    async fn write_frame(&mut self, frame: &Frame) -> Result<(), End> {
        // Server frames carry text bodies only; lossy conversion is a no-op for them.
        let text = String::from_utf8_lossy(&frame.encode()).into_owned();
        self.write_text(text).await
    }

    /// The longest the peer may stay silent: twice its negotiated heart-beat (one missed
    /// beat is tolerated, as the spec's "margin of error" suggests) when that proves liveness
    /// within `stomp.idle_timeout`, else the idle timeout itself.
    fn read_window(&self) -> (Duration, bool) {
        let idle = self.deps.settings.idle_timeout;
        match self.client_heartbeat {
            Some(interval) if interval * 2 <= idle => (interval * 2, false),
            _ => (idle, true),
        }
    }

    fn touch_read(&mut self) {
        if self.connected {
            self.read_deadline = Some(Instant::now() + self.read_window().0);
        }
    }

    /// The token a CONNECT frame presents: `Authorization: Bearer <jwt>` (what the Angular
    /// client sends) or `passcode: <jwt>` (plain STOMP clients).
    fn connect_token(frame: &Frame) -> Result<Option<&str>, End> {
        let bearer = frame
            .get("Authorization")
            .or_else(|| frame.get("authorization"));
        if let Some(value) = bearer {
            let token = value
                .split_once(' ')
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                .map(|(_, token)| token.trim())
                .filter(|token| !token.is_empty())
                .ok_or(End::Unauthorized("malformed Authorization header"))?;
            return Ok(Some(token));
        }
        Ok(frame
            .get("passcode")
            .map(str::trim)
            .filter(|token| !token.is_empty()))
    }

    /// Pins the session identity from the CONNECT frame (or confirms the one pinned at the
    /// handshake) and charges the matching session budget. A presented token that does not
    /// verify ends the session: never a silent downgrade to anonymous.
    fn authenticate(&mut self, frame: &Frame) -> Result<(), End> {
        let presented = match Self::connect_token(frame)? {
            Some(token) => Some(self.deps.jwt.verify(token).map_err(|error| {
                tracing::warn!(%error, "rejecting CONNECT: token did not verify");
                metrics::counter!("stomp_handshakes_rejected_total", "reason" => "bad_token")
                    .increment(1);
                match error {
                    JwtError::Expired => End::Unauthorized("the access token has expired"),
                    JwtError::Invalid | JwtError::Signing => {
                        End::Unauthorized("the access token is invalid")
                    }
                }
            })?),
            None => None,
        };
        let principal = match (presented, self.info.principal.take()) {
            (Some(claims), Some(pinned)) if claims.sub != pinned => {
                return Err(End::Unauthorized(
                    "the CONNECT token does not match the handshake identity",
                ));
            }
            (Some(claims), _) => Some(claims.sub),
            (None, pinned) => pinned,
        };
        self.registration
            .authenticate(principal.as_deref())
            .map_err(|error| {
                let reason = match error {
                    AdmissionError::PerPrincipal => "per_principal",
                    AdmissionError::AnonymousFull => "anonymous_pool",
                    AdmissionError::Full | AdmissionError::PerIp => "capacity",
                    AdmissionError::IdentityConflict => "identity",
                };
                metrics::counter!("stomp_handshakes_rejected_total", "reason" => reason)
                    .increment(1);
                match error {
                    AdmissionError::PerPrincipal => {
                        End::Refused("too many live-stream sessions for this account")
                    }
                    AdmissionError::AnonymousFull
                    | AdmissionError::Full
                    | AdmissionError::PerIp => {
                        End::Refused("the live stream is at capacity; sign in or retry shortly")
                    }
                    AdmissionError::IdentityConflict => End::Unauthorized("conflicting identities"),
                }
            })?;
        self.info.principal = principal;
        Ok(())
    }

    async fn on_ws_message(&mut self, message: Message) -> Result<(), End> {
        let data: Bytes = match message {
            Message::Text(text) => text.into(),
            Message::Binary(bytes) => bytes,
            Message::Ping(_) | Message::Pong(_) => {
                self.touch_read();
                return Ok(());
            }
            Message::Close(_) => return Err(End::PeerGone),
        };
        self.touch_read();
        let mut rest = &data[..];
        while !rest.is_empty() {
            if !self.bucket.try_take() {
                return Err(End::Policy("inbound rate limit exceeded"));
            }
            match decode(rest, &self.limits) {
                Ok(Decoded::Heartbeat { consumed }) => rest = &rest[consumed..],
                Ok(Decoded::Frame { frame, consumed }) => {
                    rest = &rest[consumed..];
                    self.on_frame(frame).await?;
                }
                Ok(Decoded::Incomplete) => {
                    return Err(End::Protocol("incomplete STOMP frame".to_owned()));
                }
                Err(error) => return Err(End::Protocol(error.to_string())),
            }
        }
        Ok(())
    }

    async fn on_frame(&mut self, frame: Frame) -> Result<(), End> {
        match (self.connected, frame.command) {
            (false, Command::Connect | Command::Stomp) => self.on_connect(&frame).await,
            (false, _) => Err(End::Protocol("the first frame must be CONNECT".to_owned())),
            (true, Command::Connect | Command::Stomp) => {
                Err(End::Protocol("already connected".to_owned()))
            }
            (true, Command::Subscribe) => self.on_subscribe(&frame).await,
            (true, Command::Unsubscribe) => self.on_unsubscribe(&frame).await,
            (true, Command::Send) => self.on_send(frame).await,
            // Every subscription is ack:auto, so these carry no meaning here.
            (true, Command::Ack | Command::Nack) => self.receipt(&frame).await,
            (true, Command::Disconnect) => {
                self.receipt(&frame).await?;
                Err(End::Disconnect)
            }
            (true, Command::Connected | Command::Message | Command::Receipt | Command::Error) => {
                Err(End::Protocol(format!(
                    "unexpected {} frame from client",
                    frame.command
                )))
            }
        }
    }

    async fn on_connect(&mut self, frame: &Frame) -> Result<(), End> {
        let Some(version) = negotiate_version(frame.get("accept-version")) else {
            return Err(End::Protocol(
                "unsupported protocol version; supported: 1.0,1.1,1.2".to_owned(),
            ));
        };
        let (client_can_send, client_wants) = match frame.get("heart-beat") {
            Some(value) => parse_heartbeat(value)
                .ok_or_else(|| End::Protocol("malformed heart-beat header".to_owned()))?,
            None => (0, 0),
        };
        self.authenticate(frame)?;
        let server_ms =
            u64::try_from(self.deps.settings.heartbeat.as_millis()).unwrap_or(MAX_HEARTBEAT_MS);
        let send_interval = negotiate_interval(server_ms, client_wants);
        self.client_heartbeat = negotiate_interval(client_can_send, server_ms);

        let mut connected = Frame::new(Command::Connected)
            .header("version", version)
            .header("heart-beat", format!("{server_ms},{server_ms}"))
            .header("server", SERVER_NAME)
            .header("session", self.info.id.to_string());
        if let Some(principal) = &self.info.principal {
            connected = connected.header("user-name", principal.clone());
        }
        self.write_frame(&connected).await?;

        self.connected = true;
        self.touch_read();
        let (window, needs_ping) = self.read_window();
        self.keepalive = needs_ping.then(|| {
            let period = (window / 3).max(Duration::from_millis(1));
            let mut interval = tokio::time::interval_at(Instant::now() + period, period);
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            interval
        });
        self.server_heartbeat = send_interval.map(|period| {
            let mut interval = tokio::time::interval_at(Instant::now() + period, period);
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            interval
        });
        tracing::debug!(version, ?send_interval, client_heartbeat = ?self.client_heartbeat, "STOMP connected");
        Ok(())
    }

    async fn on_subscribe(&mut self, frame: &Frame) -> Result<(), End> {
        let (Some(id), Some(destination)) = (frame.get("id"), frame.get("destination")) else {
            return Err(End::Protocol(
                "SUBSCRIBE requires id and destination headers".to_owned(),
            ));
        };
        if id.is_empty()
            || id.len() > MAX_SUBSCRIPTION_ID_BYTES
            || destination.len() > MAX_DESTINATION_BYTES
        {
            return Err(End::Protocol(
                "SUBSCRIBE id or destination too long".to_owned(),
            ));
        }
        // Default deny: nothing is routed unless the authorizer says so.
        let denial = match self
            .deps
            .authorizer
            .authorize(&self.info, destination)
            .await
        {
            Decision::Allow => match self.registration.subscribe(id, destination) {
                Ok(()) => None,
                Err(SubscribeError::LimitReached) => {
                    return Err(End::Policy("subscription limit reached"));
                }
                Err(SubscribeError::DuplicateId) => {
                    return Err(End::Protocol("duplicate subscription id".to_owned()));
                }
                Err(SubscribeError::NoPrincipal) => {
                    Some("user destinations require an authenticated session")
                }
            },
            Decision::Deny(reason) => Some(reason),
        };
        match denial {
            None => {
                tracing::debug!(destination, "subscribed");
                self.receipt(frame).await
            }
            Some(reason) => {
                tracing::warn!(destination, reason, "DENY subscription");
                metrics::counter!("stomp_subscriptions_denied_total").increment(1);
                // The reason stays server-side: the client learns nothing about who owns what.
                self.soft_reject(frame, "subscription denied").await
            }
        }
    }

    async fn on_unsubscribe(&mut self, frame: &Frame) -> Result<(), End> {
        let Some(id) = frame.get("id") else {
            return Err(End::Protocol(
                "UNSUBSCRIBE requires an id header".to_owned(),
            ));
        };
        // An unknown id is not an error: the SUBSCRIBE may have been denied (silently).
        self.registration.unsubscribe(id);
        self.receipt(frame).await
    }

    async fn on_send(&mut self, frame: Frame) -> Result<(), End> {
        let Some(destination) = frame.get("destination") else {
            return Err(End::Protocol(
                "SEND requires a destination header".to_owned(),
            ));
        };
        if destination.len() > MAX_DESTINATION_BYTES {
            return Err(End::Protocol("SEND destination too long".to_owned()));
        }
        // Clients can only talk to the application, never publish to a broker destination.
        let is_app = destination
            .strip_prefix(APP_PREFIX)
            .is_some_and(|rest| rest.starts_with('/'));
        if !is_app {
            tracing::warn!(destination, "DENY send to non-application destination");
            return self
                .soft_reject(&frame, "destination is not writable")
                .await;
        }
        let outcome = self
            .deps
            .app_messages
            .handle(&self.info, destination, frame.body.clone())
            .await;
        match outcome {
            Ok(()) => self.receipt(&frame).await,
            Err(error) => {
                tracing::debug!(destination, %error, "application message rejected");
                self.soft_reject(&frame, "message rejected").await
            }
        }
    }

    /// Answers `receipt:<id>` with a RECEIPT frame.
    async fn receipt(&mut self, frame: &Frame) -> Result<(), End> {
        match frame.get("receipt") {
            Some(id) => {
                let receipt = Frame::new(Command::Receipt).header("receipt-id", id);
                self.write_frame(&receipt).await
            }
            None => Ok(()),
        }
    }

    /// A refused-but-not-fatal client frame: dropped silently, unless the client asked for a
    /// receipt, in which case it gets an ERROR carrying that receipt id. The session stays up.
    async fn soft_reject(&mut self, frame: &Frame, message: &str) -> Result<(), End> {
        match frame.get("receipt") {
            Some(id) => {
                let error = Frame::new(Command::Error)
                    .header("receipt-id", id)
                    .header("message", message)
                    .header("content-type", "text/plain")
                    .body(message.to_owned());
                self.write_frame(&error).await
            }
            None => Ok(()),
        }
    }

    /// Says goodbye (when there is someone to say it to) and releases everything.
    async fn finish(mut self, end: End) {
        let farewell: Option<(Option<String>, u16)> = match &end {
            End::Disconnect => Some((None, close_code::NORMAL)),
            End::PeerGone | End::WriteTimeout => None,
            End::Protocol(message) => Some((Some(message.clone()), close_code::PROTOCOL)),
            End::Policy(message) => Some((Some((*message).to_owned()), close_code::POLICY)),
            End::ConnectTimeout => Some((
                Some("CONNECT not received in time".to_owned()),
                close_code::POLICY,
            )),
            End::HeartbeatTimeout => {
                Some((Some("heart-beat timeout".to_owned()), close_code::POLICY))
            }
            End::IdleTimeout => Some((Some("idle timeout".to_owned()), close_code::POLICY)),
            End::Unauthorized(message) => Some((Some((*message).to_owned()), close_code::POLICY)),
            End::Refused(message) => {
                Some((Some((*message).to_owned()), close_code::TRY_AGAIN_LATER))
            }
            End::Shutdown => Some((
                Some("server shutting down".to_owned()),
                close_code::GOING_AWAY,
            )),
            End::Kicked => Some((
                Some("slow consumer".to_owned()),
                close_code::TRY_AGAIN_LATER,
            )),
        };
        if let Some((error, code)) = farewell {
            let socket = &mut self.socket;
            let goodbye = async move {
                if let Some(message) = error {
                    let frame = Frame::new(Command::Error)
                        .header("message", message.clone())
                        .header("content-type", "text/plain")
                        .body(message);
                    let text = String::from_utf8_lossy(&frame.encode()).into_owned();
                    socket.send(Message::Text(text.into())).await?;
                }
                socket
                    .send(Message::Close(Some(CloseFrame {
                        code,
                        reason: "".into(),
                    })))
                    .await
            };
            // Best effort: the peer may already be gone or not reading.
            let _ = tokio::time::timeout(FAREWELL_TIMEOUT, goodbye).await;
        }
        metrics::counter!("stomp_sessions_closed_total", "reason" => end.label()).increment(1);
        match &end {
            End::Disconnect | End::PeerGone | End::Shutdown => {
                tracing::debug!(reason = end.label(), "live-stream session closed");
            }
            other => {
                tracing::info!(reason = other.label(), detail = ?other, "live-stream session closed")
            }
        }
        self.deps.app_messages.on_disconnect(&self.info);
        // Dropping `registration` removes every route to this session.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_header_parsing() {
        assert_eq!(parse_heartbeat("10000,10000"), Some((10_000, 10_000)));
        assert_eq!(parse_heartbeat("0, 5"), Some((0, 5)));
        for bad in ["", "1", "a,b", "1,2,3", "-1,0", "1;2"] {
            assert_eq!(parse_heartbeat(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn heartbeat_negotiation_follows_the_spec() {
        assert_eq!(
            negotiate_interval(10_000, 5_000),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            negotiate_interval(1_000, 5_000),
            Some(Duration::from_secs(5))
        );
        assert_eq!(negotiate_interval(0, 5_000), None);
        assert_eq!(negotiate_interval(5_000, 0), None);
        assert_eq!(
            negotiate_interval(1, u64::MAX),
            Some(Duration::from_millis(MAX_HEARTBEAT_MS)),
            "clamped"
        );
    }

    #[test]
    fn version_negotiation_prefers_the_highest_common_version() {
        assert_eq!(negotiate_version(Some("1.0,1.1,1.2")), Some("1.2"));
        assert_eq!(negotiate_version(Some("1.1, 1.0")), Some("1.1"));
        assert_eq!(negotiate_version(None), Some("1.0"));
        assert_eq!(negotiate_version(Some("2.0")), None);
        assert_eq!(negotiate_version(Some("")), None);
    }

    #[tokio::test(start_paused = true)]
    async fn token_bucket_allows_a_burst_then_the_sustained_rate() {
        let mut bucket = TokenBucket::new(10, 3);
        assert!(bucket.try_take() && bucket.try_take() && bucket.try_take());
        assert!(!bucket.try_take(), "burst exhausted");
        tokio::time::advance(Duration::from_millis(100)).await;
        assert!(bucket.try_take(), "one token refilled after 100 ms at 10/s");
        assert!(!bucket.try_take());
        tokio::time::advance(Duration::from_secs(60)).await;
        assert!(bucket.try_take() && bucket.try_take() && bucket.try_take());
        assert!(!bucket.try_take(), "refill is capped at the burst size");
    }
}
