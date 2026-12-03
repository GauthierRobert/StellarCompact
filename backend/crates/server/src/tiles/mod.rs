//! The galaxy tile service: immutable, procedural LOD tiles served like a slippy map
//! (`docs/architecture/02-galaxy-scale.md`, `docs/specs/rest-api.md` "Galaxy tiles").
//!
//! | Route (under `/api`) | |
//! |---|---|
//! | `GET /galaxy/{gameSeed}/tile/{level}/{x}/{y}` | the tile: `200` or `304`, `immutable` |
//! | `POST /galaxy/{gameSeed}/prebake` | warm the common views (authenticated) |
//! | `GET /galaxy/{gameSeed}/system/{systemId}` | procedural system detail, `immutable` |
//!
//! A tile body is a pure function of `(gameSeed, level, x, y, schemaVersion)` and nothing
//! else — see [`ActiveSystemIndex`] for why live state stays out of it. That is what lets
//! [`TileCache`] hold the encoded bytes and lets browsers and CDNs keep them for a year.
//!
//! Metrics: `tile_cache_hits_total`, `tile_cache_misses_total`, `tile_cache_evictions_total`,
//! `tile_generation_duration_seconds` (generate + serialise + compress) and
//! `tile_bytes_served_total{encoding}`.

use axum::{
    Router,
    routing::{get, post},
};

use crate::app::AppState;

pub mod active;
pub mod cache;
pub mod encoding;
pub mod etag;
pub mod generator;
mod handlers;
pub mod payload;
pub mod prebake;

pub use active::{ActiveSystemIndex, NoActiveSystems};
pub use cache::{TileBody, TileCache, TileCacheError};
pub use encoding::Encoding;
pub use etag::ResourceTag;
pub use handlers::{PrebakeResult, SYSTEM_SCHEMA_VERSION, SystemDetail};
pub use payload::{SCHEMA_VERSION, TilePayload};

/// The tile service routes, relative to `/api`.
///
/// The first segment after `/galaxy` is a single parameter on every route here; siblings
/// added elsewhere under `/galaxy/{..}/` (the overlay) only need a different literal next.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/galaxy/{gameSeed}/tile/{level}/{x}/{y}",
            get(handlers::tile),
        )
        .route("/galaxy/{gameSeed}/prebake", post(handlers::prebake))
        .route(
            "/galaxy/{gameSeed}/system/{systemId}",
            get(handlers::system_detail),
        )
}
