//! Tile throughput probe: tiles/sec cold (generate + serialise + compress) and warm (cache
//! hits), through the cache alone and through the full router.
//!
//! ```text
//! cargo run --release -p stellar-server --example tile_throughput
//! ```

use std::time::{Duration, Instant};

use axum::body::Body;
use futures_util::future::join_all;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use stellar_galaxy::{GameSeed, TileAddress, tile::tiles_per_axis};
use stellar_server::{
    AppState, Settings,
    http::build_router,
    tiles::{Encoding, TileCache, generator},
};
use tower::ServiceExt;

const SEED: GameSeed = GameSeed::new(42);

fn level_tiles(level: u32) -> Vec<TileAddress> {
    let n = tiles_per_axis(level);
    (0..n)
        .flat_map(|y| (0..n).filter_map(move |x| TileAddress::new(level, x, y).ok()))
        .collect()
}

fn report(what: &str, tiles: usize, elapsed: Duration) {
    println!(
        "  {what:<46} {:>12.0} tiles/s   ({:>8.2} µs/tile)",
        tiles as f64 / elapsed.as_secs_f64(),
        elapsed.as_secs_f64() * 1e6 / tiles as f64,
    );
}

async fn bench_level(level: u32) -> Result<(), Box<dyn std::error::Error>> {
    let tiles = level_tiles(level);
    println!("level {level}: {} tiles", tiles.len());

    // Generation + JSON only, one thread.
    let started = Instant::now();
    let mut json_bytes = 0;
    for &address in &tiles {
        json_bytes += generator::generate_json(SEED, address)?.len();
    }
    report(
        "cold, generate + serialise (1 thread)",
        tiles.len(),
        started.elapsed(),
    );

    // The real miss path: generate + serialise + gzip + brotli, all cores, through the cache.
    // Roomy on purpose: this measures the hit path, not eviction.
    let cache = TileCache::new(tiles.len() * 4);
    let started = Instant::now();
    let bodies = join_all(tiles.iter().map(|&address| cache.get(SEED, address))).await;
    report(
        "cold, cache miss incl. gzip + brotli (all cores)",
        tiles.len(),
        started.elapsed(),
    );
    let (mut gzip_bytes, mut brotli_bytes) = (0, 0);
    for body in bodies {
        let body = body?;
        gzip_bytes += body.bytes(Encoding::Gzip).len();
        brotli_bytes += body.bytes(Encoding::Brotli).len();
    }

    // Hits, one task.
    let rounds = (200_000 / tiles.len()).max(1);
    let started = Instant::now();
    for _ in 0..rounds {
        for &address in &tiles {
            cache.get(SEED, address).await?;
        }
    }
    report(
        "warm, cache hit (1 task)",
        rounds * tiles.len(),
        started.elapsed(),
    );

    println!(
        "  avg body: {} B json, {} B gzip, {} B br",
        json_bytes / tiles.len(),
        gzip_bytes / tiles.len(),
        brotli_bytes / tiles.len()
    );
    Ok(())
}

async fn bench_router() -> Result<(), Box<dyn std::error::Error>> {
    let mut settings = Settings::default();
    settings.auth.dev_login = true;
    let router = build_router(AppState::new(settings)?);
    let paths: Vec<String> = level_tiles(4)
        .iter()
        .map(|t| format!("/api/galaxy/42/tile/{}/{}/{}", t.level(), t.x(), t.y()))
        .collect();
    println!(
        "router (full middleware stack, in-process), level 4: {} tiles",
        paths.len()
    );

    let fetch = |path: &str, etag: Option<&str>| {
        let mut request = Request::get(path).header("accept-encoding", "br");
        if let Some(etag) = etag {
            request = request.header("if-none-match", etag);
        }
        let router = router.clone();
        async move {
            let response = router.oneshot(request.body(Body::empty())?).await?;
            let status = response.status();
            let etag = response
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let bytes = response.into_body().collect().await?.to_bytes().len();
            Ok::<_, Box<dyn std::error::Error>>((status, etag, bytes))
        }
    };

    let started = Instant::now();
    let mut etags = Vec::with_capacity(paths.len());
    for path in &paths {
        let (status, etag, _) = fetch(path, None).await?;
        assert_eq!(status, StatusCode::OK);
        etags.push(etag.unwrap_or_default());
    }
    report("cold GET (sequential)", paths.len(), started.elapsed());

    let rounds = 100;
    let started = Instant::now();
    for _ in 0..rounds {
        for path in &paths {
            fetch(path, None).await?;
        }
    }
    report(
        "warm GET 200, br (sequential)",
        rounds * paths.len(),
        started.elapsed(),
    );

    let started = Instant::now();
    for _ in 0..rounds {
        for (path, etag) in paths.iter().zip(&etags) {
            let (status, _, _) = fetch(path, Some(etag)).await?;
            assert_eq!(status, StatusCode::NOT_MODIFIED);
        }
    }
    report(
        "conditional GET 304 (sequential)",
        rounds * paths.len(),
        started.elapsed(),
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!(
        "tile throughput — {} cores, {} build",
        std::thread::available_parallelism().map_or(1, usize::from),
        if cfg!(debug_assertions) {
            "DEBUG (use --release)"
        } else {
            "release"
        }
    );
    for level in [2, 3, 5] {
        bench_level(level).await?;
    }
    bench_router().await
}
