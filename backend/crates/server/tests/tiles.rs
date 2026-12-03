//! Router-level tests of the galaxy tile service: tiles (200/304/400, caching headers,
//! content-coding negotiation, determinism), pre-bake and system detail.

mod common;

use std::io::Read;

use axum::{Router, body::Body};
use common::test_settings;
use http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use stellar_galaxy::{GalaxyShape, GameSeed, StarId, TileAddress};
use stellar_server::{
    AppState, Settings,
    http::{build_router, build_router_with},
    tiles::{Encoding, ResourceTag, SCHEMA_VERSION, generator},
};
use tower::ServiceExt;

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

struct App {
    router: Router,
    state: AppState,
}

fn app_with(customize: impl FnOnce(&mut Settings)) -> App {
    let mut settings = test_settings();
    customize(&mut settings);
    let state = AppState::new(settings).expect("valid test settings");
    App {
        router: build_router(state.clone()),
        state,
    }
}

fn app() -> App {
    app_with(|_| {})
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "body is not JSON ({e}): {:?}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn etag(&self) -> String {
        self.header("etag").expect("ETag").to_owned()
    }

    /// Asserts an RFC 9457 problem document with `status`.
    fn assert_problem(&self, status: StatusCode) {
        assert_eq!(
            self.status,
            status,
            "{:?}",
            String::from_utf8_lossy(&self.body)
        );
        assert_eq!(
            self.header("content-type"),
            Some("application/problem+json")
        );
        assert_eq!(self.json()["status"], status.as_u16());
        assert_eq!(self.header("cache-control"), Some("no-store"));
    }

    /// Asserts the headers every representation of an immutable resource carries.
    fn assert_immutable(&self) {
        assert_eq!(self.header("cache-control"), Some(IMMUTABLE));
        assert_eq!(self.header("vary"), Some("accept-encoding"));
        let etag = self.etag();
        assert!(
            etag.len() > 2 && etag.starts_with('"') && etag.ends_with('"'),
            "strong, quoted: {etag}"
        );
    }
}

impl App {
    async fn send(&self, request: Request<Body>) -> Reply {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("infallible");
        let (parts, body) = response.into_parts();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.expect("body").to_bytes().to_vec(),
        }
    }

    async fn request(&self, method: Method, path: &str, headers: &[(&str, &str)]) -> Reply {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.send(request.body(Body::empty()).expect("request"))
            .await
    }

    async fn get(&self, path: &str) -> Reply {
        self.request(Method::GET, path, &[]).await
    }

    async fn get_with(&self, path: &str, headers: &[(&str, &str)]) -> Reply {
        self.request(Method::GET, path, headers).await
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.state.jwt.mint("ops").expect("mint").token)
    }
}

fn address(level: u32, x: u64, y: u64) -> TileAddress {
    TileAddress::new(level, x, y).expect("valid test address")
}

fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_end(&mut out)
        .expect("valid gzip");
    out
}

fn unbrotli(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    brotli::Decompressor::new(bytes, 4096)
        .read_to_end(&mut out)
        .expect("valid brotli");
    out
}

// ---- tiles: payload -------------------------------------------------------------------

#[tokio::test]
async fn coarse_level_returns_an_aggregate_tile() {
    let app = app();
    let reply = app.get("/api/galaxy/42/tile/0/0/0").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), Some("application/json"));
    assert_eq!(reply.header("content-encoding"), None);
    reply.assert_immutable();

    let tile = reply.json();
    assert_eq!(tile["kind"], "aggregate");
    assert_eq!(tile["level"], json!(0));
    assert_eq!(tile["x"], json!(0));
    assert_eq!(tile["y"], json!(0));
    assert_eq!(
        tile["bbox"],
        json!({"minX": -1000.0, "minY": -1000.0, "maxX": 1000.0, "maxY": 1000.0})
    );
    assert!(!tile["impostors"].as_array().expect("impostors").is_empty());
    assert_eq!(tile["colorStats"]["sampleCount"], json!(64));
    assert_eq!(tile["schemaVersion"], json!(SCHEMA_VERSION));
    assert_eq!(tile["shape"], "small");
    // Representative stars: a bounded sample of real stars, never the whole footprint.
    let stars = tile["stars"].as_array().expect("representative stars");
    assert!(!stars.is_empty() && stars.len() <= 128);
}

#[tokio::test]
async fn fine_level_returns_a_star_list_tile_with_string_ids() {
    let app = app();
    // Level 3 is the first star-list level; tile (4,4) touches the galactic centre.
    let reply = app.get("/api/galaxy/42/tile/3/4/4").await;
    assert_eq!(reply.status, StatusCode::OK);
    reply.assert_immutable();

    let tile = reply.json();
    assert_eq!(tile["kind"], "starlist");
    assert_eq!(tile["level"], json!(3));
    assert_eq!(tile["schemaVersion"], json!(3));
    assert_eq!(tile["shape"], "small");
    let stars = tile["stars"].as_array().expect("stars");
    assert!(!stars.is_empty());
    for star in stars {
        let id = star["localId"].as_str().expect("localId is a string");
        assert!(StarId::from_unsigned_str(id).is_some(), "{id}");
        assert!(
            star.get("activeSystemId").is_none(),
            "no mutable pointer in an immutable tile"
        );
    }
    assert!(tile.get("impostors").is_none());
}

#[tokio::test]
async fn tile_bytes_are_deterministic_and_a_hit_equals_cold_generation() {
    let app = app();
    let path = "/api/galaxy/12345/tile/4/8/8";
    let expected =
        generator::generate_json(GameSeed::new(12345), address(4, 8, 8)).expect("serialises");

    assert!(app.state.tiles.is_empty());
    let miss = app.get(path).await;
    assert!(
        app.state
            .tiles
            .contains(GameSeed::new(12345), address(4, 8, 8))
    );
    let hit = app.get(path).await;
    let other_process = app_with(|_| {}).get(path).await;

    for reply in [&miss, &hit, &other_process] {
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, expected);
        assert_eq!(reply.etag(), miss.etag());
        assert_eq!(
            reply.header("content-length"),
            Some(expected.len().to_string().as_str())
        );
    }
    assert_eq!(app.state.tiles.len(), 1);

    let other_seed = app.get("/api/galaxy/12346/tile/4/8/8").await;
    assert_ne!(other_seed.body, expected);
    assert_ne!(other_seed.etag(), miss.etag());
}

#[tokio::test]
async fn game_seed_covers_the_full_signed_64_bit_range() {
    let app = app();
    for (segment, seed) in [
        ("0", 0),
        ("-7", -7),
        ("9007199254740993", 9_007_199_254_740_993), // 2^53 + 1: not a JS-safe integer
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        let reply = app.get(&format!("/api/galaxy/{segment}/tile/3/4/4")).await;
        assert_eq!(reply.status, StatusCode::OK, "{segment}");
        assert_eq!(
            reply.body,
            generator::generate_json(GameSeed::new(seed), address(3, 4, 4)).expect("serialises"),
            "{segment}"
        );
    }
    // Neighbouring seeds beyond 2^53 are distinct galaxies, not rounded together.
    let a = app.get("/api/galaxy/9007199254740992/tile/3/4/4").await;
    let b = app.get("/api/galaxy/9007199254740993/tile/3/4/4").await;
    assert_ne!(a.body, b.body);
    assert_ne!(a.etag(), b.etag());
}

// ---- tiles: validation ----------------------------------------------------------------

#[tokio::test]
async fn invalid_tile_requests_are_400_problems() {
    let app = app();
    for path in [
        "/api/galaxy/1/tile/99/0/0",  // level beyond MAX_LEVEL
        "/api/galaxy/1/tile/21/0/0",  // first unserved level
        "/api/galaxy/1/tile/-1/0/0",  // negative level
        "/api/galaxy/1/tile/1/5/0",   // level 1 has 2 tiles per axis
        "/api/galaxy/1/tile/1/0/2",   // y out of range
        "/api/galaxy/1/tile/1/-1/0",  // negative x
        "/api/galaxy/1/tile/a/0/0",   // not a number
        "/api/galaxy/1/tile/1/0.5/0", // not an integer
        "/api/galaxy/1/tile/01/0/0",  // non-canonical spelling
        "/api/galaxy/abc/tile/0/0/0", // seed not a number
        "/api/galaxy/+1/tile/0/0/0",  // non-canonical seed
        "/api/galaxy/1.5/tile/0/0/0",
        "/api/galaxy/9223372036854775808/tile/0/0/0", // seed beyond i64
    ] {
        app.get(path).await.assert_problem(StatusCode::BAD_REQUEST);
    }
    assert!(app.state.tiles.is_empty(), "nothing invalid is generated");

    let detail = app.get("/api/galaxy/1/tile/1/5/0").await.json()["detail"]
        .as_str()
        .expect("detail")
        .to_owned();
    assert_eq!(detail, "tile address out of range: level=1 x=5 y=0");
}

#[tokio::test]
async fn tile_route_rejects_other_methods_and_shapes() {
    let app = app();
    app.request(Method::POST, "/api/galaxy/1/tile/0/0/0", &[])
        .await
        .assert_problem(StatusCode::METHOD_NOT_ALLOWED);
    app.request(Method::DELETE, "/api/galaxy/1/tile/0/0/0", &[])
        .await
        .assert_problem(StatusCode::METHOD_NOT_ALLOWED);
    app.get("/api/galaxy/1/tile/0/0")
        .await
        .assert_problem(StatusCode::NOT_FOUND);
    app.get("/api/galaxy/1/tile/0/0/0/0")
        .await
        .assert_problem(StatusCode::NOT_FOUND);
}

// ---- tiles: conditional requests --------------------------------------------------------

#[tokio::test]
async fn etag_is_strong_deterministic_and_address_derived() {
    let app = app();
    let reply = app.get("/api/galaxy/99/tile/2/1/1").await;
    let etag = reply.etag();
    assert_eq!(etag, app.get("/api/galaxy/99/tile/2/1/1").await.etag());
    assert_eq!(
        etag,
        app_with(|_| {})
            .get("/api/galaxy/99/tile/2/1/1")
            .await
            .etag()
    );
    assert_eq!(
        etag,
        ResourceTag::tile(GameSeed::new(99), address(2, 1, 1), SCHEMA_VERSION)
            .entity_tag(Encoding::Identity)
    );
    let hex = etag.trim_matches('"');
    assert!(!hex.is_empty() && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

    for other in [
        "/api/galaxy/100/tile/2/1/1",
        "/api/galaxy/99/tile/2/1/2",
        "/api/galaxy/99/tile/2/2/1",
        "/api/galaxy/99/tile/3/1/1",
    ] {
        assert_ne!(etag, app.get(other).await.etag(), "{other}");
    }
}

#[tokio::test]
async fn if_none_match_yields_304_without_generating() {
    let app = app();
    let path = "/api/galaxy/7/tile/1/0/0";
    let etag = app.get(path).await.etag();
    let stale = app.get("/api/galaxy/8/tile/1/0/0").await.etag();

    // A second, never-requested address proves a 304 needs no tile at all.
    let cold_path = "/api/galaxy/7/tile/5/3/3";
    let cold_etag = ResourceTag::tile(GameSeed::new(7), address(5, 3, 3), SCHEMA_VERSION)
        .entity_tag(Encoding::Identity);
    let cached_before = app.state.tiles.len();
    let cold = app
        .get_with(cold_path, &[("if-none-match", &cold_etag)])
        .await;
    assert_eq!(cold.status, StatusCode::NOT_MODIFIED);
    assert_eq!(app.state.tiles.len(), cached_before);

    for condition in [
        etag.clone(),
        format!("W/{etag}"),
        format!("{stale}, {etag}"),
        format!("{stale},W/{etag} , \"something,else\""),
        "*".to_owned(),
    ] {
        let reply = app.get_with(path, &[("if-none-match", &condition)]).await;
        assert_eq!(reply.status, StatusCode::NOT_MODIFIED, "{condition}");
        assert!(reply.body.is_empty());
        assert_eq!(reply.etag(), etag);
        reply.assert_immutable();
        assert_eq!(reply.header("content-encoding"), None);
    }

    for condition in [
        stale.clone(),
        format!("{stale}, \"abc\""),
        etag.trim_matches('"').to_owned(),
        "garbage".to_owned(),
    ] {
        let reply = app.get_with(path, &[("if-none-match", &condition)]).await;
        assert_eq!(reply.status, StatusCode::OK, "{condition}");
        assert!(!reply.body.is_empty());
    }

    // Repeated header lines are one list.
    let request = Request::get(path)
        .header("if-none-match", &stale)
        .header("if-none-match", &etag)
        .body(Body::empty())
        .expect("request");
    assert_eq!(app.send(request).await.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn head_returns_the_headers_without_a_body() {
    let app = app();
    let path = "/api/galaxy/7/tile/3/4/4";
    let get = app.get(path).await;
    let head = app.request(Method::HEAD, path, &[]).await;
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    head.assert_immutable();
    assert_eq!(head.etag(), get.etag());
    assert_eq!(head.header("content-type"), Some("application/json"));
    assert_eq!(head.header("content-length"), get.header("content-length"));

    let conditional = app
        .request(Method::HEAD, path, &[("if-none-match", &get.etag())])
        .await;
    assert_eq!(conditional.status, StatusCode::NOT_MODIFIED);
}

// ---- tiles: content coding --------------------------------------------------------------

#[tokio::test]
async fn content_encoding_is_negotiated_from_precompressed_bodies() {
    let app = app();
    let path = "/api/galaxy/42/tile/3/4/4";
    let identity = app.get(path).await;
    assert_eq!(identity.header("content-encoding"), None);
    let tag = identity.etag();
    let hex = tag.trim_matches('"');

    let gzip = app.get_with(path, &[("accept-encoding", "gzip")]).await;
    assert_eq!(gzip.status, StatusCode::OK);
    assert_eq!(gzip.header("content-encoding"), Some("gzip"));
    assert_eq!(gzip.header("content-type"), Some("application/json"));
    assert_eq!(gzip.etag(), format!("\"{hex}-gzip\""));
    gzip.assert_immutable();
    assert!(gzip.body.len() < identity.body.len() / 2);
    assert_eq!(
        gzip.header("content-length"),
        Some(gzip.body.len().to_string().as_str())
    );
    assert_eq!(gunzip(&gzip.body), identity.body);

    let brotli = app
        .get_with(path, &[("accept-encoding", "gzip, deflate, br, zstd")])
        .await;
    assert_eq!(brotli.header("content-encoding"), Some("br"));
    assert_eq!(brotli.etag(), format!("\"{hex}-br\""));
    brotli.assert_immutable();
    assert!(brotli.body.len() < identity.body.len() / 2);
    assert_eq!(unbrotli(&brotli.body), identity.body);

    // Served from the cache entry: byte-identical on every request, never re-compressed.
    assert_eq!(
        app.get_with(path, &[("accept-encoding", "gzip")])
            .await
            .body,
        gzip.body
    );
    assert_eq!(
        app.get_with(path, &[("accept-encoding", "br")]).await.body,
        brotli.body
    );
    assert_eq!(app.state.tiles.len(), 1);

    let preferred = app
        .get_with(path, &[("accept-encoding", "br;q=0.1, gzip;q=0.9")])
        .await;
    assert_eq!(preferred.header("content-encoding"), Some("gzip"));
    for unsupported in ["identity", "deflate", "br;q=0, gzip;q=0"] {
        let reply = app
            .get_with(path, &[("accept-encoding", unsupported)])
            .await;
        assert_eq!(reply.header("content-encoding"), None, "{unsupported}");
        assert_eq!(reply.body, identity.body);
        assert_eq!(reply.etag(), tag);
    }
}

#[tokio::test]
async fn any_coding_of_a_tile_validates_a_conditional_request() {
    let app = app();
    let path = "/api/galaxy/42/tile/3/4/4";
    let identity = app.get(path).await.etag();
    let gzip = app
        .get_with(path, &[("accept-encoding", "gzip")])
        .await
        .etag();
    let brotli = app
        .get_with(path, &[("accept-encoding", "br")])
        .await
        .etag();

    for held in [&identity, &gzip, &brotli] {
        for accept in ["identity", "gzip", "br"] {
            let reply = app
                .get_with(
                    path,
                    &[("if-none-match", held), ("accept-encoding", accept)],
                )
                .await;
            assert_eq!(reply.status, StatusCode::NOT_MODIFIED, "{held} / {accept}");
            assert!(reply.body.is_empty());
        }
    }
    // The 304 names the representation the request negotiated.
    let reply = app
        .get_with(
            path,
            &[("if-none-match", &identity), ("accept-encoding", "br")],
        )
        .await;
    assert_eq!(reply.etag(), brotli);
}

/// Regression (security review, finding 8): uncached tile misses queued without bound. Past
/// `tiles.max_pending_generations` a miss is refused with `503` + `Retry-After`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tile_miss_beyond_the_pending_bound_is_503_with_retry_after() {
    use std::time::Duration;
    use stellar_server::tiles::{TileCache, TileCacheError};

    let mut settings = test_settings();
    settings.tiles.max_pending_generations = 1;
    settings.tiles.busy_retry_after = Duration::from_secs(3);
    let slow = TileCache::with_source(64, |_, _, _| {
        std::thread::sleep(Duration::from_millis(400));
        Err(TileCacheError::Generation("slow test source".into()))
    })
    .with_max_pending(settings.tiles.max_pending_generations);
    let state = AppState::builder(settings)
        .tiles(slow.clone())
        .build()
        .expect("state");
    let app = App {
        router: build_router(state.clone()),
        state,
    };
    let first = tokio::spawn({
        let router = app.router.clone();
        async move {
            router
                .oneshot(
                    Request::get("/api/galaxy/7/tile/5/1/1")
                        .body(Body::empty())
                        .expect("request"),
                )
                .await
                .expect("response")
                .status()
        }
    });
    while slow.pending() == 0 {
        tokio::task::yield_now().await;
    }
    let refused = app.get("/api/galaxy/7/tile/5/2/2").await;
    refused.assert_problem(StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.header("retry-after"), Some("3"));
    assert_eq!(
        first.await.expect("task"),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

// ---- pre-bake -------------------------------------------------------------------------

const PREBAKE: &str = "/api/galaxy/555/prebake?level=4&minX=-100&minY=-100&maxX=100&maxY=100";

#[tokio::test]
async fn prebake_requires_an_authenticated_principal() {
    let app = app();
    app.request(Method::POST, PREBAKE, &[])
        .await
        .assert_problem(StatusCode::UNAUTHORIZED);
    app.request(Method::POST, PREBAKE, &[("authorization", "Bearer nope")])
        .await
        .assert_problem(StatusCode::UNAUTHORIZED);
    // Regression (security review, finding 8): any logged-in user could spend the server's
    // CPU and cache on a prebake. It now takes an operator (`auth.admin_principals`).
    let user = format!(
        "Bearer {}",
        app.state.jwt.mint("mallory").expect("mint").token
    );
    app.request(Method::POST, PREBAKE, &[("authorization", &user)])
        .await
        .assert_problem(StatusCode::FORBIDDEN);
    app.request(Method::POST, PREBAKE, &[("x-owner-token", "mallory")])
        .await
        .assert_problem(StatusCode::FORBIDDEN);
    assert!(app.state.tiles.is_empty(), "nothing was warmed");
    app.request(Method::GET, PREBAKE, &[("authorization", &app.bearer())])
        .await
        .assert_problem(StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn prebake_warms_coarse_levels_and_the_active_region() {
    let app = app();
    let seed = GameSeed::new(555);
    assert!(!app.state.tiles.contains(seed, address(0, 0, 0)));

    let reply = app
        .request(Method::POST, PREBAKE, &[("authorization", &app.bearer())])
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    // 21 coarse tiles (1 + 4 + 16) and the 2x2 level-4 tiles around the centre.
    assert_eq!(
        reply.json(),
        json!({"coarseTiles": 21, "activeTiles": 4, "totalTiles": 25})
    );
    assert_eq!(app.state.tiles.len(), 25);
    for warmed in [
        address(0, 0, 0),
        address(1, 1, 1),
        address(2, 3, 3),
        address(4, 7, 7),
        address(4, 8, 8),
    ] {
        assert!(app.state.tiles.contains(seed, warmed), "{warmed:?}");
    }
    assert!(!app.state.tiles.contains(seed, address(4, 9, 9)));

    // The live GET is unchanged by the warm: same bytes, same caching headers.
    let tile = app.get("/api/galaxy/555/tile/4/8/8").await;
    assert_eq!(tile.status, StatusCode::OK);
    tile.assert_immutable();
    assert_eq!(
        tile.body,
        generator::generate_json(seed, address(4, 8, 8)).expect("serialises")
    );
    assert_eq!(app.state.tiles.len(), 25, "served from the warmed entry");

    // Idempotent.
    let again = app
        .request(Method::POST, PREBAKE, &[("authorization", &app.bearer())])
        .await;
    assert_eq!(again.json()["totalTiles"], json!(25));
    assert_eq!(app.state.tiles.len(), 25);
}

#[tokio::test]
async fn prebake_is_capped_however_large_the_region() {
    let app = app_with(|settings| settings.tiles.cache_capacity = 8192);
    let reply = app
        .request(
            Method::POST,
            "/api/galaxy/1/prebake?level=12&minX=-1000&minY=-1000&maxX=1000&maxY=1000",
            &[("authorization", &app.bearer())],
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json(),
        json!({"coarseTiles": 21, "activeTiles": 1024, "totalTiles": 1045})
    );
    assert_eq!(app.state.tiles.len(), 1045);
}

#[tokio::test]
async fn prebake_rejects_bad_requests() {
    let app = app();
    let auth = app.bearer();
    for path in [
        "/api/galaxy/1/prebake?level=2&minX=0&minY=0&maxX=1&maxY=1", // coarse level
        "/api/galaxy/1/prebake?level=21&minX=0&minY=0&maxX=1&maxY=1", // unserved level
        "/api/galaxy/1/prebake?level=-1&minX=0&minY=0&maxX=1&maxY=1",
        "/api/galaxy/1/prebake?level=4&minX=0&minY=0&maxX=1", // missing maxY
        "/api/galaxy/1/prebake?minX=0&minY=0&maxX=1&maxY=1",  // missing level
        "/api/galaxy/1/prebake?level=4&minX=NaN&minY=0&maxX=1&maxY=1",
        "/api/galaxy/1/prebake?level=4&minX=0&minY=0&maxX=inf&maxY=1",
        "/api/galaxy/1/prebake?level=4&minX=a&minY=0&maxX=1&maxY=1",
        "/api/galaxy/x/prebake?level=4&minX=0&minY=0&maxX=1&maxY=1",
    ] {
        app.request(Method::POST, path, &[("authorization", &auth)])
            .await
            .assert_problem(StatusCode::BAD_REQUEST);
    }
    assert!(app.state.tiles.is_empty());
}

// ---- system detail --------------------------------------------------------------------

#[tokio::test]
async fn system_detail_matches_the_tile_star_it_was_taken_from() {
    let app = app();
    let tile = app.get("/api/galaxy/42/tile/3/4/4").await.json();
    let star = &tile["stars"][0];
    let id = star["localId"].as_str().expect("localId");

    let reply = app.get(&format!("/api/galaxy/42/system/{id}")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), Some("application/json"));
    reply.assert_immutable();

    let system = reply.json();
    let mut keys: Vec<_> = system
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "brightness",
            "planets",
            "schemaVersion",
            "size",
            "spectral",
            "systemId"
        ]
    );
    assert_eq!(system["systemId"], json!(id));
    assert_eq!(system["spectral"], star["spectral"]);
    assert_eq!(system["brightness"], star["brightness"]);
    assert_eq!(system["size"], star["size"]);
    assert_eq!(system["schemaVersion"], json!(1));

    let planets = system["planets"].as_array().expect("planets");
    assert!((1..=8).contains(&planets.len()));
    for (orbit, planet) in planets.iter().enumerate() {
        let mut keys: Vec<_> = planet
            .as_object()
            .expect("planet")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "baseYields",
                "biome",
                "groundSlots",
                "orbitIndex",
                "orbitalSlots",
                "size"
            ]
        );
        assert_eq!(planet["orbitIndex"], json!(orbit));
        assert!(planet["biome"].is_string() && planet["size"].is_string());
        assert!(planet["baseYields"].is_object());
    }

    // Deterministic, and a different galaxy gives the same id a different system.
    assert_eq!(
        app.get(&format!("/api/galaxy/42/system/{id}")).await.body,
        reply.body
    );
    let elsewhere = app.get(&format!("/api/galaxy/43/system/{id}")).await;
    assert_ne!(elsewhere.etag(), reply.etag());
}

#[tokio::test]
async fn system_detail_conditional_requests_and_validation() {
    let app = app();
    let path = "/api/galaxy/42/system/18446744073709551615";
    let reply = app.get(path).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()["systemId"], json!("18446744073709551615"));
    assert_eq!(
        reply.etag(),
        ResourceTag::system(GameSeed::new(42), StarId::from_bits(u64::MAX), 1)
            .entity_tag(Encoding::Identity)
    );

    let not_modified = app
        .get_with(path, &[("if-none-match", &reply.etag())])
        .await;
    assert_eq!(not_modified.status, StatusCode::NOT_MODIFIED);
    assert!(not_modified.body.is_empty());
    not_modified.assert_immutable();

    // A tile's validator never validates a system.
    let tile_etag = app.get("/api/galaxy/42/tile/0/0/0").await.etag();
    let reply = app.get_with(path, &[("if-none-match", &tile_etag)]).await;
    assert_eq!(reply.status, StatusCode::OK);

    for bad in [
        "/api/galaxy/42/system/-1",
        "/api/galaxy/42/system/abc",
        "/api/galaxy/42/system/007",
        "/api/galaxy/42/system/18446744073709551616",
        "/api/galaxy/x/system/1",
    ] {
        app.get(bad).await.assert_problem(StatusCode::BAD_REQUEST);
    }
}

// ---- wiring ---------------------------------------------------------------------------

/// The dynamic overlay is mounted at `/galaxy/{gameId}/overlay` by the match service; it
/// coexists with the tile routes of the same prefix.
#[tokio::test]
async fn the_overlay_route_coexists_with_the_tile_routes() {
    let state = AppState::new(test_settings()).expect("valid test settings");
    let app = App {
        router: build_router_with(state.clone(), Router::new()),
        state,
    };
    let overlay = app
        .get("/api/galaxy/7f1c2a52-5d8e-4c53-9d1b-0f6c1a2b3c4d/overlay?bbox=-1,-1,1,1")
        .await;
    assert_eq!(overlay.status, StatusCode::NOT_FOUND, "unknown game");
    assert_eq!(overlay.header("cache-control"), Some("no-store"));
    assert_eq!(
        app.get("/api/galaxy/1/tile/0/0/0").await.status,
        StatusCode::OK
    );
    assert_eq!(
        app.get("/api/galaxy/1/system/5").await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn cache_capacity_comes_from_settings() {
    let app = app_with(|settings| settings.tiles.cache_capacity = 3);
    assert_eq!(app.state.tiles.capacity(), 3);
    for x in 0..8 {
        let reply = app.get(&format!("/api/galaxy/1/tile/4/{x}/0")).await;
        assert_eq!(reply.status, StatusCode::OK);
    }
    assert_eq!(app.state.tiles.len(), 3);
    // An evicted tile is regenerated, byte-identical.
    let reply = app.get("/api/galaxy/1/tile/4/0/0").await;
    assert_eq!(
        reply.body,
        generator::generate_json(GameSeed::new(1), address(4, 0, 0)).expect("serialises")
    );
}

#[tokio::test]
async fn tile_metrics_are_exported() {
    let app = app_with(|settings| settings.tiles.cache_capacity = 1);
    app.get("/api/galaxy/31337/tile/3/4/4").await; // miss
    app.get_with("/api/galaxy/31337/tile/3/4/4", &[("accept-encoding", "br")])
        .await; // hit
    app.get("/api/galaxy/31337/tile/3/4/5").await; // miss + eviction

    let metrics = app.state.metrics.render();
    for series in [
        "tile_cache_hits_total",
        "tile_cache_misses_total",
        "tile_cache_evictions_total",
        "tile_generation_duration_seconds",
        "tile_bytes_served_total{encoding=\"identity\"}",
        "tile_bytes_served_total{encoding=\"br\"}",
    ] {
        assert!(metrics.contains(series), "missing {series} in:\n{metrics}");
    }
}

// --- galaxy shapes ----------------------------------------------------------

#[tokio::test]
async fn shape_selects_the_galaxy_and_separates_etags_and_cache_entries() {
    let app = app();
    let small = app.get("/api/galaxy/42/tile/5/16/16").await;
    let explicit = app.get("/api/galaxy/42/tile/5/16/16?shape=small").await;
    let big = app.get("/api/galaxy/42/tile/5/16/16?shape=colossal").await;
    let large = app.get("/api/galaxy/42/tile/5/16/16?shape=large").await;
    for reply in [&small, &explicit, &big, &large] {
        assert_eq!(reply.status, StatusCode::OK);
        reply.assert_immutable();
    }

    // The unqualified URL is the small galaxy, byte for byte and tag for tag.
    assert_eq!(small.body, explicit.body);
    assert_eq!(small.etag(), explicit.etag());
    assert_eq!(small.json()["kind"], "starlist");
    assert_eq!(small.json()["shape"], "small");

    // The same address in a bigger shape is another resource entirely.
    let tile = big.json();
    assert_eq!(
        tile["kind"], "aggregate",
        "level 5 is far above colossal's star lists"
    );
    assert_eq!(tile["shape"], "colossal");
    assert_eq!(tile["bbox"]["maxX"], json!(128_000.0));
    assert!(tile["stars"].as_array().expect("stars").len() <= 128);
    assert!(
        tile["colorStats"]["estimatedStars"]
            .as_f64()
            .expect("estimate")
            > 1e6
    );
    let etags = [small.etag(), big.etag(), large.etag()];
    assert_ne!(etags[0], etags[1]);
    assert_ne!(etags[0], etags[2]);
    assert_ne!(etags[1], etags[2]);
    assert_eq!(
        big.etag(),
        ResourceTag::tile_in(
            GameSeed::new(42),
            GalaxyShape::COLOSSAL,
            address(5, 16, 16),
            SCHEMA_VERSION
        )
        .entity_tag(Encoding::Identity)
    );
    assert_eq!(app.state.tiles.len(), 3, "one cache entry per shape");

    // A validator of one shape never revalidates another.
    let cross = app
        .get_with(
            "/api/galaxy/42/tile/5/16/16?shape=colossal",
            &[("if-none-match", &small.etag())],
        )
        .await;
    assert_eq!(cross.status, StatusCode::OK);
    let same = app
        .get_with(
            "/api/galaxy/42/tile/5/16/16?shape=colossal",
            &[("if-none-match", &big.etag())],
        )
        .await;
    assert_eq!(same.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn colossal_serves_star_lists_at_its_own_boundary_out_to_the_rim() {
    let app = app();
    let shape = GalaxyShape::COLOSSAL;
    let first = shape.star_list_min_level();
    assert_eq!(first, 14);
    let mid = 1u64 << (first - 1);
    let above = app
        .get(&format!(
            "/api/galaxy/42/tile/{}/{}/{}?shape=colossal",
            first - 1,
            mid / 2,
            mid / 2
        ))
        .await;
    assert_eq!(above.json()["kind"], "aggregate");
    let core = app
        .get(&format!(
            "/api/galaxy/42/tile/{first}/{mid}/{mid}?shape=colossal"
        ))
        .await;
    let tile = core.json();
    assert_eq!(tile["kind"], "starlist");
    assert_eq!(tile["bbox"]["minX"], json!(0.0));
    assert_eq!(tile["bbox"]["maxX"], json!(250.0));
    let stars = tile["stars"].as_array().expect("stars");
    assert!(stars.len() > 50 && stars.len() <= 432, "{}", stars.len());

    // The deepest level at the far corner of the grid is a legal (empty) tile.
    let last = (1u64 << 20) - 1;
    let rim = app
        .get(&format!(
            "/api/galaxy/42/tile/20/{last}/{last}?shape=colossal"
        ))
        .await;
    assert_eq!(rim.status, StatusCode::OK);
    assert_eq!(rim.json()["bbox"]["maxX"], json!(2_048_000.0));
}

#[tokio::test]
async fn unknown_or_non_canonical_shapes_are_rejected() {
    let app = app();
    for shape in ["huge", "Colossal", "LARGE", "", "small%20"] {
        let reply = app
            .get(&format!("/api/galaxy/42/tile/0/0/0?shape={shape}"))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "shape={shape:?}");
    }
}
