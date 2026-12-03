---
name: galaxy-rendering
description: Use when building or modifying the galaxy visual renderer — WebGL2 star fields, instanced point sprites, additive bloom, diffraction spikes, nebulosity, planet shading, or porting the canvas PoC to production. Triggers on tasks mentioning the galaxy map, star rendering, zoom/pan, LOD cross-fade, or anything visual in the frontend galaxy view. Read BEFORE writing any rendering code.
---

# Galaxy Rendering

The galaxy view is the signature of this game. It must look like real astrophotography and pan/zoom like Google Maps. This skill encodes the hard-won rendering approach proven in the PoC (`poc/`) and the production target.

## Mandatory principles
1. **Detail is a function of zoom.** Never draw planets, orbits, routes, or labels at galaxy scale. They fade in only when a system is large on screen. (PoC `detailA`/`systemA` ramps.) This is the #1 cause of the "crowded petri dish" failure mode — avoid it.
2. **Black space, not grey.** Stars are light on a near-black void; depth comes from additive blending of glows, not from a flat background.
3. **Stars stay point-like.** Size grows only gently with zoom. Stars are distant suns, not balls filling space.
4. **Bounded per-frame work.** Cost scales with screen+zoom, never with catalog size. You only ever render a screenful.
5. **No popping.** Cross-fade adjacent LOD tiles/levels by alpha; rely on procedural continuity. Hard band-switches are forbidden.

## Production rendering (WebGL2)
- Render visible stars as **instanced point sprites**: one draw call, compact per-instance buffer (x,y, color, size, brightness).
- **Additive blending** + a **bloom post-pass** for the luminous look; diffraction spikes only on the brightest/largest stars.
- **Aggregate (coarse) tiles** render as a textured density quad — the zoomed-out galaxy is a few textured quads, not millions of points.
- **Floating origin:** periodically re-centre world coords on the camera to avoid float32 breakdown at deep zoom.
- HUD/labels/panels are Angular DOM/canvas overlaid on the WebGL canvas, driven by signals.

## Rendering at galaxy scale (shapes up to ~3e9 stars)
- **Never assume `rMax = 1000`.** The radius arrives with the match (`GameSummary.galaxy.rMax` → `[rMax]` input → `CameraStore.setRMax`). Shaders work in *normalised* galaxy coordinates (`r · 1000 / uRmax`), so every shape is the same picture at the same zoom factor.
- **Zoom range follows the shape:** `CameraStore.zMax() = 15 + log2(rMax / 1000)` (26 for colossal — 8+ orders of magnitude). Clamp with `camera.zMax()`, never the `CAMERA_ZMAX` constant (that is the small-galaxy value).
- **float32 never sees a world coordinate.** Star instances and the camera are uploaded relative to the floating origin (re-based when the camera drifts > 16 384 px). Anything else that reaches the GPU must be wrapped/re-based too: the background dusting uses the camera wrapped to `BG_WORLD_PERIOD` (`wrapToPeriod`), time-based phases are wrapped to their period. At r = 2e6 a raw float32 world coordinate has 0.25-unit steps = thousands of pixels at depth.
- **Aggregate tiles draw glow + representative stars.** `TileManager` maps an aggregate tile's `stars[]` as ordinary stars; they are the same ids the star lists carry, so the aggregate→star-list boundary only adds stars.
- **Per-frame work is bounded by the view:** ≤ 64 tiles per level (two levels while cross-fading), each ≤ 128 representative stars + 64 impostors or a ≤ 5×5-cell star list. The minimap draws the normalised density field and markers — it never enumerates stars.
- **Key detail ramps to PHYSICAL depth, never raw zoom.** "How much detail" (haze hand-off, fog veil, landmark/label gates, scale tier) depends on pixels per world unit: use `camera.physicalLevelF()` / `physicalZoomFactor()` on the CPU and `sizeK = max(uRmax/1000, 1)` in shaders. Raw `levelF`/`zoomFactor` is only for "is the whole galaxy on screen". Every such expression must reduce exactly to the historical one at `rMax = 1000` (small renders pixel-identically).
- **Intermediate zooms need their own richness:** larger shapes have many levels between overview and resolved stars. There the nebula keeps going with view-following cloud detail (`fbmP`, lattice-periodic so float32-safe), impostors are jittered + spacing-sized (no dot lattice), and representative stars are de-gridded and population-styled (`ditherRepresentatives`). Any new noise in the nebula shader fed with world-scale coordinates must wrap its hash input.
- The diagnostics probes are opt-in: dev mode or `?diag=1` (`diagnosticsEnabled`).
- Prove changes with `frontend/e2e/galaxy-scale.perf.mjs` (small vs colossal fly-through) and LOOK at the screenshots.

## Camera & motion (carry over from PoC, proven good)
- Exponential zoom: `scale = base^z`. Each zoom step multiplies scale.
- **Target vs rendered** camera state; ease rendered → target each frame with frame-rate-independent damping (`exp(-rate*dt)`).
- Momentum/fling on drag release; cursor-anchored zoom.

## Spectral colour
Approximate blackbody by class O→M (blue-white → orange-red); weight the population toward cool dwarfs for realism. Palette lives in shared config, mirrored from the catalog generator.

## What NOT to do
- Don't use Canvas2D for the production renderer beyond ~10^4 stars (fine for small-galaxy PoC only).
- Don't load the whole catalog. Pull tiles by viewport (see lod-tiling skill).
- Don't bake live game state (ownership/fleets) into star tiles; composite the thin overlay on top.

## References
- `poc/galaxy-navigator.html` — the canvas reference (v8): zoom-gated detail, black space, point stars, de-scribbled routes.
- `docs/architecture/02-galaxy-scale.md` — the tile/LOD/scale strategy this renders.
- Cross-skill: `lod-tiling`, `procedural-galaxy`.
