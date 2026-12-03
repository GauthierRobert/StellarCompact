//! HTTP handlers for the galaxy tile service.

use std::sync::Arc;

use axum::{
    extract::State,
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::{Deserialize, Serialize};
use stellar_galaxy::{GalaxyShape, GameSeed, Planet, SpectralClass, StarId, TileAddress, system};

use super::{
    cache::{TileCache, TileCacheError},
    encoding::Encoding,
    etag::ResourceTag,
    payload::{SCHEMA_VERSION, unsigned_decimal},
    prebake::{self, WorldRegion},
};
use crate::{
    auth::RequireAdmin,
    config::Settings,
    error::ApiError,
    extract::{ApiJson, ApiPath, ApiQuery},
};

/// Procedural content never changes for a seed: cache it for a year, everywhere.
const IMMUTABLE: HeaderValue = HeaderValue::from_static("public, max-age=31536000, immutable");
const NO_STORE: HeaderValue = HeaderValue::from_static("no-store");
const ACCEPT_ENCODING: HeaderValue = HeaderValue::from_static("accept-encoding");
const JSON: HeaderValue = HeaderValue::from_static("application/json");

/// Schema version of the system-detail payload (an input of its ETag).
pub const SYSTEM_SCHEMA_VERSION: u32 = 1;

/// Parses a path segment that must be the canonical decimal form of `T`: no `+`, no leading
/// zeros, no `-0`. One spelling per value keeps one cache key (and one CDN object) per tile.
fn canonical<T: std::str::FromStr + ToString>(segment: &str) -> Option<T> {
    segment
        .parse::<T>()
        .ok()
        .filter(|value| value.to_string() == segment)
}

/// `gameSeed`: a signed 64-bit decimal. It arrives as text, so the full range is exact — a
/// client must keep it a string too (a JavaScript number is only exact up to 2^53).
fn parse_seed(segment: &str) -> Result<GameSeed, ApiError> {
    canonical::<i64>(segment).map(GameSeed::new).ok_or_else(|| {
        ApiError::bad_request("gameSeed must be a signed 64-bit integer in canonical decimal form")
    })
}

fn parse_address(level: &str, x: &str, y: &str) -> Result<TileAddress, ApiError> {
    let out_of_range = || {
        ApiError::bad_request(format!(
            "tile address out of range: level={level} x={x} y={y}"
        ))
    };
    let (Some(level), Some(x), Some(y)) = (
        canonical::<u32>(level),
        canonical::<u64>(x),
        canonical::<u64>(y),
    ) else {
        return Err(out_of_range());
    };
    TileAddress::new(level, x, y).map_err(|_| out_of_range())
}

/// `?shape=`: the galaxy size class. Absent means `small` (the original URL space, unchanged);
/// otherwise it must be the exact lower-case wire name, so each tile keeps one spelling.
fn parse_shape(shape: Option<&str>) -> Result<GalaxyShape, ApiError> {
    match shape {
        None => Ok(GalaxyShape::SMALL),
        Some(name) => GalaxyShape::from_name(name)
            .filter(|shape| shape.name() == name)
            .ok_or_else(|| {
                ApiError::bad_request("shape must be one of: small, medium, large, colossal")
            }),
    }
}

/// Query of the tile endpoint.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct TileQuery {
    shape: Option<String>,
}

/// The validators and caching headers every representation of an immutable resource carries.
fn immutable_headers(
    tag: ResourceTag,
    encoding: Encoding,
) -> [(header::HeaderName, HeaderValue); 3] {
    [
        (header::ETAG, tag.header_value(encoding)),
        (header::CACHE_CONTROL, IMMUTABLE),
        (header::VARY, ACCEPT_ENCODING),
    ]
}

/// `503` + `Retry-After`: the pending-generation bound is reached (`tiles.max_pending_generations`).
fn refuse(settings: &Settings, error: TileCacheError) -> Result<Response, ApiError> {
    match error {
        TileCacheError::Busy => Ok(crate::http::with_retry_after(
            ApiError::unavailable("the tile service is busy; retry shortly").into_response(),
            settings.tiles.busy_retry_after,
        )),
        TileCacheError::Generation(_) | TileCacheError::Interrupted => {
            Err(ApiError::internal(error))
        }
    }
}

/// `GET|HEAD /api/galaxy/{gameSeed}/tile/{level}/{x}/{y}[?shape=]` → `200` tile | `304`.
///
/// A conditional request that matches is answered from the address alone — the tile is
/// neither generated nor looked up. Otherwise the body comes from the [`TileCache`] already
/// serialised and compressed in the coding negotiated from `Accept-Encoding`.
pub(super) async fn tile(
    State(cache): State<TileCache>,
    State(settings): State<Arc<Settings>>,
    ApiPath((seed, level, x, y)): ApiPath<(String, String, String, String)>,
    ApiQuery(query): ApiQuery<TileQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let seed = parse_seed(&seed)?;
    let shape = parse_shape(query.shape.as_deref())?;
    let address = parse_address(&level, &x, &y)?;
    let tag = ResourceTag::tile_in(seed, shape, address, SCHEMA_VERSION);
    let encoding = Encoding::negotiate(&headers);

    if tag.matches_if_none_match(&headers) {
        return Ok((StatusCode::NOT_MODIFIED, immutable_headers(tag, encoding)).into_response());
    }

    let body = match cache.get_in(seed, shape, address).await {
        Ok(body) => body.bytes(encoding),
        Err(error) => return refuse(&settings, error),
    };
    metrics::counter!("tile_bytes_served_total", "encoding" => encoding.label())
        .increment(body.len() as u64);

    let mut response = (immutable_headers(tag, encoding), body).into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, JSON);
    if let Some(coding) = encoding.header_value() {
        // Marks the body as already encoded: the compression layer leaves it alone.
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, coding);
    }
    Ok(response)
}

/// Query of the pre-bake endpoint: a fine level and the active region's world bbox.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PrebakeQuery {
    shape: Option<String>,
    level: u32,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

/// How many tiles a pre-bake warmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrebakeResult {
    /// Aggregate tiles warmed (always every coarse tile).
    pub coarse_tiles: usize,
    /// Fine tiles warmed over the active region.
    pub active_tiles: usize,
    /// Their sum.
    pub total_tiles: usize,
}

/// `POST /api/galaxy/{gameSeed}/prebake?level=&minX=&minY=&maxX=&maxY=[&shape=]` → [`PrebakeResult`].
///
/// An operations endpoint (it spends CPU and cache capacity on request), so it requires an
/// operator: a principal listed in `auth.admin_principals` (`403` for anyone else).
pub(super) async fn prebake(
    State(cache): State<TileCache>,
    State(settings): State<Arc<Settings>>,
    RequireAdmin(_principal): RequireAdmin,
    ApiPath(seed): ApiPath<String>,
    ApiQuery(query): ApiQuery<PrebakeQuery>,
) -> Result<Response, ApiError> {
    let seed = parse_seed(&seed)?;
    let shape = parse_shape(query.shape.as_deref())?;
    let PrebakeQuery {
        shape: _,
        level,
        min_x,
        min_y,
        max_x,
        max_y,
    } = query;
    if ![min_x, min_y, max_x, max_y].iter().all(|v| v.is_finite()) {
        return Err(ApiError::bad_request(
            "minX, minY, maxX and maxY must be finite numbers",
        ));
    }
    let region = WorldRegion {
        min_x,
        min_y,
        max_x,
        max_y,
    };
    let active = prebake::active_region_tiles_in(shape, level, region)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let coarse = prebake::coarse_tiles_in(shape);

    let coarse_tiles = match prebake::warm_in(&cache, seed, shape, &coarse).await {
        Ok(count) => count,
        Err(error) => return refuse(&settings, error),
    };
    let active_tiles = match prebake::warm_in(&cache, seed, shape, &active).await {
        Ok(count) => count,
        Err(error) => return refuse(&settings, error),
    };
    let result = PrebakeResult {
        coarse_tiles,
        active_tiles,
        total_tiles: coarse_tiles + active_tiles,
    };
    Ok(([(header::CACHE_CONTROL, NO_STORE)], ApiJson(result)).into_response())
}

/// The procedural detail of one star system.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemDetail {
    /// The star id, as its unsigned decimal string (a tile star's `localId`).
    #[serde(serialize_with = "unsigned_decimal")]
    pub system_id: StarId,
    /// Morgan-Keenan class.
    pub spectral: SpectralClass,
    /// Relative luminosity.
    pub brightness: f64,
    /// Relative stellar radius.
    pub size: f64,
    /// Planet roster, innermost first.
    pub planets: Vec<Planet>,
    /// [`SYSTEM_SCHEMA_VERSION`].
    pub schema_version: u32,
}

/// `GET|HEAD /api/galaxy/{gameSeed}/system/{systemId}` → `200` [`SystemDetail`] | `304`.
///
/// The detail is a pure function of `(gameSeed, systemId)`, so it is immutable and carries no
/// live state. A star id is a one-way hash of its placement, so whether an id belongs to a
/// star that actually exists cannot be checked without its position: every 64-bit id yields
/// a well-defined system, and only ids taken from a tile's `localId` are meaningful.
pub(super) async fn system_detail(
    ApiPath((seed, system_id)): ApiPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let seed = parse_seed(&seed)?;
    let star = canonical::<u64>(&system_id)
        .map(StarId::from_bits)
        .ok_or_else(|| {
            ApiError::bad_request(
                "systemId must be an unsigned 64-bit integer in canonical decimal form",
            )
        })?;
    let tag = ResourceTag::system(seed, star, SYSTEM_SCHEMA_VERSION);
    // The body is small and left to the compression layer, so there is one representation.
    let caching = immutable_headers(tag, Encoding::Identity);

    if tag.matches_if_none_match(&headers) {
        return Ok((StatusCode::NOT_MODIFIED, caching).into_response());
    }

    // Microseconds of arithmetic for at most eight planets: cheaper than a hop to the
    // blocking pool.
    let generated = system::generate(seed, star);
    let detail = SystemDetail {
        system_id: generated.system_id,
        spectral: generated.spectral,
        brightness: generated.brightness,
        size: generated.size,
        planets: generated.planets,
        schema_version: SYSTEM_SCHEMA_VERSION,
    };
    let body = serde_json::to_vec(&detail).map_err(ApiError::internal)?;
    let mut response = (caching, Bytes::from(body)).into_response();
    response.headers_mut().insert(header::CONTENT_TYPE, JSON);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_decimal_segments() {
        assert_eq!(canonical::<i64>("0"), Some(0));
        assert_eq!(canonical::<i64>("-42"), Some(-42));
        assert_eq!(canonical::<i64>("9223372036854775807"), Some(i64::MAX));
        assert_eq!(canonical::<i64>("-9223372036854775808"), Some(i64::MIN));
        assert_eq!(canonical::<u64>("18446744073709551615"), Some(u64::MAX));
        for bad in [
            "",
            "+1",
            "01",
            "-0",
            " 1",
            "1 ",
            "1.0",
            "1e3",
            "0x10",
            "abc",
            "9223372036854775808",
        ] {
            assert_eq!(canonical::<i64>(bad), None, "{bad:?}");
        }
        assert_eq!(canonical::<u64>("-1"), None);
        assert_eq!(canonical::<u32>("4294967296"), None);
    }

    #[test]
    fn addresses_are_validated() {
        assert!(parse_address("0", "0", "0").is_ok());
        assert!(parse_address("1", "1", "1").is_ok());
        assert!(parse_address("20", "1048575", "1048575").is_ok());
        for (level, x, y) in [
            ("-1", "0", "0"),
            ("21", "0", "0"),
            ("99", "0", "0"),
            ("1", "2", "0"),
            ("1", "0", "2"),
            ("1", "-1", "0"),
            ("01", "0", "0"),
            ("x", "0", "0"),
        ] {
            assert!(
                matches!(parse_address(level, x, y), Err(ApiError::BadRequest(_))),
                "{level}/{x}/{y}"
            );
        }
    }
}
