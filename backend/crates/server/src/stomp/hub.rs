//! The in-process STOMP broker.
//!
//! * **Public topics** — [`Hub::publish`] fans a payload out to every subscription of that
//!   exact destination.
//! * **User queues** — [`Hub::publish_to_user`] delivers only to sessions whose *verified*
//!   principal equals the target and which subscribed to `/user` + destination. The routing
//!   table is keyed by principal, so a non-owner session is structurally unreachable even if
//!   the subscription gate were bypassed (defence in depth).
//!
//! Every session owns one bounded outbound queue. Publishing is `try_send` only: **the
//! publisher never blocks** on a slow client. When a session's queue is full the message is
//! dropped for that session ([`Delivery::BestEffort`]) and a strike is recorded; a session that
//! overflows `max_consecutive_drops` times in a row — or misses a single
//! [`Delivery::Reliable`] message — is kicked (it reconnects and resyncs over REST, per
//! `docs/specs/websocket-protocol.md`).
//!
//! A payload is validated and framed **once** per publish (`Arc<str>` shared by all
//! subscribers); the only per-subscriber work is prefixing its subscription id.

use std::{
    collections::HashMap,
    fmt,
    net::IpAddr,
    sync::{
        Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{frame::escape_header, topics::USER_PREFIX};

/// Hub bounds (from `stomp.*` settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubConfig {
    /// Outbound queue length per session.
    pub session_queue_capacity: usize,
    /// Consecutive overflowed deliveries before a session is kicked.
    pub max_consecutive_drops: u32,
    /// Maximum concurrently registered sessions.
    pub max_sessions: usize,
    /// Maximum subscriptions per session.
    pub max_subscriptions: usize,
    /// Maximum concurrent sessions per client address (IPv6: per /64).
    pub max_sessions_per_ip: usize,
    /// Maximum concurrent sessions per verified principal.
    pub max_sessions_per_principal: usize,
    /// Maximum concurrent anonymous sessions (a pool smaller than `max_sessions`, so
    /// anonymous spectators can never crowd out signed-in players).
    pub max_anonymous_sessions: usize,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            session_queue_capacity: 256,
            max_consecutive_drops: 256,
            max_sessions: 10_000,
            max_subscriptions: 64,
            max_sessions_per_ip: usize::MAX,
            max_sessions_per_principal: usize::MAX,
            max_anonymous_sessions: usize::MAX,
        }
    }
}

/// What to do when a subscriber's queue is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Delivery {
    /// Drop the message for that subscriber (coalescible streams: ticks, overlay pointers,
    /// per-tick views — the next one supersedes it). The session is kicked only after
    /// `max_consecutive_drops` strikes.
    #[default]
    BestEffort,
    /// The stream must not have silent gaps (public events — the public record). A subscriber
    /// that cannot take the message is disconnected immediately so it resyncs over REST.
    Reliable,
}

/// The result of one publish call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PublishOutcome {
    /// Subscriptions the message was queued for.
    pub delivered: usize,
    /// Subscriptions that missed it because their session queue was full.
    pub dropped: usize,
}

/// Why a session was forcibly disconnected by the hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KickReason {
    /// The session did not drain its queue.
    SlowConsumer,
}

/// A point-in-time view of the hub counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HubStats {
    /// Registered sessions.
    pub sessions: u64,
    /// Live subscriptions.
    pub subscriptions: u64,
    /// Distinct public destinations with at least one subscriber.
    pub topics: u64,
    /// Messages queued to sessions since start.
    pub messages_sent: u64,
    /// Messages dropped on full queues since start.
    pub messages_dropped: u64,
    /// Sessions kicked since start.
    pub sessions_kicked: u64,
}

/// A message queued for one subscription. `tail` is shared by every recipient of the publish.
#[derive(Debug, Clone)]
pub(crate) struct Outbound {
    sub_id: Arc<str>,
    tail: Arc<str>,
}

impl Outbound {
    /// The complete MESSAGE frame text (NUL terminator included).
    pub(crate) fn into_frame_text(self) -> String {
        const HEAD: &str = "MESSAGE\nsubscription:";
        let mut text = String::with_capacity(HEAD.len() + self.sub_id.len() + 1 + self.tail.len());
        text.push_str(HEAD);
        text.push_str(&self.sub_id);
        text.push('\n');
        text.push_str(&self.tail);
        text
    }
}

/// Who a session turned out to be; fixed once, at the handshake or at STOMP CONNECT.
#[derive(Debug)]
enum Identity {
    Anonymous,
    Principal(Arc<str>),
}

struct SessionShared {
    id: u64,
    /// Unset until the session is admitted as someone ([`HubSession::authenticate`]).
    identity: OnceLock<Identity>,
    /// The accounted client address, if the session came over a real connection.
    ip: Option<IpAddr>,
    tx: mpsc::Sender<Outbound>,
    consecutive_drops: AtomicU32,
    kick: CancellationToken,
    kick_reason: OnceLock<KickReason>,
    /// The match the session was opened for; scopes user-queue delivery.
    scope: Option<Arc<str>>,
}

impl SessionShared {
    fn principal(&self) -> Option<&str> {
        match self.identity.get() {
            Some(Identity::Principal(name)) => Some(name),
            Some(Identity::Anonymous) | None => None,
        }
    }
}

#[derive(Clone)]
struct Subscriber {
    session: Arc<SessionShared>,
    /// Header-escaped subscription id.
    sub_id: Arc<str>,
}

#[derive(Default)]
struct Routes {
    /// destination → subscribers
    topics: HashMap<String, Vec<Subscriber>>,
    /// principal → user-relative destination → subscribers
    users: HashMap<String, HashMap<String, Vec<Subscriber>>>,
}

/// Per-client session accounting (admission control).
#[derive(Default)]
struct Accounts {
    per_ip: HashMap<IpAddr, usize>,
    per_principal: HashMap<Arc<str>, usize>,
    anonymous: usize,
}

struct Inner {
    config: HubConfig,
    accounts: Mutex<Accounts>,
    routes: RwLock<Routes>,
    next_session_id: AtomicU64,
    next_message_id: AtomicU64,
    sessions: AtomicU64,
    subscriptions: AtomicU64,
    messages_sent: AtomicU64,
    messages_dropped: AtomicU64,
    sessions_kicked: AtomicU64,
}

/// The broker handle. Cloning is cheap (`Arc`).
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

impl fmt::Debug for Hub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hub")
            .field("config", &self.inner.config)
            .field("stats", &self.stats())
            .finish()
    }
}

/// [`Hub::register`] refused: `max_sessions` reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the live-stream session limit is reached")]
pub struct HubFull;

/// A session was refused admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AdmissionError {
    /// `max_sessions` sessions are already registered.
    #[error("the live-stream session limit is reached")]
    Full,
    /// The client address already holds `max_sessions_per_ip` sessions.
    #[error("too many live-stream sessions from this address")]
    PerIp,
    /// The principal already holds `max_sessions_per_principal` sessions.
    #[error("too many live-stream sessions for this account")]
    PerPrincipal,
    /// The anonymous pool (`max_anonymous_sessions`) is full.
    #[error("the anonymous live-stream pool is full")]
    AnonymousFull,
    /// The session already has a different identity.
    #[error("the session is already authenticated as someone else")]
    IdentityConflict,
}

/// A subscription could not be created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SubscribeError {
    /// The session already has `max_subscriptions` subscriptions.
    #[error("subscription limit reached")]
    LimitReached,
    /// The subscription id is already in use on this session.
    #[error("duplicate subscription id")]
    DuplicateId,
    /// A `/user/...` destination was requested by a session with no verified principal.
    #[error("user destinations require an authenticated session")]
    NoPrincipal,
}

impl Hub {
    /// A hub with the given bounds.
    #[must_use]
    pub fn new(config: HubConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                accounts: Mutex::new(Accounts::default()),
                routes: RwLock::new(Routes::default()),
                next_session_id: AtomicU64::new(1),
                next_message_id: AtomicU64::new(1),
                sessions: AtomicU64::new(0),
                subscriptions: AtomicU64::new(0),
                messages_sent: AtomicU64::new(0),
                messages_dropped: AtomicU64::new(0),
                sessions_kicked: AtomicU64::new(0),
            }),
        }
    }

    /// The bounds this hub enforces.
    #[must_use]
    pub fn config(&self) -> HubConfig {
        self.inner.config
    }

    fn routes(&self) -> RwLockReadGuard<'_, Routes> {
        self.inner.routes.read().unwrap_or_else(|e| e.into_inner())
    }

    fn routes_mut(&self) -> RwLockWriteGuard<'_, Routes> {
        self.inner.routes.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers a session. `principal` MUST be a verified identity (or `None` for an
    /// anonymous spectator); it decides which user-queue messages the session can receive.
    ///
    /// The returned [`HubSession`] unregisters itself (and all its subscriptions) on drop.
    ///
    /// # Errors
    /// [`HubFull`] when `max_sessions` sessions are already registered.
    pub fn register(&self, principal: Option<&str>) -> Result<HubSession, HubFull> {
        self.register_scoped(principal, None)
    }

    /// [`Hub::register`] for a session bound to one match (`scope`, the game id pinned at the
    /// handshake). A scoped publish ([`Hub::publish_to_user_in`]) reaches only sessions
    /// registered with the same scope, so two matches that reuse a seat id never share a
    /// user queue.
    ///
    /// # Errors
    /// [`HubFull`] when `max_sessions` sessions are already registered.
    pub fn register_scoped(
        &self,
        principal: Option<&str>,
        scope: Option<&str>,
    ) -> Result<HubSession, HubFull> {
        let session = self.admit(None, scope).map_err(|_| HubFull)?;
        session.authenticate(principal).map_err(|_| HubFull)?;
        Ok(session)
    }

    fn accounts(&self) -> std::sync::MutexGuard<'_, Accounts> {
        self.inner
            .accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Admits a connection that has not said who it is yet (the WebSocket is up, STOMP
    /// CONNECT is still to come). It counts against `max_sessions` and, when `ip` is known,
    /// against `max_sessions_per_ip`; [`HubSession::authenticate`] then places it in the
    /// principal's or the anonymous budget. Until then it cannot subscribe to a user queue.
    ///
    /// # Errors
    /// [`AdmissionError::Full`] or [`AdmissionError::PerIp`].
    pub fn admit(
        &self,
        ip: Option<IpAddr>,
        scope: Option<&str>,
    ) -> Result<HubSession, AdmissionError> {
        let max = self.inner.config.max_sessions as u64;
        if let Some(ip) = ip {
            let mut accounts = self.accounts();
            let held = accounts.per_ip.entry(ip).or_insert(0);
            if *held >= self.inner.config.max_sessions_per_ip {
                if *held == 0 {
                    accounts.per_ip.remove(&ip);
                }
                return Err(AdmissionError::PerIp);
            }
            *held += 1;
        }
        if self
            .inner
            .sessions
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < max).then_some(n + 1)
            })
            .is_err()
        {
            if let Some(ip) = ip {
                release(&mut self.accounts().per_ip, &ip);
            }
            return Err(AdmissionError::Full);
        }
        self.publish_gauges();
        let (tx, rx) = mpsc::channel(self.inner.config.session_queue_capacity.max(1));
        let shared = Arc::new(SessionShared {
            id: self.inner.next_session_id.fetch_add(1, Ordering::Relaxed),
            identity: OnceLock::new(),
            ip,
            tx,
            consecutive_drops: AtomicU32::new(0),
            kick: CancellationToken::new(),
            kick_reason: OnceLock::new(),
            scope: scope.map(Arc::from),
        });
        Ok(HubSession {
            hub: self.clone(),
            shared,
            rx,
            subscriptions: HashMap::new(),
        })
    }

    /// Publishes to a public destination with [`Delivery::BestEffort`].
    ///
    /// `payload` must be UTF-8 (JSON) and is sent verbatim as the MESSAGE body with
    /// `content-type: application/json`. Never blocks.
    pub fn publish(&self, destination: &str, payload: Bytes) -> PublishOutcome {
        self.publish_with(destination, payload, Delivery::BestEffort)
    }

    /// Publishes to a public destination with an explicit overflow policy. Never blocks.
    pub fn publish_with(
        &self,
        destination: &str,
        payload: Bytes,
        delivery: Delivery,
    ) -> PublishOutcome {
        let routes = self.routes();
        let Some(subscribers) = routes.topics.get(destination) else {
            return PublishOutcome::default();
        };
        self.fan_out(subscribers, destination, &payload, delivery)
    }

    /// Publishes to one user's queue (`destination` is user-relative, e.g.
    /// `/queue/faction/{id}/view`) with [`Delivery::BestEffort`]. Only sessions registered
    /// with exactly `principal` that subscribed to `/user` + `destination` receive it.
    pub fn publish_to_user(
        &self,
        principal: &str,
        destination: &str,
        payload: Bytes,
    ) -> PublishOutcome {
        self.publish_to_user_with(principal, destination, payload, Delivery::BestEffort)
    }

    /// [`Hub::publish_to_user`] with an explicit overflow policy. Never blocks.
    pub fn publish_to_user_with(
        &self,
        principal: &str,
        destination: &str,
        payload: Bytes,
        delivery: Delivery,
    ) -> PublishOutcome {
        let routes = self.routes();
        let Some(subscribers) = routes.users.get(principal).and_then(|d| d.get(destination)) else {
            return PublishOutcome::default();
        };
        // The client subscribed to (and expects) the `/user`-prefixed destination.
        let visible = format!("{USER_PREFIX}{destination}");
        self.fan_out(subscribers, &visible, &payload, delivery)
    }

    /// Publishes to one user's queue **within one match** with [`Delivery::BestEffort`]:
    /// only sessions registered with exactly `principal` *and* `scope`
    /// ([`Hub::register_scoped`]) that subscribed to `/user` + `destination` receive it.
    /// This is how owner views are sent: seat ids repeat across matches, so the
    /// principal + destination pair alone does not identify a match.
    pub fn publish_to_user_in(
        &self,
        principal: &str,
        scope: &str,
        destination: &str,
        payload: Bytes,
    ) -> PublishOutcome {
        let routes = self.routes();
        let Some(subscribers) = routes.users.get(principal).and_then(|d| d.get(destination)) else {
            return PublishOutcome::default();
        };
        let scoped: Vec<Subscriber> = subscribers
            .iter()
            .filter(|s| s.session.scope.as_deref() == Some(scope))
            .cloned()
            .collect();
        let visible = format!("{USER_PREFIX}{destination}");
        self.fan_out(&scoped, &visible, &payload, Delivery::BestEffort)
    }

    fn fan_out(
        &self,
        subscribers: &[Subscriber],
        destination: &str,
        payload: &Bytes,
        delivery: Delivery,
    ) -> PublishOutcome {
        if subscribers.is_empty() {
            return PublishOutcome::default();
        }
        let Ok(body) = std::str::from_utf8(payload) else {
            tracing::error!(destination, "refusing to publish a non-UTF-8 payload");
            return PublishOutcome::default();
        };
        let message_id = self.inner.next_message_id.fetch_add(1, Ordering::Relaxed);
        // Framed once; shared by every subscriber of this publish.
        let tail: Arc<str> = Arc::from(format!(
            "message-id:{message_id}\ndestination:{}\ncontent-type:application/json\ncontent-length:{}\n\n{body}\0",
            escape_header(destination),
            body.len(),
        ));

        let mut outcome = PublishOutcome::default();
        for subscriber in subscribers {
            let session = &subscriber.session;
            let message = Outbound {
                sub_id: subscriber.sub_id.clone(),
                tail: tail.clone(),
            };
            match session.tx.try_send(message) {
                Ok(()) => {
                    session.consecutive_drops.store(0, Ordering::Relaxed);
                    outcome.delivered += 1;
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    outcome.dropped += 1;
                    let strikes = session.consecutive_drops.fetch_add(1, Ordering::Relaxed) + 1;
                    if delivery == Delivery::Reliable
                        || strikes >= self.inner.config.max_consecutive_drops
                    {
                        self.kick(session, KickReason::SlowConsumer);
                    }
                }
                // The session is already going away; its guard removes the routes.
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        if outcome.delivered > 0 {
            self.inner
                .messages_sent
                .fetch_add(outcome.delivered as u64, Ordering::Relaxed);
            metrics::counter!("stomp_messages_sent_total").increment(outcome.delivered as u64);
        }
        if outcome.dropped > 0 {
            self.inner
                .messages_dropped
                .fetch_add(outcome.dropped as u64, Ordering::Relaxed);
            metrics::counter!("stomp_messages_dropped_total").increment(outcome.dropped as u64);
        }
        outcome
    }

    fn kick(&self, session: &SessionShared, reason: KickReason) {
        if session.kick_reason.set(reason).is_ok() {
            self.inner.sessions_kicked.fetch_add(1, Ordering::Relaxed);
            metrics::counter!("stomp_sessions_kicked_total").increment(1);
            tracing::warn!(session = session.id, ?reason, "kicking live-stream session");
            session.kick.cancel();
        }
    }

    /// Number of subscriptions to a public destination.
    #[must_use]
    pub fn subscriber_count(&self, destination: &str) -> usize {
        self.routes().topics.get(destination).map_or(0, Vec::len)
    }

    /// Whether any session of `principal` is subscribed to the user-relative `destination`.
    /// Lets a publisher skip building an expensive payload nobody would receive.
    #[must_use]
    pub fn has_user_subscriber(&self, principal: &str, destination: &str) -> bool {
        self.routes()
            .users
            .get(principal)
            .and_then(|d| d.get(destination))
            .is_some_and(|s| !s.is_empty())
    }

    /// [`Hub::has_user_subscriber`] restricted to sessions bound to the match `scope`.
    #[must_use]
    pub fn has_user_subscriber_in(&self, principal: &str, scope: &str, destination: &str) -> bool {
        self.routes()
            .users
            .get(principal)
            .and_then(|d| d.get(destination))
            .is_some_and(|subs| {
                subs.iter()
                    .any(|s| s.session.scope.as_deref() == Some(scope))
            })
    }

    /// Current counters.
    #[must_use]
    pub fn stats(&self) -> HubStats {
        let topics = self.routes().topics.len() as u64;
        HubStats {
            sessions: self.inner.sessions.load(Ordering::Relaxed),
            subscriptions: self.inner.subscriptions.load(Ordering::Relaxed),
            topics,
            messages_sent: self.inner.messages_sent.load(Ordering::Relaxed),
            messages_dropped: self.inner.messages_dropped.load(Ordering::Relaxed),
            sessions_kicked: self.inner.sessions_kicked.load(Ordering::Relaxed),
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn publish_gauges(&self) {
        metrics::gauge!("stomp_sessions").set(self.inner.sessions.load(Ordering::Relaxed) as f64);
        metrics::gauge!("stomp_subscriptions")
            .set(self.inner.subscriptions.load(Ordering::Relaxed) as f64);
    }
}

/// Decrements a per-key session count, dropping the entry at zero (the table stays bounded
/// by the live sessions).
fn release<K: std::hash::Hash + Eq>(table: &mut HashMap<K, usize>, key: &K) {
    if let Some(count) = table.get_mut(key) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            table.remove(key);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    Topic(String),
    User(String),
}

/// A session's registration with the hub: its outbound queue plus its subscriptions.
/// Dropping it removes every route to the session.
pub struct HubSession {
    hub: Hub,
    shared: Arc<SessionShared>,
    rx: mpsc::Receiver<Outbound>,
    /// raw subscription id → route
    subscriptions: HashMap<String, Route>,
}

impl fmt::Debug for HubSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubSession")
            .field("id", &self.shared.id)
            .field("principal", &self.shared.principal())
            .field("subscriptions", &self.subscriptions.len())
            .finish()
    }
}

impl HubSession {
    /// The hub-assigned session id (unique for the process lifetime).
    #[must_use]
    pub fn id(&self) -> u64 {
        self.shared.id
    }

    /// The verified principal of this session (`None` while unauthenticated or anonymous).
    #[must_use]
    pub fn principal(&self) -> Option<&str> {
        self.shared.principal()
    }

    /// Whether the session has been admitted as a principal or as an anonymous spectator.
    #[must_use]
    pub fn is_authenticated(&self) -> bool {
        self.shared.identity.get().is_some()
    }

    /// Fixes who this session is — `principal` MUST be a verified identity, `None` an
    /// anonymous spectator — and charges the matching budget. Idempotent for the same
    /// identity; the identity can never change afterwards.
    ///
    /// # Errors
    /// [`AdmissionError::PerPrincipal`] / [`AdmissionError::AnonymousFull`] when the budget is
    /// spent; [`AdmissionError::IdentityConflict`] when the session already is someone else.
    pub fn authenticate(&self, principal: Option<&str>) -> Result<(), AdmissionError> {
        let config = self.hub.inner.config;
        let mut accounts = self.hub.accounts();
        if let Some(current) = self.shared.identity.get() {
            return match (current, principal) {
                (Identity::Anonymous, None) => Ok(()),
                (Identity::Principal(name), Some(wanted)) if &**name == wanted => Ok(()),
                _ => Err(AdmissionError::IdentityConflict),
            };
        }
        let identity = match principal {
            Some(name) => {
                let name: Arc<str> = Arc::from(name);
                let held = accounts.per_principal.entry(name.clone()).or_insert(0);
                if *held >= config.max_sessions_per_principal {
                    if *held == 0 {
                        accounts.per_principal.remove(&name);
                    }
                    return Err(AdmissionError::PerPrincipal);
                }
                *held += 1;
                Identity::Principal(name)
            }
            None => {
                if accounts.anonymous >= config.max_anonymous_sessions {
                    return Err(AdmissionError::AnonymousFull);
                }
                accounts.anonymous += 1;
                Identity::Anonymous
            }
        };
        // Set under the accounts lock: exactly one caller charges and sets.
        let _ = self.shared.identity.set(identity);
        Ok(())
    }

    /// Number of live subscriptions.
    #[must_use]
    pub fn subscription_count(&self) -> usize {
        self.subscriptions.len()
    }

    /// Subscribes to `destination`. A destination starting with `/user/` is a user queue
    /// (routed by this session's principal); anything else is an exact-match public topic.
    ///
    /// Authorization is the caller's job (the session asks the
    /// [`SubscriptionAuthorizer`](super::SubscriptionAuthorizer) first).
    ///
    /// # Errors
    /// See [`SubscribeError`].
    pub fn subscribe(&mut self, sub_id: &str, destination: &str) -> Result<(), SubscribeError> {
        if self.subscriptions.contains_key(sub_id) {
            return Err(SubscribeError::DuplicateId);
        }
        if self.subscriptions.len() >= self.hub.inner.config.max_subscriptions {
            return Err(SubscribeError::LimitReached);
        }
        let subscriber = Subscriber {
            session: self.shared.clone(),
            sub_id: Arc::from(escape_header(sub_id)),
        };
        let user_relative = destination
            .strip_prefix(USER_PREFIX)
            .filter(|rest| rest.starts_with('/'));
        let route = match user_relative {
            Some(relative) => {
                let principal = self.shared.principal().ok_or(SubscribeError::NoPrincipal)?;
                self.hub
                    .routes_mut()
                    .users
                    .entry(principal.to_owned())
                    .or_default()
                    .entry(relative.to_owned())
                    .or_default()
                    .push(subscriber);
                Route::User(relative.to_owned())
            }
            None => {
                self.hub
                    .routes_mut()
                    .topics
                    .entry(destination.to_owned())
                    .or_default()
                    .push(subscriber);
                Route::Topic(destination.to_owned())
            }
        };
        self.subscriptions.insert(sub_id.to_owned(), route);
        self.hub.inner.subscriptions.fetch_add(1, Ordering::Relaxed);
        self.hub.publish_gauges();
        Ok(())
    }

    /// Removes a subscription. Returns whether it existed.
    pub fn unsubscribe(&mut self, sub_id: &str) -> bool {
        let Some(route) = self.subscriptions.remove(sub_id) else {
            return false;
        };
        let escaped = escape_header(sub_id);
        let mut routes = self.hub.routes_mut();
        self.remove_route(&mut routes, &route, Some(&escaped));
        drop(routes);
        self.hub.inner.subscriptions.fetch_sub(1, Ordering::Relaxed);
        self.hub.publish_gauges();
        true
    }

    /// Removes this session's subscriber entries for `route` (one id, or all of them) and
    /// garbage-collects map entries that became empty.
    fn remove_route(&self, routes: &mut Routes, route: &Route, sub_id: Option<&str>) {
        let session_id = self.shared.id;
        let keep = |s: &Subscriber| {
            s.session.id != session_id || sub_id.is_some_and(|id| &*s.sub_id != id)
        };
        match route {
            Route::Topic(destination) => {
                if let Some(list) = routes.topics.get_mut(destination) {
                    list.retain(keep);
                    if list.is_empty() {
                        routes.topics.remove(destination);
                    }
                }
            }
            Route::User(relative) => {
                let Some(principal) = self.shared.principal() else {
                    return;
                };
                if let Some(destinations) = routes.users.get_mut(principal) {
                    if let Some(list) = destinations.get_mut(relative) {
                        list.retain(keep);
                        if list.is_empty() {
                            destinations.remove(relative);
                        }
                    }
                    if destinations.is_empty() {
                        routes.users.remove(principal);
                    }
                }
            }
        }
    }

    /// The next message queued for this session; `None` once the hub is gone.
    pub(crate) async fn recv(&mut self) -> Option<Outbound> {
        self.rx.recv().await
    }

    /// A token cancelled when the hub kicks this session.
    #[must_use]
    pub fn kick_token(&self) -> CancellationToken {
        self.shared.kick.clone()
    }

    /// Why the hub kicked this session, if it did.
    #[must_use]
    pub fn kick_reason(&self) -> Option<KickReason> {
        self.shared.kick_reason.get().copied()
    }
}

impl Drop for HubSession {
    fn drop(&mut self) {
        let count = self.subscriptions.len() as u64;
        if count > 0 {
            let mut routes = self.hub.routes_mut();
            for route in self.subscriptions.values() {
                self.remove_route(&mut routes, route, None);
            }
        }
        self.hub
            .inner
            .subscriptions
            .fetch_sub(count, Ordering::Relaxed);
        self.hub.inner.sessions.fetch_sub(1, Ordering::Relaxed);
        {
            let mut accounts = self.hub.accounts();
            if let Some(ip) = &self.shared.ip {
                release(&mut accounts.per_ip, ip);
            }
            match self.shared.identity.get() {
                Some(Identity::Principal(name)) => release(&mut accounts.per_principal, name),
                Some(Identity::Anonymous) => {
                    accounts.anonymous = accounts.anonymous.saturating_sub(1);
                }
                None => {}
            }
        }
        self.hub.publish_gauges();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub(queue: usize, max_drops: u32) -> Hub {
        Hub::new(HubConfig {
            session_queue_capacity: queue,
            max_consecutive_drops: max_drops,
            max_sessions: 4,
            max_subscriptions: 3,
            ..HubConfig::default()
        })
    }

    fn json(text: &'static str) -> Bytes {
        Bytes::from_static(text.as_bytes())
    }

    fn next_text(session: &mut HubSession) -> Option<String> {
        session.rx.try_recv().ok().map(Outbound::into_frame_text)
    }

    #[test]
    fn publish_fans_out_to_exact_destination_only() {
        let hub = hub(8, 4);
        let mut a = hub.register(None).unwrap();
        let mut b = hub.register(None).unwrap();
        a.subscribe("sub-0", "/topic/games/g1/ticks").unwrap();
        b.subscribe("s:1", "/topic/games/g1/ticks").unwrap();
        b.subscribe("other", "/topic/games/g2/ticks").unwrap();

        let outcome = hub.publish("/topic/games/g1/ticks", json(r#"{"tick":1}"#));
        assert_eq!(
            outcome,
            PublishOutcome {
                delivered: 2,
                dropped: 0
            }
        );

        let text = next_text(&mut a).unwrap();
        assert_eq!(
            text,
            "MESSAGE\nsubscription:sub-0\nmessage-id:1\ndestination:/topic/games/g1/ticks\n\
             content-type:application/json\ncontent-length:10\n\n{\"tick\":1}\0"
        );
        let text = next_text(&mut b).unwrap();
        assert!(
            text.starts_with("MESSAGE\nsubscription:s\\c1\n"),
            "id is header-escaped: {text}"
        );
        assert!(
            next_text(&mut b).is_none(),
            "the g2 subscription got nothing"
        );
        assert_eq!(
            hub.publish("/topic/games/g1", json("{}")).delivered,
            0,
            "no prefix matching"
        );
    }

    #[test]
    fn frames_produced_by_the_hub_parse_as_stomp() {
        use crate::stomp::frame::{Command, Decoded, Limits, decode};
        let hub = hub(8, 4);
        let mut a = hub.register(None).unwrap();
        a.subscribe("x:y", "/topic/t").unwrap();
        hub.publish("/topic/t", json(r#"{"k":"é"}"#));
        let text = next_text(&mut a).unwrap();
        let Decoded::Frame { frame, consumed } =
            decode(text.as_bytes(), &Limits::default()).unwrap()
        else {
            panic!("not a frame");
        };
        assert_eq!(consumed, text.len());
        assert_eq!(frame.command, Command::Message);
        assert_eq!(frame.get("subscription"), Some("x:y"));
        assert_eq!(frame.get("destination"), Some("/topic/t"));
        assert_eq!(&frame.body[..], r#"{"k":"é"}"#.as_bytes());
    }

    #[test]
    fn user_queue_reaches_only_the_matching_principal() {
        let hub = hub(8, 4);
        let mut alice = hub.register(Some("alice")).unwrap();
        let mut alice2 = hub.register(Some("alice")).unwrap();
        let mut bob = hub.register(Some("bob")).unwrap();
        let mut anon = hub.register(None).unwrap();
        alice.subscribe("v", "/user/queue/faction/f1/view").unwrap();
        alice2
            .subscribe("v", "/user/queue/faction/f1/view")
            .unwrap();
        // Even a (hypothetically un-gated) subscription by bob lands in *bob's* routing table.
        bob.subscribe("v", "/user/queue/faction/f1/view").unwrap();
        assert_eq!(
            anon.subscribe("v", "/user/queue/faction/f1/view"),
            Err(SubscribeError::NoPrincipal)
        );

        assert!(hub.has_user_subscriber("alice", "/queue/faction/f1/view"));
        assert!(!hub.has_user_subscriber("carol", "/queue/faction/f1/view"));
        let outcome = hub.publish_to_user("alice", "/queue/faction/f1/view", json("{}"));
        assert_eq!(outcome.delivered, 2);
        let text = next_text(&mut alice).unwrap();
        assert!(
            text.contains("\ndestination:/user/queue/faction/f1/view\n"),
            "{text}"
        );
        assert!(next_text(&mut alice2).is_some());
        assert!(next_text(&mut bob).is_none());
        assert!(next_text(&mut anon).is_none());
        assert_eq!(
            hub.publish_to_user("carol", "/queue/faction/f1/view", json("{}"))
                .delivered,
            0
        );
    }

    #[test]
    fn scoped_user_queue_reaches_only_sessions_of_that_match() {
        // One principal owns seat `f1` in two matches: each session must see only its match.
        let hub = hub(8, 4);
        let mut in_a = hub.register_scoped(Some("alice"), Some("game-a")).unwrap();
        let mut in_b = hub.register_scoped(Some("alice"), Some("game-b")).unwrap();
        let mut unbound = hub.register(Some("alice")).unwrap();
        let mut bob_a = hub.register_scoped(Some("bob"), Some("game-a")).unwrap();
        for s in [&mut in_a, &mut in_b, &mut unbound, &mut bob_a] {
            s.subscribe("v", "/user/queue/faction/f1/view").unwrap();
        }

        assert!(hub.has_user_subscriber_in("alice", "game-a", "/queue/faction/f1/view"));
        assert!(!hub.has_user_subscriber_in("alice", "game-c", "/queue/faction/f1/view"));
        let outcome =
            hub.publish_to_user_in("alice", "game-a", "/queue/faction/f1/view", json("{}"));
        assert_eq!(outcome.delivered, 1);
        let text = next_text(&mut in_a).unwrap();
        assert!(
            text.contains("\ndestination:/user/queue/faction/f1/view\n"),
            "{text}"
        );
        assert!(next_text(&mut in_b).is_none());
        assert!(next_text(&mut unbound).is_none());
        assert!(next_text(&mut bob_a).is_none());
        assert_eq!(
            hub.publish_to_user_in("alice", "game-c", "/queue/faction/f1/view", json("{}"))
                .delivered,
            0
        );
    }

    #[test]
    fn user_destinations_are_not_reachable_through_topic_publish() {
        let hub = hub(8, 4);
        let mut alice = hub.register(Some("alice")).unwrap();
        alice.subscribe("v", "/user/queue/faction/f1/view").unwrap();
        assert_eq!(
            hub.publish("/user/queue/faction/f1/view", json("{}"))
                .delivered,
            0
        );
        assert_eq!(
            hub.publish("/queue/faction/f1/view", json("{}")).delivered,
            0
        );
        assert!(next_text(&mut alice).is_none());
    }

    #[test]
    fn routes_are_garbage_collected() {
        let hub = hub(8, 4);
        let mut a = hub.register(Some("alice")).unwrap();
        let mut b = hub.register(None).unwrap();
        a.subscribe("1", "/topic/t").unwrap();
        a.subscribe("2", "/topic/t").unwrap();
        a.subscribe("3", "/user/queue/q").unwrap();
        b.subscribe("1", "/topic/t").unwrap();
        assert_eq!(hub.subscriber_count("/topic/t"), 3);
        assert_eq!(hub.stats().subscriptions, 4);

        assert!(a.unsubscribe("1"));
        assert!(!a.unsubscribe("1"), "already gone");
        assert_eq!(hub.subscriber_count("/topic/t"), 2);
        drop(b);
        assert_eq!(hub.subscriber_count("/topic/t"), 1);
        drop(a);
        let stats = hub.stats();
        assert_eq!(
            (stats.sessions, stats.subscriptions, stats.topics),
            (0, 0, 0)
        );
        assert!(hub.routes().topics.is_empty());
        assert!(hub.routes().users.is_empty());
    }

    #[test]
    fn subscription_limits() {
        let hub = hub(8, 4);
        let mut a = hub.register(None).unwrap();
        a.subscribe("1", "/topic/a").unwrap();
        assert_eq!(
            a.subscribe("1", "/topic/b"),
            Err(SubscribeError::DuplicateId)
        );
        a.subscribe("2", "/topic/b").unwrap();
        a.subscribe("3", "/topic/c").unwrap();
        assert_eq!(
            a.subscribe("4", "/topic/d"),
            Err(SubscribeError::LimitReached)
        );
        assert_eq!(a.subscription_count(), 3);
    }

    #[test]
    fn admission_is_bounded_per_address_per_principal_and_for_anonymous_sessions() {
        let hub = Hub::new(HubConfig {
            max_sessions: 100,
            max_sessions_per_ip: 2,
            max_sessions_per_principal: 2,
            max_anonymous_sessions: 3,
            ..HubConfig::default()
        });
        let ip = |last: u8| Some(IpAddr::from([203, 0, 113, last]));

        // One address cannot hold more than its share, authenticated or not.
        let a1 = hub.admit(ip(1), None).unwrap();
        let _a2 = hub.admit(ip(1), None).unwrap();
        assert_eq!(hub.admit(ip(1), None).err(), Some(AdmissionError::PerIp));
        assert!(
            hub.admit(ip(2), None).is_ok(),
            "other addresses are unaffected"
        );
        drop(a1);
        let a3 = hub.admit(ip(1), None).expect("the share returns on drop");

        // One principal cannot hold more than its share, whatever the address.
        let alice: Vec<_> = (10..12)
            .map(|i| {
                let session = hub.admit(ip(i), None).unwrap();
                session.authenticate(Some("alice")).unwrap();
                session
            })
            .collect();
        let third = hub.admit(ip(12), None).unwrap();
        assert_eq!(
            third.authenticate(Some("alice")),
            Err(AdmissionError::PerPrincipal)
        );
        assert!(!third.is_authenticated());
        third.authenticate(Some("bob")).expect("another principal");

        // The anonymous pool is separate and smaller: filling it never blocks a sign-in.
        let anonymous: Vec<_> = (20..23)
            .map(|i| {
                let session = hub.admit(ip(i), None).unwrap();
                session.authenticate(None).unwrap();
                session
            })
            .collect();
        let overflow = hub.admit(ip(23), None).unwrap();
        assert_eq!(
            overflow.authenticate(None),
            Err(AdmissionError::AnonymousFull)
        );
        overflow
            .authenticate(Some("carol"))
            .expect("signed-in still fits");
        drop(anonymous);
        a3.authenticate(None).expect("the pool drains on drop");

        // An identity is fixed once.
        assert_eq!(alice[0].authenticate(Some("alice")), Ok(()));
        assert_eq!(
            alice[0].authenticate(Some("mallory")),
            Err(AdmissionError::IdentityConflict)
        );
        assert_eq!(
            alice[0].authenticate(None),
            Err(AdmissionError::IdentityConflict)
        );
        assert_eq!(alice[0].principal(), Some("alice"));

        drop((alice, third, overflow, a3, _a2));
        let accounts = hub.accounts();
        assert_eq!(accounts.anonymous, 0);
        assert!(
            accounts.per_principal.is_empty(),
            "no entry outlives its sessions"
        );
    }

    #[test]
    fn an_unauthenticated_session_cannot_reach_a_user_queue() {
        let hub = hub(8, 4);
        let mut pending = hub.admit(None, Some("g")).unwrap();
        assert_eq!(
            pending.subscribe("1", "/user/queue/faction/f/view"),
            Err(SubscribeError::NoPrincipal)
        );
        pending.authenticate(Some("alice")).unwrap();
        pending
            .subscribe("1", "/user/queue/faction/f/view")
            .unwrap();
        assert!(hub.has_user_subscriber("alice", "/queue/faction/f/view"));
    }

    #[test]
    fn session_limit() {
        let hub = hub(8, 4);
        let held: Vec<_> = (0..4).map(|_| hub.register(None).unwrap()).collect();
        assert!(hub.register(None).is_err());
        drop(held);
        assert!(hub.register(None).is_ok());
    }

    #[test]
    fn slow_consumer_drops_then_gets_kicked_and_publisher_never_blocks() {
        let hub = hub(2, 3);
        let mut slow = hub.register(None).unwrap();
        let mut fast = hub.register(None).unwrap();
        slow.subscribe("s", "/topic/t").unwrap();
        fast.subscribe("f", "/topic/t").unwrap();

        for i in 0..2 {
            assert_eq!(
                hub.publish("/topic/t", json("{}")).delivered,
                2,
                "publish {i}"
            );
            assert!(next_text(&mut fast).is_some());
        }
        // The slow queue (capacity 2) is now full.
        for strike in 1..=3 {
            let outcome = hub.publish("/topic/t", json("{}"));
            assert_eq!(
                outcome,
                PublishOutcome {
                    delivered: 1,
                    dropped: 1
                }
            );
            assert!(next_text(&mut fast).is_some());
            assert_eq!(
                slow.kick_token().is_cancelled(),
                strike == 3,
                "strike {strike}"
            );
        }
        assert_eq!(slow.kick_reason(), Some(KickReason::SlowConsumer));
        assert_eq!(fast.kick_reason(), None);
        let stats = hub.stats();
        assert_eq!((stats.messages_dropped, stats.sessions_kicked), (3, 1));
    }

    #[test]
    fn draining_resets_the_strike_counter() {
        let hub = hub(1, 2);
        let mut s = hub.register(None).unwrap();
        s.subscribe("s", "/topic/t").unwrap();
        for _ in 0..5 {
            assert_eq!(hub.publish("/topic/t", json("{}")).delivered, 1);
            assert_eq!(hub.publish("/topic/t", json("{}")).dropped, 1);
            assert!(next_text(&mut s).is_some(), "the client catches up");
        }
        assert!(!s.kick_token().is_cancelled(), "never two strikes in a row");
    }

    #[test]
    fn reliable_delivery_kicks_on_the_first_miss() {
        let hub = hub(1, 100);
        let s = {
            let mut s = hub.register(None).unwrap();
            s.subscribe("s", "/topic/e").unwrap();
            s
        };
        assert_eq!(
            hub.publish_with("/topic/e", json("{}"), Delivery::Reliable)
                .delivered,
            1
        );
        assert_eq!(
            hub.publish_with("/topic/e", json("{}"), Delivery::Reliable)
                .dropped,
            1
        );
        assert!(s.kick_token().is_cancelled());
    }

    #[test]
    fn non_utf8_payload_is_refused() {
        let hub = hub(8, 4);
        let mut a = hub.register(None).unwrap();
        a.subscribe("1", "/topic/t").unwrap();
        let outcome = hub.publish("/topic/t", Bytes::from_static(&[0xff, 0xfe]));
        assert_eq!(outcome, PublishOutcome::default());
        assert!(next_text(&mut a).is_none());
    }
}
