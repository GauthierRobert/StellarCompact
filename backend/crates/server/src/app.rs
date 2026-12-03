//! Shared application state.

use std::sync::Arc;

use axum::extract::FromRef;
use metrics_exporter_prometheus::PrometheusHandle;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    auth::JwtService,
    clock::{Clock, SystemClock},
    config::{ConfigError, Settings},
    health::Readiness,
    matches::{
        AgentRuntime, Deps, MatchService, MatchStore, MemoryStore,
        live::{MatchSubscriptionAuthorizer, SpectateHandler, active_index},
    },
    ownership::{InMemoryOwnershipRegistry, OwnershipLookup, OwnershipRegistry},
    stomp::{AppMessageHandler, DefaultSubscriptionPolicy, Hub, HubConfig, SubscriptionAuthorizer},
    telemetry,
    tiles::{ActiveSystemIndex, TileCache},
};

/// Everything handlers and background tasks share. Cloning is cheap: every field is an `Arc`
/// (or an `Arc`-backed handle).
///
/// **Extending:** add a field here (e.g. `pub matches: Arc<dyn MatchService>`), a matching
/// setter on [`AppStateBuilder`] with a default in [`AppStateBuilder::build`], and — if
/// handlers should extract it with `State<T>` — a `FromRef` impl next to the ones below.
#[derive(Debug, Clone)]
pub struct AppState {
    /// Validated configuration.
    pub settings: Arc<Settings>,
    /// Wall clock (server edge only; never an engine input).
    pub clock: Arc<dyn Clock>,
    /// JWT mint/verify.
    pub jwt: Arc<JwtService>,
    /// The live-stream broker: `hub.publish(..)`, `hub.publish_to_user(..)`.
    pub hub: Hub,
    /// Seat ownership (bound by the faction-config flow, read by the subscription gate).
    pub ownership: Arc<dyn OwnershipRegistry>,
    /// The SUBSCRIBE gate.
    pub authorizer: Arc<dyn SubscriptionAuthorizer>,
    /// Handler for client `SEND /app/...` frames.
    pub app_messages: Arc<dyn AppMessageHandler>,
    /// Readiness checks behind `/readyz`.
    pub readiness: Readiness,
    /// Cancelled once on shutdown; every long-lived task must watch it.
    pub shutdown: CancellationToken,
    /// Tracks live STOMP session tasks so shutdown can wait for them.
    pub sessions: TaskTracker,
    /// Renders `/metrics`.
    pub metrics: PrometheusHandle,
    /// The generate-on-miss galaxy tile cache (bounded by `tiles.cache_capacity`).
    pub tiles: TileCache,
    /// Which procedural stars are live systems. Supplied by the match service; never an
    /// input of a cached tile body (see [`ActiveSystemIndex`]).
    pub active_systems: Arc<dyn ActiveSystemIndex>,
    /// The match service: registry of live matches over the [`MatchStore`].
    pub matches: MatchService,
}

impl AppState {
    /// State with every default collaborator.
    ///
    /// # Errors
    /// [`ConfigError`] when `settings` do not validate.
    pub fn new(settings: Settings) -> Result<Self, ConfigError> {
        Self::builder(settings).build()
    }

    /// Starts a builder (override the clock, registry, authorizer, …).
    #[must_use]
    pub fn builder(settings: Settings) -> AppStateBuilder {
        AppStateBuilder {
            settings,
            clock: None,
            ownership: None,
            authorizer: None,
            app_messages: None,
            shutdown: None,
            tiles: None,
            active_systems: None,
            store: None,
            agents: None,
        }
    }
}

/// Builder for [`AppState`].
#[derive(Debug)]
pub struct AppStateBuilder {
    settings: Settings,
    clock: Option<Arc<dyn Clock>>,
    ownership: Option<Arc<dyn OwnershipRegistry>>,
    authorizer: Option<Arc<dyn SubscriptionAuthorizer>>,
    app_messages: Option<Arc<dyn AppMessageHandler>>,
    shutdown: Option<CancellationToken>,
    tiles: Option<TileCache>,
    active_systems: Option<Arc<dyn ActiveSystemIndex>>,
    store: Option<Arc<dyn MatchStore>>,
    agents: Option<AgentRuntime>,
}

impl AppStateBuilder {
    /// Overrides the clock (tests).
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Overrides the ownership registry (default: in-memory).
    #[must_use]
    pub fn ownership(mut self, ownership: Arc<dyn OwnershipRegistry>) -> Self {
        self.ownership = Some(ownership);
        self
    }

    /// Overrides the subscription gate (default: [`DefaultSubscriptionPolicy`] over the
    /// ownership registry).
    #[must_use]
    pub fn authorizer(mut self, authorizer: Arc<dyn SubscriptionAuthorizer>) -> Self {
        self.authorizer = Some(authorizer);
        self
    }

    /// Sets the handler for client `SEND /app/...` frames (default: accept and ignore).
    #[must_use]
    pub fn app_messages(mut self, handler: Arc<dyn AppMessageHandler>) -> Self {
        self.app_messages = Some(handler);
        self
    }

    /// Shares an existing shutdown token (default: a fresh one).
    #[must_use]
    pub fn shutdown(mut self, token: CancellationToken) -> Self {
        self.shutdown = Some(token);
        self
    }

    /// Overrides the tile cache (default: a procedural cache of `tiles.cache_capacity`).
    #[must_use]
    pub fn tiles(mut self, tiles: TileCache) -> Self {
        self.tiles = Some(tiles);
        self
    }

    /// Sets the active-system index (default: nothing promoted).
    #[must_use]
    pub fn active_systems(mut self, index: Arc<dyn ActiveSystemIndex>) -> Self {
        self.active_systems = Some(index);
        self
    }

    /// Sets the match store (default: a bounded [`MemoryStore`]).
    #[must_use]
    pub fn store(mut self, store: Arc<dyn MatchStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// Sets the model runtime of LLM seats (default: built from `settings.agent`).
    #[must_use]
    pub fn agents(mut self, agents: AgentRuntime) -> Self {
        self.agents = Some(agents);
        self
    }

    /// Validates the settings and assembles the state.
    ///
    /// # Errors
    /// [`ConfigError`] when the settings do not validate.
    pub fn build(self) -> Result<AppState, ConfigError> {
        self.settings.validate()?;
        let clock = self.clock.unwrap_or_else(|| Arc::new(SystemClock));
        let jwt = Arc::new(JwtService::from_settings(
            &self.settings.auth,
            clock.clone(),
        )?);
        let stomp = &self.settings.stomp;
        let hub = Hub::new(HubConfig {
            session_queue_capacity: stomp.session_queue_capacity,
            max_consecutive_drops: stomp.max_consecutive_drops,
            max_sessions: stomp.max_sessions,
            max_subscriptions: stomp.max_subscriptions,
            max_sessions_per_ip: stomp.max_sessions_per_ip,
            max_sessions_per_principal: stomp.max_sessions_per_principal,
            max_anonymous_sessions: stomp.max_anonymous_sessions,
        });
        let ownership = self
            .ownership
            .unwrap_or_else(|| Arc::new(InMemoryOwnershipRegistry::new()));
        let shutdown = self.shutdown.unwrap_or_default();
        let settings = Arc::new(self.settings);
        let store = self.store.unwrap_or_else(|| {
            Arc::new(MemoryStore::new(
                settings.matches.memory_store_max_games,
                settings.matches.keyframe_interval,
            ))
        });
        let agents = match self.agents {
            Some(agents) => agents,
            None => AgentRuntime::from_settings(&settings.agent)?,
        };
        let matches = MatchService::new(Deps {
            settings: settings.clone(),
            store,
            hub: hub.clone(),
            ownership: ownership.clone(),
            clock: clock.clone(),
            agents,
            shutdown: shutdown.clone(),
        });
        let authorizer = self.authorizer.unwrap_or_else(|| {
            let lookup: Arc<dyn OwnershipLookup> = ownership.clone();
            Arc::new(MatchSubscriptionAuthorizer::new(
                matches.clone(),
                DefaultSubscriptionPolicy::new(lookup),
            ))
        });
        let tiles = self.tiles.unwrap_or_else(|| {
            TileCache::new(settings.tiles.cache_capacity)
                .with_max_pending(settings.tiles.max_pending_generations)
        });
        Ok(AppState {
            tiles,
            active_systems: self
                .active_systems
                .unwrap_or_else(|| active_index(&matches)),
            matches,
            settings,
            clock,
            jwt,
            hub,
            ownership,
            authorizer,
            app_messages: self
                .app_messages
                .unwrap_or_else(|| Arc::new(SpectateHandler)),
            readiness: Readiness::default(),
            shutdown,
            sessions: TaskTracker::new(),
            metrics: telemetry::metrics_handle(),
        })
    }
}

impl FromRef<AppState> for MatchService {
    fn from_ref(state: &AppState) -> Self {
        state.matches.clone()
    }
}

impl FromRef<AppState> for Arc<Settings> {
    fn from_ref(state: &AppState) -> Self {
        state.settings.clone()
    }
}

impl FromRef<AppState> for Arc<JwtService> {
    fn from_ref(state: &AppState) -> Self {
        state.jwt.clone()
    }
}

impl FromRef<AppState> for Hub {
    fn from_ref(state: &AppState) -> Self {
        state.hub.clone()
    }
}

impl FromRef<AppState> for Arc<dyn OwnershipRegistry> {
    fn from_ref(state: &AppState) -> Self {
        state.ownership.clone()
    }
}

impl FromRef<AppState> for TileCache {
    fn from_ref(state: &AppState) -> Self {
        state.tiles.clone()
    }
}

impl FromRef<AppState> for Arc<dyn ActiveSystemIndex> {
    fn from_ref(state: &AppState) -> Self {
        state.active_systems.clone()
    }
}

impl FromRef<AppState> for Arc<dyn Clock> {
    fn from_ref(state: &AppState) -> Self {
        state.clock.clone()
    }
}
