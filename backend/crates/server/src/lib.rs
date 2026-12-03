//! Stellar Compact server foundation: configuration, telemetry, RFC 9457 errors, JWT auth,
//! the STOMP-over-WebSocket live stream and the axum router/runtime they plug into.
//!
//! See `docs/architecture/04-rust-backend.md` §4. Game-specific REST handlers and the match
//! actor build on the seams exposed here:
//!
//! * [`app::AppState`] — shared state (add fields + builder setters);
//! * [`http::api_routes`] / [`http::build_router_with`] — where REST routes are mounted;
//! * [`matches`] — the match service: store, actors, seats, replay and the game REST API;
//! * [`tiles`] — the galaxy tile service ([`tiles::TileCache`], [`tiles::ActiveSystemIndex`]);
//! * [`stomp::Hub`] — `publish` / `publish_to_user` for the live stream;
//! * [`stomp::SubscriptionAuthorizer`], [`stomp::AppMessageHandler`],
//!   [`ownership::OwnershipRegistry`], [`health::ReadinessCheck`] — traits to implement.

#![forbid(unsafe_code)]

pub mod app;
pub mod auth;
pub mod clock;
pub mod config;
pub mod error;
pub mod extract;
pub mod health;
pub mod http;
pub mod matches;
pub mod net;
pub mod ownership;
pub mod profiles;
pub mod ratelimit;
pub mod stomp;
pub mod telemetry;
pub mod tiles;

pub use app::AppState;
pub use config::Settings;
pub use error::ApiError;
