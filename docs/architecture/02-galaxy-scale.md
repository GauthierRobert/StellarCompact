# Architecture 02 — Galaxy Scale: Billions of Stars, Google-Maps Performance

> **The requirement:** the galaxy must support up to **billions of stars** and pan/zoom like Google Maps — instant, fluid, no popping, no loading the whole thing. This document is the strategy that makes that possible. It is the single most important architecture decision in the project; read it fully before touching rendering or galaxy data.

## 1. The core insight

Google Maps does **not** load the Earth. It loads a handful of **tiles** at the **one zoom level you're looking at**, for the **small rectangle on your screen**. Everything else is generated/stored elsewhere and fetched on demand. The amount of data in flight at any instant is roughly constant regardless of whether the planet has thousands of roads or billions — because you only ever see a screenful at one detail level.

We apply the same model to a galaxy. **You never load billions of stars. You load the screenful you're looking at, at the right detail.** The total catalog size becomes almost irrelevant to client performance.

This combines three ideas: **procedural generation** (so the catalog need not be stored), a **spatial tile index with level-of-detail** (so only the visible screenful at the current zoom is ever materialised), and **GPU instanced rendering** (so drawing that screenful is cheap even at high counts).

## 2. Procedural generation — the catalog doesn't have to exist until asked

The full star catalog is a pure function of `gameSeed` and position. A star at galactic coordinate (x, y[, z]) is derived by hashing its cell coordinate with the seed. Consequences:

- **Storage is O(active), not O(total).** Billions of *potential* stars cost nothing on disk; only the few thousand systems that become *active* (colonised, contested, route endpoints) are persisted in PostgreSQL with mutable game state. Everything else is regenerated deterministically on demand.
- **Server and client agree without shipping data.** Both derive the same star from the same seed+coords. The client can render scenery stars it was never explicitly sent.
- **Determinism for free.** Same seed ⇒ same galaxy, forever — the same property the engine needs.

The generator encodes the galaxy's *shape* (spiral arms via a log-spiral density function, bulge, halo, dust lanes) as a density field over position, so the procedural output *looks* like a real galaxy at every scale (this is exactly what the PoC's `spiralDensity` does, scaled up).

## 3. The spatial index — quadtree/Hilbert tiles with LOD

We impose a hierarchical spatial structure over galactic space (a **quadtree** in 2D; an octree if we go 2.5D/3D later). Each node is a **tile** at a **zoom level**:

```
Level 0  : the whole galaxy in 1 tile        (most zoomed out)
Level 1  : 4 tiles
Level 2  : 16 tiles
...
Level Z  : 4^Z tiles                          (most zoomed in)
```

A tile at level L covers a square region and is **pre-summarised for that zoom**:

- **Coarse levels (zoomed out):** a tile does **not** list its millions of stars. It stores an **aggregate**: a density/brightness field (effectively a small precomputed image or a few hundred representative "impostor" stars) plus colour. This is what renders the galaxy's glow and arm structure when you can't possibly resolve individual stars. *(Cf. the PoC's aggregate glow + spiral density — same idea, formalised into tiles.)*
- **Fine levels (zoomed in):** a tile lists the **actual stars** in its small region — at most a few hundred to a few thousand, because the region is tiny. Every star carries its stable id and nothing mutable; active systems are joined client-side through the overlay layer, which names each active system's star id (a mutable pointer baked into an immutable, year-cached tile would go stale).

**Detail is a function of zoom** (the lesson from real star maps / D3-celestial's magnitude limit): the client requests only the tiles covering its viewport at its current zoom level. Planets, orbits, routes, labels appear only in fine-level tiles — exactly the zoom-gated detail the PoC demonstrates.

### Tile addressing

A tile is addressed by `(level, x, y)` (a quadkey), identical in spirit to slippy-map `z/x/y`. A **Hilbert curve** ordering of cells gives good spatial locality for cache/CDN and for prefix-matching range queries (the technique in the SDSS panning paper). The endpoint looks like:

```
GET /galaxy/{gameSeed}/tile/{level}/{x}/{y}     → tile payload (aggregate or star list)
```

**Implemented (E8-04).** The quadtree/Hilbert math is the framework-free `com.stellarcompact.galaxy.tile` package (`QuadTileScheme`, `HilbertCurve`, `TileBounds`); the api layer is a thin adapter (`TileGrid` → scheme) plus the HTTP serving (`TileController`) and a bounded generate-on-miss cache (`TileCache`) keyed by the Hilbert-ordered quadkey `(gameSeed, level, hilbertIndex(level,x,y))`. `MAX_LEVEL = 20` is the full deep-zoom descent; `STAR_LIST_MIN_LEVEL = 3` is the aggregate→star-list boundary of the `small` galaxy (per-shape since §9: `3 + k`). `hilbertIndex(level,x,y)` is a per-level bijection onto `[0, 4^L)` whose consecutive indices are spatial 4-neighbours, so a viewport maps to a few short contiguous index runs (the locality the cache/CDN exploits); the client (E8-05) uses the same addressing to compute and fetch visible tiles. Fine-level star tiles reuse the shared `CatalogGenerator` (E8-03) — byte-identical to client scenery — and carry each star's 64-bit id as the unsigned decimal string `localId`. **Rust server (tile schema v2):** the same design lives in `stellar_galaxy::tile` + `backend/crates/server/src/tiles/`; the cache holds pre-serialised, pre-compressed bodies with single-flight generation, and the `activeSystemId` pointer the Java tiles carried is gone — a tile body is a pure function of `(seed, level, x, y, schemaVersion)`, and the active-system join happens client-side via the overlay layer (the `ActiveSystemIndex` seam serves dynamic readers only). See `docs/specs/rest-api.md` (Galaxy tiles).

Because tiles for a given seed are immutable (scenery) or change rarely (active overlays), they are **CDN/HTTP-cacheable** like map tiles. Active-state overlays (ownership tint, fleet markers, live routes) are a **separate, thin, dynamic layer** fetched/streamed over WebSocket and composited on top — so the heavy star tiles stay cacheable while the game state stays live.

## 4. Client rendering — WebGL2 instancing, bounded per-frame work

Canvas2D (as in the PoC) is fine to ~10⁴ stars. For the production client we render with **WebGL2**:

- **Instanced point sprites:** one draw call renders all visible stars as GPU instances from a compact buffer (position, colour, size, brightness). Hundreds of thousands of on-screen points at 60 fps is routine; we never have more than a screenful's worth loaded anyway.
- **Additive blending + a bloom post-pass** for the luminous astrophotography look (glows, diffraction spikes on the brightest), all on the GPU.
- **Aggregate tiles render as a textured layer** (the precomputed density image), so the zoomed-out galaxy is a handful of textured quads, not millions of draws.
- **Continuous LOD via tile cross-fade:** when crossing a zoom boundary, the outgoing and incoming tile levels are blended by alpha for a frame or two — the seamless transition the PoC's octave/cross-fade work converged on, but now driven by tiles.
- **Floating origin:** at extreme zoom, world coordinates are re-centred on the camera periodically to avoid float32 precision breakdown (essential for "infinite" descent; deliberately omitted from the PoC for readability). **Implemented (E8-07).** The `CameraStore` holds a float64 `origin` signal and re-bases it onto the rendered camera whenever the camera drifts more than `ORIGIN_REBASE_PX` (16384) *pixels* from it (`maybeRebaseOrigin`, run each `stepFrame`). Because the threshold is in pixels it self-adapts to zoom — it essentially never fires zoomed out (origin stays `(0,0)`, identical to pre-E8-07) and re-bases readily at deep zoom where float32 would otherwise quantise. The `WebglDrawLayer` subtracts the origin (carried on `ViewTransform.originX/Y`) from **both** the per-instance star positions and the recovered camera world *in float64 on the CPU* before they are narrowed into the float32 instance buffer / `uCamWorld` uniform, so the shader's `(aWorld - uCamWorld) * scalePx` runs on small magnitudes. Subtracting the same origin from both operands leaves the on-screen result unchanged, so a re-base is **visually transparent** (the CPU `w2s`/`s2w` transforms work in float64 and ignore the origin — they are byte-identical across a re-base). The nebula pass keeps the absolute camera world: it needs galaxy-centre distance and only renders zoomed-out, where the origin is `(0,0)`.

Per-frame work is **bounded by screen size and zoom**, never by catalog size. That is the whole game.

## 5. Tile generation & caching pipeline (server)

```
request tile (seed, level, x, y)
   │
   ├─ in CDN/cache?  → serve (immutable scenery tiles hit here almost always)
   │
   └─ miss → generate:
        ├─ coarse level → evaluate density field over the region → aggregate payload (impostors/density image)
        └─ fine level   → enumerate procedural stars in region (seeded) → merge active-system state from PostgreSQL → star-list payload
        → cache (immutable scenery long-TTL; active-overlay short-TTL or separate layer)
```

- **Pre-generation / warming (E8-07):** for a launched galaxy, coarse tiles and the active region's fine tiles are pre-baked so the common views are warm. The api-layer `TilePrebakeService` warms (a) every coarse aggregate level `0..STAR_LIST_MIN_LEVEL-1` (a fixed, tiny set — 21 tiles for `STAR_LIST_MIN_LEVEL = 3`) and (b) the fine tiles overlapping an active-region world bbox at a chosen star-list level, hard-capped by `MAX_ACTIVE_TILES` (1024) so it never iterates the catalog. Warming is just `TileCache.get`, so it populates the same generate-on-miss cache the `TileController` reads — subsequent live `GET .../tile/...` (and the CDN in front) are cache hits, and the pre-bake adds **nothing** to the served payload or its `Cache-Control: public, max-age=31536000, immutable` + ETag headers. Trigger: `POST /api/galaxy/{gameSeed}/prebake?level&minX&minY&maxX&maxY` (admin/launch-time, `Cache-Control: no-store`).
- **Active overlay** (ownership, fleets, live routes) is **not** baked into star tiles; it is a lightweight dynamic layer keyed by system id, joined client-side. This keeps the expensive star tiles cacheable while game state changes every tick.

## 6. Why this meets the requirement

| Concern | How it's solved |
|---|---|
| Billions of stars on disk | Procedural — not stored; only ~thousands of active systems persisted |
| Loading time | Only visible tiles at current zoom load; constant data-in-flight |
| Pan/zoom fluidity | WebGL2 instancing + tile LOD + floating origin; bounded per-frame cost |
| Popping when zooming | Tile cross-fade + procedural continuity (PoC-proven approach) |
| Live game state at scale | Thin dynamic overlay layer, separate from cacheable star tiles |
| Determinism | Seed-derived catalog shared by server, client, and engine |

## 7. Relationship to the simulation

The **simulation only ever touches active systems** — a tiny, bounded set living in PostgreSQL and in the engine's in-memory state. The billion-star catalog is *scenery and frontier*: it defines where expansion *can* go and what it looks like, but the engine never iterates it. When a Sovereign colonises a previously-procedural star, that star is **promoted** to an active, persisted system; if abandoned, it can be demoted back to procedural scenery. This promotion/demotion boundary is what keeps an astronomically large galaxy computationally cheap to simulate.

## 8. Phasing (so we don't over-build early)

1. **PoC → small galaxies:** the fixed-dataset / canvas approach (current PoC, v8) is enough for thousands of stars and the small-galaxy tier. Ship this first.
2. **WebGL2 renderer:** swap canvas for instanced WebGL2; same data contract. Handles 10⁵–10⁶ visible.
3. **Tile service + procedural catalog:** introduce the quadtree tile endpoint and procedural generator; client fetches tiles by viewport. This is the step that unlocks 10⁹.
4. **Floating origin + CDN + pre-bake:** the polish that makes the largest galaxies feel like Google Maps everywhere.

Build in this order; each phase ships value and the data contract (tiles of stars + a thin active overlay) is stable from phase 2 onward.

## 9. Implemented: galaxy size as a parameter, proven at ~3 billion stars

Sections 1–8 are the strategy. This section is what the code does today and what was measured.

### 9.1 Shapes

A galaxy has a **shape** (`stellar_galaxy::GalaxyShape`, TS `GALAXY_SHAPES`): the original galaxy magnified by `2^k`. The placement grid is unchanged (50-unit cells, 12 candidates); the density field is evaluated in normalised coordinates (`x·2^-k`, exact), so every shape is the same spiral and `small` is bit-identical to the pre-shape generator (goldens, JVM reference fixture, TS vectors and the match bootstrap are untouched).

| shape | `r_max` | expected stars | Monte-Carlo estimate | aggregate levels | star-list levels | deepest tile |
|---|---|---|---|---|---|---|
| `small` | 1 000 | 6.83e2 | 699 (exact count, one seed) | 0–2 | 3–20 | 0.0019 u |
| `medium` | 16 000 | 1.75e5 | 1.7575e5 | 0–6 | 7–20 | 0.031 u |
| `large` | 128 000 | 1.12e7 | 1.1246e7 | 0–9 | 10–20 | 0.24 u |
| `colossal` | 2 048 000 | 2.87e9 | 2.875e9 ± 1.6e7 | 0–13 | 14–20 | 3.9 u |

Expected count is `683.2·4^k` (density integral; `tests/galaxy_scale.rs` checks it by sampling cells — nothing ever counts a big galaxy).

### 9.2 LOD pyramid (derived from the shape)

- **Rule:** a level is a star list only when the expected population of its densest tile is ≤ 512 ⇒ `starListMinLevel = 3 + k`. A star-list tile is ≤ 5×5 cells (≤ 300 candidates) in every shape; `MAX_LEVEL = 20` everywhere.
- **Every coarser level is an aggregate of bounded cost and size**, for any footprint: 64 density samples → ≤ 64 impostors, plus **representative stars** — real catalog stars from a nested lattice of ≤ 16×16 cells, brightest first, ≤ 128. The lattice is nested, so a star visible at one level stays at every finer level and in the star list below it: crossing aggregate → star list only *adds* stars. `colorStats.estimatedStars` carries the footprint's expected population.
- Coordinates: positions reach 2.05e6 (f64 spacing ~2e-10); tile edges are exact dyadic doubles at every level; cell indices reach ±40 960 and Hilbert indices at level 20 need 40 bits — all far inside 64-bit range.

### 9.3 Addressing, caching, games

- `GET /api/galaxy/{seed}/tile/{level}/{x}/{y}[?shape=medium|large|colossal]`. No parameter = `small`: the historical URL and ETag. Other shapes mix a shape word into the ETag and are separate server-cache keys (`TileKey.shape`) and client keys (`seed@shape/l/x/y`). Tile schema v3 adds `shape`, aggregate `stars[]`, `estimatedStars`.
- Pre-bake warms levels `0..min(starListMinLevel, 3)` (21 tiles) per shape — never "all aggregate levels" (that is 89 million tiles for `colossal`).
- `POST /api/games {galaxyShape}`; `GameSummary.galaxy {shape, rMax, starListMinLevel, maxLevel, expectedStars}`. The client takes `rMax` from the match and derives everything else.
- **Match bootstrap never iterates the catalog:** `small` uses the historical origin neighbourhood (bit-identical); larger shapes take a ≤ 13×13-cell neighbourhood around the densest of 24 seed-hashed points within `0.6·r_max`. Deterministic in `(seed, shape, …)`.

### 9.4 Client

- **Zoom range:** `zMax = 15 + log2(rMax/1000)` → 26 for `colossal` (whole galaxy → a 0.06-unit field of view, a factor of 6.7e7).
- **Precision:** the camera and world are float64 on the CPU; the GPU only ever sees positions relative to the floating origin (re-based beyond 16 384 px of drift). The background dusting gets the camera wrapped to a 102 400-unit period and shader time phases are wrapped, so no float32 value grows with the galaxy. Shaders use normalised galaxy coordinates.
- **Bounded work per view:** the fetched level is the zoom level coarsened until the covering set is ≤ 64 tiles (two levels while cross-fading). On a 16:9 viewport that makes the effective level `z + 1…2`, so star lists resolve around `z ≈ starListMinLevel − 2`.
- **No holes, no pops:** `TileManager.snapshot` draws a not-yet-loaded tile from its cached children or its nearest cached ancestor (clipped); levels cross-fade by alpha; requests a view no longer covers are aborted; LRUs are bounded (256 payloads, 384 mapped tiles).
- **Coarse aggregates are de-gridded for drawing:** tiles whose lattice skips cells displace their representative stars by a stable, id-seeded offset of up to half a lattice stride (`ditherRepresentatives`) — undisplaced lattice samples read as a regular grid. The last aggregate level and all star lists draw true positions.
- **Detail ramps are physical.** Everything that decides *how much detail to draw* (nebula hand-off to resolved stars, fog veil, landmark gate, HUD scale tier, star size) is keyed to pixels per world unit — `CameraStore.physicalLevelF = z − log2(rMax/1000)` / `physicalZoomFactor`, `sizeK` in the nebula shader — so a colossal view at z = 11 + n looks like the small galaxy at z = n. All of it reduces exactly to the previous expressions for `rMax = 1000`.
- **Intermediate zooms** (past the overview, before stars resolve — eleven extra levels in `colossal`) keep the haze: the galaxy-scale nebula is modulated by cloud detail whose wavelength follows the view (two cross-faded octave bands of lattice-periodic noise, so it is continuous under zoom and precise at any coordinate), toned so the core is a golden glow rather than a white screen. Impostors of larger shapes are jittered off their 8×8 lattice (stable hash) and drawn as spacing-sized, peakless blobs that merge into clumpy haze.
- Diagnostics probes (`__stellarTiles`, `__stellarCamera`) are installed only in dev mode or with `?diag=1`.
- The minimap draws the normalised density field plus markers; it never enumerates stars.

### 9.5 Measured — server (release build, 4 cores, `cargo run --release -p stellar-server --example tile_throughput`)

Cold generate + serialise, one thread, µs per tile (mean / worst of up to 256 random tiles per level):

| level kind | small | medium | large | colossal |
|---|---|---|---|---|
| aggregate, upper levels | 117–313 / 313 | 224–299 / 814 | 192–270 / 451 | 199–250 / 936 |
| last aggregate level | 117 / 196 | 112 / 210 | 111 / 158 | 105 / 148 |
| first star-list level | 27 / 74 | 31 / 80 | 27 / 71 | 27 / 61 |
| +2 levels | 3.8 / 40 | 3.0 / 8.5 | 3.1 / 7.9 | 3.0 / 16 |
| level 20 | 0.7 / 1.1 | 0.6 / 13 | 0.6 / 0.9 | 0.6 / 4.7 |

Body sizes: aggregate 14–21 kB JSON (≈ 3–5 kB brotli), first star-list level ≈ 4 kB, deep tiles < 250 B. **Cost per tile is flat in galaxy size** — a `colossal` aggregate costs the same ~0.25 ms as a `medium` one. Warm cache hits are ~0.1 µs; a full-stack warm GET ~10 µs. The test `generation_is_bounded_at_every_level_of_every_shape` enforces < 250 ms and the cell bounds for random tiles at every level of every shape (debug build).

### 9.6 Measured — client fly-through (`frontend/e2e/galaxy-scale.perf.mjs`)

Scripted through the real input path (wheel + drag): whole galaxy → one star at 0.7 r_max → long pans at the deepest and at the first star-list zoom → back out → one star near the core → long pans in the core → long pan at an aggregate zoom. 1280×720, headless Chromium, **no GPU (SwiftShader software GL)** — absolute frame times are CPU fill-rate, ~10 fps for *both* galaxies; the meaningful result is the comparison.

| metric | `small` (6.8e2 stars) | `colossal` (2.87e9 stars) |
|---|---|---|
| zoom range | z 0 → 15 | z 0 → 26 |
| frame time p50 / p95 / p99 / max (ms) | 100 / 117 / 150 / 183 | run 1: 117 / 150 / 183 / 267 · run 2: 100 / 133 / 167 / 200 |
| — whole-galaxy overview p50 / p95 | 100 / 117 | 133 / 183 |
| — dive to a rim star p50 / p95 | 100 / 133 | 117 / 150 |
| — pan at deepest zoom, rim p50 / p95 | 100 / 117 | 100 / 133 |
| — pan at star-list zoom, core p50 / p95 | 100 / 133 | 117 / 150 |
| tiles in memory, peak (payload LRU / mapped LRU) | 256 / 384 (caps) | 256 / 384 (caps) |
| tiles in one view, peak (both blended levels) | 76 | 64 |
| stars / impostors in one view, peak | 688 / 0 | 7 680 / 3 840 |
| stars + impostors held by the mapped LRU, peak | 2 027 | 73 728 |
| tile requests in flight, peak | 64 | 69 |
| tile requests (aborted) over the run | 3 658 (129) | 4 118 (263) |
| tile bytes fetched over the run | 1.26 MB | 12.9 MB |
| JS heap start / peak / end | 9.6 / 12.2 / 7.4 MB | 12.5 / 49.6 / 29.9 MB |
| star under the cursor at deepest zoom (rim, core) | yes, yes | yes, yes (rim star at 0.70 r_max = 1.44e6 units out) |
| run time | 328 s | 445 s |

(Per-phase rows and the remaining rows are run 1 of `colossal`; run 2 was within noise on every counter: 4 102 requests, 12.5 MB, heap peak 46.8 MB.) All runs: zero page errors, zero failed tiles, no bound violated. The frame-time difference (≈ 17 ms at p50) is the extra primitives of the aggregate views (≈ 11 500 instances against ≈ 700) under software rasterisation; at star-list and deep zooms the two galaxies are indistinguishable (100 ms p50 each).

**After the visual-quality pass** (physical detail ramps, view-following mid-zoom haze, spacing-sized impostors, a third dive into the match's home system; machine shared with other builds, load ≈ 3): `small` 117 / 167 / 200 / 267 ms (p50 / p95 / p99 / max), `colossal` 133 / 200 / 250 / 350 ms; aggregate-zoom pans 100 ms p50 (`small`) vs 167 ms (`colossal`). The richer intermediate-zoom haze costs roughly 15–50 ms per frame of software rasterisation at aggregate zooms; star-list and deep zooms stay within ~15 ms of `small`. Counters unchanged in kind: caches at their caps (256 / 384), ≤ 64 tiles and ≤ 7 680 stars + 3 840 impostors per view, ≤ 69 requests in flight, heap peak 59 MB, and no tile is requested for a placeholder seed any more.

What this shows: frame time, tiles held, requests on the wire and tiles per view are the same order for 683 stars and 2.9 billion — they are bounded by the screen and the caches. What it does not show: real-GPU frame rates (not measurable here), or behaviour on a slow network (localhost).

### 9.7 Known limits

- Software-GL numbers only; 60 fps on a GPU is expected from the instance counts (≤ ~8 000 stars + ~4 000 impostors per view) but was not measured.
- A `colossal` view draws up to ~8k representative stars + 4k impostors at aggregate zooms versus ≤ 700 stars for `small`; the JS heap peaks higher accordingly (tens of MB, bounded by the LRUs — 384 tiles × ≤ 192 primitives).
- Mid-zoom haze of a larger galaxy is the galaxy-scale nebula plus view-following procedural cloud detail (not data): it is continuous and deterministic, but the cloud shapes carry no catalog information below the impostor grid.
- Representative stars of tiles whose lattice skips cells are nudged off their catalog positions (≤ half a lattice stride; ≤ 62 units on the two levels above the last aggregate level), and tiles wider than 40 cells are *population-styled* (rank-based brightness/size, a stable share of warm colours), so a double-click dive from a very coarse view lands near, not on, a star.
- The fog-of-war veil is keyed to physical zoom: beyond the playable region a larger galaxy is veiled (dark) from system zoom on, exactly as the small galaxy is away from known systems. A dive to a lit, resolved system must target the match's active region.
- The Canvas2D fallback layer and the offline demo world are `small`-only.
- Only the galaxy scales. The simulation's active set, the overlay endpoint and persistence are still sized for a bounded playable region (≤ 13×13 cells at bootstrap); a match that spreads over a colossal galaxy would need bbox-scoped overlay queries.
- Tile bodies are JSON; at `colossal` a cold first view of 64 aggregate tiles is ~1.2 MB uncompressed (~250 kB brotli). A binary tile format would cut this further.
