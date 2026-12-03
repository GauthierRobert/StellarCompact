---
name: lod-tiling
description: Use when implementing the galaxy spatial index, the quadtree/Hilbert tile scheme, tile payloads (aggregate vs star-list), viewport-driven tile fetching, tile caching/CDN, or the LOD cross-fade. This is the machinery that makes billions of stars perform like Google Maps. Read BEFORE touching anything about how galaxy data is partitioned, requested, or cached.
---

# LOD Tiling (billion-star scale)

The requirement: support up to **billions of stars** with **Google-Maps performance**. The only way this works is the slippy-map model: load only the screenful at the current zoom, never the whole catalog.

## The model
- Impose a **quadtree** over galactic space. Tile addressed by `(level, x, y)` (quadkey), like slippy-map `z/x/y`.
- **Coarse tiles (zoomed out)** carry an **aggregate**: a density/brightness field (precomputed density image or a few hundred impostor stars) + colour stats. This renders the galaxy glow/arms — NOT individual stars.
- **Fine tiles (zoomed in)** carry the **actual star list** for a tiny region (hundreds–few thousand). Every star carries its stable id (`localId`, unsigned decimal string) and nothing mutable: the tile body must stay a pure function of `(seed, shape, level, x, y, schemaVersion)`. Active systems are joined client-side via the overlay layer, which names each active system's star id.
- **Hilbert-curve** cell ordering for spatial locality (good cache/CDN behaviour; prefix-matching range queries).

## Galaxy shapes (size is a parameter)
- A galaxy has a **shape**: `small` (r 1 000, ~683 stars), `medium` (16 000, ~1.75e5), `large` (128 000, ~1.12e7), `colossal` (2 048 000, ~2.87e9). Each is the small galaxy magnified by `2^k` (`stellar_galaxy::GalaxyShape`, TS `GALAXY_SHAPES`). Never add a second set of constants — derive from the shape.
- **The LOD split is derived**: a level is a star list only when its densest tile's expected population fits `STAR_LIST_BUDGET` (512) ⇒ `starListMinLevel = 3 + k`; a star-list tile is ≤ 5×5 cells in every shape. `MAX_LEVEL = 20` everywhere.
- **Aggregate tiles are bounded for any footprint**: 8×8 density impostors (≤ 64) + representative stars from a *nested* lattice of ≤ 16×16 cells, brightest first, ≤ 128 (`aggregate::summarise`). Nested ⇒ zooming only adds stars. Never enumerate an aggregate footprint — a level-0 colossal tile holds ~3e9 stars.
- **Shape is part of tile identity**: `?shape=` on the URL (absent = small, the historical URL), `shape` in the body, in the ETag (small keeps the historical tag) and in every cache key (server `TileKey`, client `tileKey` → `seed@shape/l/x/y`).
- Games carry their shape: `GameSummary.galaxy { shape, rMax, starListMinLevel, maxLevel, expectedStars }`; the client derives everything from `rMax` (`shapeForRMax`).
- Must-pass proofs when touching this: `cargo test -p stellar-galaxy --test galaxy_scale --test ts_parity`, the server test `generation_is_bounded_at_every_level_of_every_shape`, `frontend/src/app/features/galaxy/galaxy-scale.spec.ts`, and the fly-through `frontend/e2e/galaxy-scale.perf.mjs`.

## Client behaviour
- The fetched level is the zoom level **coarsened until the covering set fits `MAX_TILES_PER_VIEW` (64)** (`effectiveTileLevel`) — at any level, aggregate or star list. Never truncate the covering set.
- While tiles load, draw placeholders from the cache (`TileManager.snapshot`): the tile's cached children, else its nearest cached ancestor clipped to the tile. A slow tile is never a hole.
- Abort requests the current view no longer covers (`cancelExcept`); both LRUs are bounded (256 payloads, 384 mapped).
- Compute visible tiles from camera bbox + zoom; fetch only those.
- Cross-fade tile levels by alpha across a zoom boundary (seamless LOD).
- Cache fetched tiles client-side (LRU by quadkey); evict off-screen.
- Per-frame data in flight ≈ constant regardless of total catalog size — that is the whole point.

## Server behaviour
- Tile endpoint: `GET /api/galaxy/{seed}/tile/{level}/{x}/{y}[?shape=…]` (tile schema v3).
- Generate on miss: coarse → evaluate density field over region; fine → enumerate procedural stars (seeded). Active-system state is NOT merged into the tile (it would go stale in an immutable cache); it is the overlay layer's job.
- Scenery tiles are **immutable** for a seed → long TTL + CDN + ETag by (seed,shape,level,x,y,schemaVersion).
- **Active overlay is a SEPARATE thin layer** (ownership/fleets/routes), fetched by bbox or streamed over WS, composited client-side. Never bake it into star tiles (keeps star tiles cacheable while state changes every tick).

## Invariants
- Tiles are derivable from seed at any time; the cache is an optimisation, never the source of truth.
- The simulation never iterates tiles or the full catalog — it only touches active systems (see game-engine-determinism + procedural-galaxy skills).

## Phasing
1. Small galaxies: skip tiling, ship fixed dataset (PoC).
2. Add WebGL2 renderer (same data contract).
3. Add tile service + procedural generator → unlocks 10^9.
4. Floating origin + CDN + pre-bake → Google-Maps-everywhere.

## References
- `docs/architecture/02-galaxy-scale.md` (full strategy)
- `docs/specs/rest-api.md` (tile + overlay endpoints)
- Cross-skill: `galaxy-rendering`, `procedural-galaxy`.
