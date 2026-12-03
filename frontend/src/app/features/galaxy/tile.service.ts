import { Injectable, inject } from '@angular/core';
import { HttpClient } from '@angular/common/http';
import { DemoModeService } from '../../services/demo-mode.service';
import type { WorldBbox } from '../../stores';
import { IMPOSTOR_GRID, SMALL_SHAPE, shapeForRMax, type GalaxyShape } from './catalog-generator';
import {
  normalizeBrightness,
  normalizeSize,
  spectralIndex,
  starIdHash,
  type RenderAggregate,
  type RenderStar,
} from './render-model';

/**
 * Galaxy tile service — fetches LOD tiles from the E8-04 REST endpoint and maps
 * their payloads into the renderer decoupled RenderStar / RenderAggregate
 * inputs.
 *
 *   GET /api/galaxy/{seed}/tile/{level}/{x}/{y}[?shape=medium|large|colossal]
 *     to AggregateTile (levels below the shape's first star-list level)
 *      | StarListTile (from it down to MAX_LEVEL)
 *
 * The galaxy SHAPE (size class) decides where that boundary is: level 3 for the
 * small galaxy, level 14 for the billion-star `colossal` one (GalaxyShape in
 * catalog-generator.ts). Everything here is bounded by the screen — tiles per
 * view, cache entries, requests in flight — never by the galaxy's star count.
 *
 * Caching (E8-05): the endpoint sends Cache-Control immutable + ETag, so the
 * browser HTTP cache de-dupes repeat fetches across reloads. On top of that we
 * keep a bounded in-memory **LRU keyed by quadkey** (seed/level/x/y) of the
 * resolved payload promises, so panning back over a region is an in-process
 * cache HIT (no HTTP at all) and one tile is in flight at most once per address.
 * The LRU is capacity-bounded → memory O(capacity), never O(catalog) — the
 * scale-discipline invariant. We do NOT set conditional headers ourselves — the
 * browser owns revalidation; the immutable scenery tiles never actually change.
 *
 * The tile-grid maths mirror the backend QuadTileScheme/TileGrid exactly so
 * client tile addresses are byte-identical to what the server serves.
 */

// Tile-grid constants — MUST match backend QuadTileScheme.java / TileGrid.java.
// E8-04 widened the served depth from the E6-03 6-level small tier to the full
// deep-zoom descent (level 20: a tile spans 2000/2^20 ≈ 0.0019 units, far below
// CELL_SIZE = 50, i.e. individual-star scale). The client mirrors that so it can
// keep descending instead of stalling at level 6.
export const TILE_MAX_LEVEL = 20;
export const TILE_STAR_LIST_MIN_LEVEL = 3;
export const MAX_TILES_PER_VIEW = 64;
/**
 * Client-side payload-LRU capacity (bounded data-in-flight; scale discipline).
 * A viewport touches at most MAX_TILES_PER_VIEW tiles at one level plus the
 * adjacent cross-fade level; a few hundred entries is ample working-set headroom
 * while panning, and the cap guarantees memory is O(capacity), never O(catalog).
 */
export const TILE_CACHE_CAPACITY = 256;
/**
 * Continuous-LOD bias: the discrete tile level at camera exponent z is
 * round(z + LOD_LEVEL_BIAS). At fit (z = 0) this picks level 3 — the first
 * star-list level (the galaxy resolves into stars exactly as the PoC zoom does).
 */
export const LOD_LEVEL_BIAS = 3;
/**
 * Half-width (in z units) of the cross-fade window around each integer
 * level-boundary. Within ±this of a boundary both the outgoing and incoming
 * levels are rendered, blended by alpha, so the LOD swap never pops. 0.5 means
 * the fade spans the whole interval between two levels (always blending toward
 * the nearer neighbour); a smaller value gives a sharper but still pop-free swap.
 */
export const LOD_FADE_HALF_WIDTH = 0.35;

// Wire DTOs — mirror the tile service payload (docs/specs/rest-api.md, "Galaxy
// tiles"; backend/crates/server/src/tiles/payload.rs), `kind` discriminator.
// Tile schemaVersion 2: `localId` is the star's 64-bit id as an UNSIGNED DECIMAL
// STRING (a JSON number would lose precision above 2^53), and the server no
// longer sends `activeSystemId` — an immutable, year-cached tile cannot carry a
// pointer that changes during a match; the overlay layer carries the join.
export interface TileBbox {
  readonly minX: number;
  readonly minY: number;
  readonly maxX: number;
  readonly maxY: number;
}

export interface ImpostorDto {
  readonly x: number;
  readonly y: number;
  readonly weight: number;
}

export interface ColorStatsDto {
  readonly avgDensity: number;
  readonly peakDensity: number;
  readonly sampleCount: number;
  /** Estimated stars in the footprint (schema 3; the footprint is never counted). */
  readonly estimatedStars?: number;
}

export interface AggregateTileDto {
  readonly kind: 'aggregate';
  readonly level: number;
  readonly x: number;
  readonly y: number;
  /** Galaxy shape name (schema 3). */
  readonly shape?: string;
  readonly bbox: TileBbox;
  readonly impostors: readonly ImpostorDto[];
  /**
   * Representative stars (schema 3): a bounded sample of REAL catalog stars of
   * the footprint, brightest first (<= 128). The sample lattice is nested
   * between levels, so these stars persist as the camera zooms in — the
   * aggregate → star-list hand-off only ever adds stars.
   */
  readonly stars?: readonly StarDto[];
  readonly colorStats: ColorStatsDto;
  readonly schemaVersion: number;
}

export interface StarDto {
  /**
   * The star's stable seed-derived id as an unsigned decimal string — the same
   * form as the client generator's `CatalogStar.id`. Never parse it to a number.
   */
  readonly localId: string;
  readonly x: number;
  readonly y: number;
  readonly spectral: string;
  readonly brightness: number;
  readonly size: number;
  /**
   * Live system id. NEVER present on a server tile (see above); only the
   * in-process demo world sets it on the tiles it synthesises locally.
   */
  readonly activeSystemId?: number | null;
}

export interface StarListTileDto {
  readonly kind: 'starlist';
  readonly level: number;
  readonly x: number;
  readonly y: number;
  readonly bbox: TileBbox;
  readonly stars: readonly StarDto[];
  readonly schemaVersion: number;
}

export type TilePayloadDto = AggregateTileDto | StarListTileDto;

export interface TileAddress {
  readonly level: number;
  readonly x: number;
  readonly y: number;
}

// Pure tile-grid maths (exported for unit tests) — mirror TileGrid.java
export function tilesPerAxis(level: number): number {
  return 1 << level;
}

export function tileSide(level: number, rMax: number): number {
  return (2 * rMax) / tilesPerAxis(level);
}

export function isStarListLevel(level: number, shape: GalaxyShape = SMALL_SHAPE): boolean {
  return level >= shape.starListMinLevel;
}

/**
 * Map the camera continuous LOD exponent (camera.levelF, the eased zoom
 * exponent z) to a discrete tile level in [0, MAX_LEVEL].
 *
 * The camera scale is fit * BASE^z, so each unit of z doubles the on-screen
 * size, matching one extra quadtree level (each level halves the tile span).
 * We bias by +3 so that at fit (z=0, whole galaxy on screen) we pull a coarse
 * aggregate level, crossing into the star-list tiers (level 3) as the user zooms
 * in — exactly the PoC "stars resolve as you zoom" behaviour.
 */
export function levelForZoom(levelF: number): number {
  const lvl = Math.round(levelF + LOD_LEVEL_BIAS);
  return lvl < 0 ? 0 : lvl > TILE_MAX_LEVEL ? TILE_MAX_LEVEL : lvl;
}

/**
 * The continuous (un-rounded, clamped) tile level for camera exponent z.
 * Its fractional part drives the cross-fade; `Math.round` of it is levelForZoom.
 */
export function levelFracForZoom(levelF: number): number {
  const lf = levelF + LOD_LEVEL_BIAS;
  return lf < 0 ? 0 : lf > TILE_MAX_LEVEL ? TILE_MAX_LEVEL : lf;
}

/** A cross-fade plan: which two tile levels to draw this frame and at what alpha. */
export interface LodTransition {
  /** The dominant (nearest) discrete level — the one we are settling toward. */
  readonly primary: number;
  /** Its blend weight in (0,1]. 1 when no fade is in progress. */
  readonly primaryWeight: number;
  /**
   * The adjacent level being faded in/out, or null when we are far enough from a
   * boundary that only `primary` is needed (no second fetch, no blending).
   */
  readonly secondary: number | null;
  /** Secondary blend weight in [0,1). 0 when `secondary` is null. */
  readonly secondaryWeight: number;
}

/**
 * Compute the LOD cross-fade plan for a continuous camera level (E8-05).
 *
 * Detail is a function of zoom, but a HARD swap at each integer boundary pops.
 * Instead, within ±LOD_FADE_HALF_WIDTH of a boundary we render BOTH the
 * outgoing and incoming levels and blend them by alpha: the level we are leaving
 * fades out as the level we are entering fades in, summing to ~1 so total
 * brightness is preserved (additive renderer). Outside the window only the
 * nearest level is drawn (secondary = null → no extra tiles fetched), keeping
 * per-frame work bounded.
 *
 * The schedule is symmetric and continuous in `levelF`: at a boundary the two
 * neighbours are each at 0.5; one frame either side they shift smoothly, so the
 * transition is seamless in both zoom directions.
 */
export function lodTransition(levelF: number): LodTransition {
  const lf = levelFracForZoom(levelF);
  const nearest = Math.round(lf);
  const frac = lf - nearest; // in [-0.5, 0.5]
  const dist = Math.abs(frac);
  // Far from a boundary → single level, full weight, no second fetch.
  if (dist <= 0.5 - LOD_FADE_HALF_WIDTH) {
    return {
      primary: nearest,
      primaryWeight: 1,
      secondary: null,
      secondaryWeight: 0,
    };
  }
  // Inside the fade window: blend toward the neighbour on the far side of the
  // boundary. t = 0 at the window edge (neighbour just appearing) → 0.5 at the
  // boundary itself (50/50).
  const neighbour = nearest + (frac >= 0 ? 1 : -1);
  const clampedNeighbour =
    neighbour < 0 ? 0 : neighbour > TILE_MAX_LEVEL ? TILE_MAX_LEVEL : neighbour;
  if (clampedNeighbour === nearest) {
    // At the grid edge there is no neighbour to fade to.
    return {
      primary: nearest,
      primaryWeight: 1,
      secondary: null,
      secondaryWeight: 0,
    };
  }
  // Linear ramp: secondary weight rises from 0 at the window edge to 0.5 at the
  // boundary; primary = 1 - secondary so the pair never exceeds full brightness.
  const into = (dist - (0.5 - LOD_FADE_HALF_WIDTH)) / LOD_FADE_HALF_WIDTH; // 0..1
  const secondaryWeight = 0.5 * into;
  return {
    primary: nearest,
    primaryWeight: 1 - secondaryWeight,
    secondary: clampedNeighbour,
    secondaryWeight,
  };
}

/** Inclusive tile-index range covering a world bbox at one level. */
export interface TileRange {
  readonly level: number;
  readonly x0: number;
  readonly x1: number;
  readonly y0: number;
  readonly y1: number;
}

/** The (grid-clamped, inclusive) tile-index range covering `bbox` at `level`. */
export function tileRangeForBbox(bbox: WorldBbox, level: number, rMax: number): TileRange {
  const n = tilesPerAxis(level);
  const side = tileSide(level, rMax);
  const toIdx = (w: number): number => Math.floor((w + rMax) / side);
  const clamp = (i: number): number => (i < 0 ? 0 : i >= n ? n - 1 : i);
  return {
    level,
    x0: clamp(toIdx(bbox.minX)),
    x1: clamp(toIdx(bbox.maxX)),
    y0: clamp(toIdx(bbox.minY)),
    y1: clamp(toIdx(bbox.maxY)),
  };
}

/** Number of tiles in a range. */
export function tileRangeCount(r: TileRange): number {
  return (r.x1 - r.x0 + 1) * (r.y1 - r.y0 + 1);
}

/**
 * The level actually fetched for a viewport: the nominal zoom level, coarsened
 * until the covering tile set fits in MAX_TILES_PER_VIEW.
 *
 * The nominal level is chosen from zoom alone, so on a wide / high-resolution
 * viewport its covering set can be several hundred tiles. Truncating that set
 * at the cap (the old behaviour) silently dropped the bottom rows of the screen.
 *
 * Two regimes, both bounded by the SCREEN and never by the galaxy:
 *  - star-list levels: a star-list tile carries every star inside its bbox, so
 *    a coarser star-list level shows the same stars with fewer, larger requests;
 *  - aggregate levels (a billion-star galaxy has 14 of them): a coarser
 *    aggregate level is the same glow + a sparser representative-star sample.
 * A star-list level is only traded for an aggregate one when even the FIRST
 * star-list level of the shape would exceed the budget (a very large viewport):
 * detail then resolves one zoom step later instead of dropping tiles.
 */
export function effectiveTileLevel(
  bbox: WorldBbox,
  level: number,
  rMax: number,
  shape: GalaxyShape = shapeForRMax(rMax),
): number {
  let lvl = level;
  while (lvl > 0 && tileRangeCount(tileRangeForBbox(bbox, lvl, rMax)) > MAX_TILES_PER_VIEW) {
    lvl--;
  }
  // (For the small galaxy this never leaves the star-list levels: its first
  // star-list level, 3, has 64 tiles in total — exactly the budget.)
  void shape;
  return lvl;
}

/**
 * Enumerate the tile addresses covering a world bbox at a given level.
 * Inclusive-min / clamped to the grid, capped at MAX_TILES_PER_VIEW so a single
 * frame never fans out unbounded work (scale-discipline invariant). Callers
 * that must not lose coverage pick the level with effectiveTileLevel() first.
 */
export function tilesForBbox(bbox: WorldBbox, level: number, rMax: number): TileAddress[] {
  const { x0, x1, y0, y1 } = tileRangeForBbox(bbox, level, rMax);
  const out: TileAddress[] = [];
  for (let y = y0; y <= y1; y++) {
    for (let x = x0; x <= x1; x++) {
      out.push({ level, x, y });
      if (out.length >= MAX_TILES_PER_VIEW) {
        return out;
      }
    }
  }
  return out;
}

/**
 * Stable cache/quadkey string for a tile address under a seed and shape. The
 * shape is part of the key (the same address in two shapes is two unrelated
 * tiles); `small` keeps the historical shape-less spelling.
 */
export function tileKey(seed: string, a: TileAddress, shape: GalaxyShape = SMALL_SHAPE): string {
  const prefix = shape === SMALL_SHAPE ? seed : `${seed}@${shape.name}`;
  return `${prefix}/${a.level}/${a.x}/${a.y}`;
}

/** Rejection reason for a tile request cancelled because it left the viewport. */
export class TileAbortedError extends Error {
  constructor() {
    super('tile request aborted');
    this.name = 'TileAbortedError';
  }
}

/** Structural check of an untrusted tile payload before it reaches the renderer. */
export function isTilePayload(v: unknown): v is TilePayloadDto {
  if (typeof v !== 'object' || v === null) {
    return false;
  }
  const t = v as { kind?: unknown; stars?: unknown; impostors?: unknown };
  return (
    (t.kind === 'starlist' && Array.isArray(t.stars)) ||
    (t.kind === 'aggregate' && Array.isArray(t.impostors))
  );
}

/**
 * The tile URL. The small galaxy keeps the original shape-less URL (one cache
 * key per tile, unchanged); every other shape is selected with `?shape=`.
 */
export function tileUrl(seed: string, addr: TileAddress, shape: GalaxyShape = SMALL_SHAPE): string {
  const base = `/api/galaxy/${encodeURIComponent(seed)}/tile/${addr.level}/${addr.x}/${addr.y}`;
  return shape === SMALL_SHAPE ? base : `${base}?shape=${shape.name}`;
}

// Render-input mapping (pure, exported for tests)
export function toRenderStar(s: StarDto): RenderStar {
  const k = spectralIndex(s.spectral);
  return {
    id: starIdHash(s.localId),
    starId: s.localId,
    x: s.x,
    y: s.y,
    k,
    b: normalizeBrightness(s.brightness),
    sz: normalizeSize(s.size),
    g: k <= 1 && s.size >= 4 ? 1 : 0,
    activeSystemId: s.activeSystemId ?? null,
  };
}

export function toRenderAggregates(t: AggregateTileDto): RenderAggregate[] {
  if (t.shape === undefined || t.shape === SMALL_SHAPE.name) {
    // The small galaxy keeps its historical impostors exactly.
    return t.impostors.map((im) => ({ x: im.x, y: im.y, weight: im.weight }));
  }
  // Larger shapes: the 8x8 sample grid is regular, and drawn as fixed-size
  // blobs it reads as a dot lattice. Each impostor is nudged off its lattice
  // point by a stable offset hashed from its own position (same tile ⇒ same
  // offsets, every frame and every zoom) and carries the sample spacing so the
  // draw layer can size the blob to merge with its neighbours.
  const spacing = (t.bbox.maxX - t.bbox.minX) / IMPOSTOR_GRID;
  return t.impostors.map((im) => {
    const ix = Math.round((im.x - t.bbox.minX) / spacing - 0.5);
    const iy = Math.round((im.y - t.bbox.minY) / spacing - 0.5);
    let h = Math.imul((t.level * 73856093) ^ ((t.x * 8 + ix) * 19349663), 0x85ebca6b) >>> 0;
    h = Math.imul(h ^ ((t.y * 8 + iy) * 83492791) ^ (h >>> 15), 0xc2b2ae35) >>> 0;
    h = Math.imul(h ^ (h >>> 13), 0x5bd1e995) >>> 0;
    h ^= h >>> 15;
    let g = Math.imul(h ^ 0x9e3779b9, 0x27d4eb2f) >>> 0;
    g ^= g >>> 15;
    const u = (h >>> 0) / 4294967296 - 0.5;
    const v = (g >>> 0) / 4294967296 - 0.5;
    return { x: im.x + u * spacing * 0.9, y: im.y + v * spacing * 0.9, weight: im.weight, spacing };
  });
}

@Injectable({ providedIn: 'root' })
export class TileService {
  private readonly http = inject(HttpClient);
  private readonly demo = inject(DemoModeService);

  /**
   * Bounded LRU keyed by quadkey (seed/level/x/y) of resolved-payload promises.
   * A Map preserves insertion order, so the oldest key is `keys().next()`; we
   * re-insert on access to mark it most-recently-used and evict from the front
   * once we exceed TILE_CACHE_CAPACITY. Holding the PROMISE (not the value)
   * coalesces concurrent fetches and survives in-flight panning.
   */
  private readonly cache = new Map<string, Promise<TilePayloadDto>>();
  private readonly capacity = TILE_CACHE_CAPACITY;
  /** Cancel handles for requests still on the wire, keyed like the cache. */
  private readonly inFlight = new Map<string, () => void>();

  private key(seed: string, a: TileAddress, shape: GalaxyShape = SMALL_SHAPE): string {
    return tileKey(seed, a, shape);
  }

  /** Mark a key most-recently-used (move to the end of the Map order). */
  private touch(k: string, p: Promise<TilePayloadDto>): void {
    this.cache.delete(k);
    this.cache.set(k, p);
    this.evictIfNeeded();
  }

  /** Evict the least-recently-used entries until within capacity. */
  private evictIfNeeded(): void {
    while (this.cache.size > this.capacity) {
      const oldest = this.cache.keys().next().value;
      if (oldest === undefined) {
        return;
      }
      this.cache.delete(oldest);
    }
  }

  /** Whether an address is currently cached (in-flight or resolved). For tests. */
  hasCached(seed: string, addr: TileAddress, shape: GalaxyShape = SMALL_SHAPE): boolean {
    return this.cache.has(this.key(seed, addr, shape));
  }

  private started = 0;
  /** Tile HTTP requests started since construction (diagnostics). */
  get requestsStarted(): number {
    return this.started;
  }

  /** Current LRU occupancy — bounded by TILE_CACHE_CAPACITY. For tests/diagnostics. */
  get cacheSize(): number {
    return this.cache.size;
  }

  /** Number of tile requests currently on the wire. For tests/diagnostics. */
  get inFlightCount(): number {
    return this.inFlight.size;
  }

  fetchTile(
    seed: string,
    addr: TileAddress,
    shape: GalaxyShape = SMALL_SHAPE,
  ): Promise<TilePayloadDto> {
    // Offline/demo galaxy: synthesise the tile from the in-process demo world
    // instead of hitting the backend, so the renderer has stars (and active
    // systems) with zero network. No-op when demo mode is inactive.
    if (this.demo.isActive() && shape === SMALL_SHAPE) {
      const local = this.demo.localTile(seed, addr);
      if (local) {
        return Promise.resolve(local);
      }
    }
    const k = this.key(seed, addr, shape);
    const hit = this.cache.get(k);
    if (hit) {
      // Cache HIT: refresh recency, return the same promise (no HTTP).
      this.touch(k, hit);
      return hit;
    }
    const url = tileUrl(seed, addr, shape);
    this.started++;
    const p: Promise<TilePayloadDto> = new Promise<TilePayloadDto>((resolve, reject) => {
      // Bookkeeping is released synchronously (and only if this request still
      // owns the key) so a cancel followed by an immediate re-request of the
      // same tile cannot have its entry removed by the old request settling.
      const release = (): void => {
        if (this.inFlight.get(k) === cancel) {
          this.inFlight.delete(k);
        }
      };
      // Subscribe directly (not firstValueFrom) so the request can be torn
      // down: unsubscribing aborts the underlying fetch().
      const sub = this.http.get<unknown>(url).subscribe({
        next: (body) => {
          release();
          if (isTilePayload(body)) {
            resolve(body);
          } else {
            reject(new Error(`Malformed tile payload for ${url}`));
          }
        },
        error: (err: unknown) => {
          release();
          reject(err);
        },
      });
      const cancel = (): void => {
        release();
        // Drop the aborted promise from the LRU now (not a microtask later) so
        // an immediate re-request starts a fresh fetch instead of a cache hit
        // on a rejected promise.
        if (this.cache.get(k) === p) {
          this.cache.delete(k);
        }
        sub.unsubscribe();
        reject(new TileAbortedError());
      };
      if (!sub.closed) {
        this.inFlight.set(k, cancel);
      }
    });
    // A failed/aborted fetch must not stick in the LRU (so a retry can
    // re-request). Guard on identity: the key may have been re-requested.
    p.catch(() => {
      if (this.cache.get(k) === p) {
        this.cache.delete(k);
      }
    });
    this.touch(k, p);
    return p;
  }

  /**
   * Abort every in-flight tile request whose quadkey is not in `wanted` — the
   * tiles that scrolled/zoomed off screen before they arrived. Resolved tiles
   * stay in the LRU; shared (still wanted) requests are untouched.
   */
  cancelExcept(wanted: ReadonlySet<string>): void {
    for (const [k, cancel] of [...this.inFlight]) {
      if (!wanted.has(k)) {
        cancel();
      }
    }
  }

  /**
   * Fetch an explicit address list. Returns the payloads that arrived plus the
   * number that genuinely failed (aborted requests are not failures), so the
   * caller can surface/retry an outage without one bad tile blanking the frame.
   */
  async fetchAddresses(
    seed: string,
    addrs: readonly TileAddress[],
    shape: GalaxyShape = SMALL_SHAPE,
  ): Promise<{ payloads: TilePayloadDto[]; failed: number }> {
    const settled = await Promise.allSettled(addrs.map((a) => this.fetchTile(seed, a, shape)));
    const payloads: TilePayloadDto[] = [];
    let failed = 0;
    for (const r of settled) {
      if (r.status === 'fulfilled') {
        payloads.push(r.value);
      } else if (!(r.reason instanceof TileAbortedError)) {
        failed++;
      }
    }
    return { payloads, failed };
  }

  /**
   * Fetch every tile covering `bbox` at an explicit discrete `level`. The tile
   * set is exactly tilesForBbox(bbox, level) — the covering set, never the whole
   * catalog. Failed tiles are dropped so one 4xx/5xx never blanks the frame.
   */
  async fetchVisibleAtLevel(
    seed: string,
    bbox: WorldBbox,
    level: number,
    rMax: number,
  ): Promise<TilePayloadDto[]> {
    const { payloads } = await this.fetchAddresses(seed, tilesForBbox(bbox, level, rMax));
    return payloads;
  }

  /**
   * Fetch the tiles covering `bbox` at the discrete LOD level chosen from the
   * camera exponent. Retained for callers that do not cross-fade; the
   * TileManager (E8-05) uses fetchVisibleAtLevel directly for the two blended
   * levels.
   */
  fetchVisible(
    seed: string,
    bbox: WorldBbox,
    levelF: number,
    rMax: number,
  ): Promise<TilePayloadDto[]> {
    return this.fetchVisibleAtLevel(seed, bbox, levelForZoom(levelF), rMax);
  }

  clear(): void {
    for (const cancel of [...this.inFlight.values()]) {
      cancel();
    }
    this.cache.clear();
  }
}
