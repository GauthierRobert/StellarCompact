import { Injectable, inject } from '@angular/core';
import type { WorldBbox } from '../../stores';
import { diagnosticsEnabled } from '../../stores/camera.store';
import {
  TileService,
  effectiveTileLevel,
  lodTransition,
  tileKey,
  tileRangeForBbox,
  tilesForBbox,
  toRenderAggregates,
  toRenderStar,
  type LodTransition,
  type TileAddress,
  type TileBbox,
  type TilePayloadDto,
} from './tile.service';
import { CATALOG_CONSTANTS, REP_GRID, shapeForRMax, type GalaxyShape } from './catalog-generator';
import type { RenderAggregate, RenderStar } from './render-model';

/**
 * Tile manager / scene assembler (E8-05) — the layer that sits BETWEEN the tile
 * source (TileService + the procedural generator) and the WebGL2 renderer.
 *
 * Responsibilities:
 *   1. Viewport tile selection: from the camera bbox + continuous zoom it picks
 *      the quadtree level(s) and the (x,y) tile range covering ONLY the screen
 *      — never the whole catalog (scale discipline). It delegates the addressing
 *      to TileService.tilesForBbox so the math stays byte-identical to the
 *      server's QuadTileScheme.
 *   2. Caching: a bounded render-mapped LRU keyed by quadkey holds the already-
 *      mapped RenderStar[]/RenderAggregate[] for each tile, so panning back over
 *      a region reuses the mapped arrays without re-decoding the payload (the raw
 *      payload promise LRU lives in TileService and de-dupes the HTTP fetch).
 *   3. LOD cross-fade: across a zoom boundary it fetches BOTH the outgoing and
 *      incoming levels and emits each level's stars/aggregates tagged with a
 *      blend weight (RenderStar.a / RenderAggregate.a). The renderer multiplies
 *      brightness by that weight, so the level we leave fades out as the level we
 *      enter fades in — no popping. Outside the fade window only one level is
 *      fetched (bounded data-in-flight).
 *
 *   4. Placeholders (map-app behaviour): `snapshot()` assembles, synchronously,
 *      whatever is already cached for the current view — each missing tile is
 *      stood in for by its nearest cached ancestor (clipped to the missing
 *      tile's footprint) or by its cached children. The component draws that
 *      immediately and swaps in the real tiles when `assemble()` resolves, so a
 *      slow tile shows coarser data, never a hole.
 *
 * Galaxy shape: the LOD split (aggregate vs star list) and the tile URL depend
 * on the galaxy's size class, derived from `rMax` (GalaxyShape). In a
 * billion-star galaxy 14 levels are aggregates; each aggregate tile carries a
 * bounded sample of real stars next to its density impostors, so every zoom
 * level shows a star field and the per-frame work stays O(screen).
 *
 * The manager owns NO drawing and NO camera logic; it produces the decoupled
 * RenderStar/RenderAggregate arrays the component folds into a RenderScene.
 */

/** Render-mapped LRU capacity (tiles). Bounded → memory O(capacity). */
export const MANAGER_CACHE_CAPACITY = 384;
/** How many levels up `snapshot()` looks for a cached ancestor placeholder. */
export const PLACEHOLDER_MAX_ANCESTORS = 6;

/**
 * The mapped render-input for a single tile. A star-list tile has stars only;
 * an aggregate tile has its density impostors AND its representative stars.
 */
interface MappedTile {
  readonly stars: readonly RenderStar[];
  readonly aggregates: readonly RenderAggregate[];
  readonly bbox: TileBbox;
}

/**
 * The assembled, cross-faded render input for a frame. `stars`/`aggregates` are
 * the concatenation of every active level's tiles, each entry already carrying
 * its level's blend weight in `.a`. Empty arrays are valid (nothing loaded yet).
 */
export interface LayeredScene {
  readonly stars: readonly RenderStar[];
  readonly aggregates: readonly RenderAggregate[];
  /** The transition plan used (exposed for diagnostics/tests). */
  readonly transition: LodTransition;
  /** Tiles of this view that failed to load (network/5xx); 0 when healthy. */
  readonly failedTiles: number;
}

/** A synchronous, cache-only assembly of a view (see TileManager.snapshot). */
export interface SceneSnapshot extends LayeredScene {
  /** Wanted tiles that were in the cache. */
  readonly ready: number;
  /** Wanted tiles drawn from a coarser/finer cached stand-in. */
  readonly placeholders: number;
  /** Wanted tiles with nothing cached to show yet. */
  readonly missing: number;
}

/**
 * The LOD plan actually fetched for a viewport: lodTransition() with each level
 * coarsened to fit the per-view tile budget (see effectiveTileLevel). When both
 * levels collapse to the same effective level the fade degenerates to a single
 * full-weight level (no double fetch, no double draw).
 */
export function viewTransition(bbox: WorldBbox, levelF: number, rMax: number): LodTransition {
  const shape = shapeForRMax(rMax);
  const t = lodTransition(levelF);
  const primary = effectiveTileLevel(bbox, t.primary, rMax, shape);
  const secondary =
    t.secondary === null ? null : effectiveTileLevel(bbox, t.secondary, rMax, shape);
  if (secondary === null || secondary === primary) {
    return { primary, primaryWeight: 1, secondary: null, secondaryWeight: 0 };
  }
  return { ...t, primary, secondary };
}

/**
 * A cheap string that changes exactly when the assembled scene would: the
 * effective level pair, the quantised cross-fade weight, and the covering tile
 * index range at each level. Compared per frame to decide whether to refetch —
 * so panning across a tile edge at ANY zoom pulls the newly visible tiles.
 */
export function viewKey(bbox: WorldBbox, levelF: number, rMax: number): string {
  const t = viewTransition(bbox, levelF, rMax);
  const p = tileRangeForBbox(bbox, t.primary, rMax);
  let key = `${p.level}:${p.x0}:${p.x1}:${p.y0}:${p.y1}`;
  if (t.secondary !== null) {
    const s = tileRangeForBbox(bbox, t.secondary, rMax);
    key += `|${s.level}:${s.x0}:${s.x1}:${s.y0}:${s.y1}|${Math.round(t.secondaryWeight * 8)}`;
  }
  return key;
}

/** Apply a blend weight to a mapped tile's stars (immutable copy). */
function withStarWeight(stars: readonly RenderStar[], weight: number): RenderStar[] {
  if (weight >= 1) {
    // Avoid the alloc when fully opaque (the common no-fade path).
    return stars as RenderStar[];
  }
  return stars.map((s) => ({ ...s, a: weight }));
}

function withAggWeight(aggs: readonly RenderAggregate[], weight: number): RenderAggregate[] {
  if (weight >= 1) {
    return aggs as RenderAggregate[];
  }
  return aggs.map((g) => ({ ...g, a: weight }));
}

function inside(b: TileBbox, x: number, y: number): boolean {
  return x >= b.minX && x < b.maxX && y >= b.minY && y < b.maxY;
}

/**
 * Aggregate tiles wider than this many placement cells sample their
 * representative stars from a lattice sparser than one cell in 2.5 — drawn at
 * their true positions those samples read as a regular grid of dots.
 */
export const DITHER_MIN_SPAN_CELLS = 40;

/**
 * De-grid the representative stars of a COARSE aggregate tile for drawing.
 *
 * The server samples representatives from a 16x16 lattice of placement cells
 * (see `summariseAggregate`). Near the star-list levels the lattice covers most
 * cells and the stars look naturally scattered; many levels up, the lattice
 * stride is thousands of cells while each star sits within one 50-unit cell of
 * its lattice point, so the sample is visibly a grid. At that scale a pixel
 * spans hundreds of cells and a single star's position carries no information,
 * so each star is displaced by a stable, id-seeded offset of up to half a
 * lattice stride (kept inside the tile). Tiles whose lattice samples every
 * cell (span ≤ REP_GRID: the last aggregate level) are returned untouched, and
 * star lists never pass through here: there every star is exactly where the
 * catalog puts it. Tiles wider than DITHER_MIN_SPAN_CELLS additionally get
 * population styling (see below).
 */
export function ditherRepresentatives(
  stars: readonly RenderStar[],
  bbox: TileBbox,
): readonly RenderStar[] {
  const side = bbox.maxX - bbox.minX;
  const spanCells = side / CATALOG_CONSTANTS.CELL_SIZE;
  if (stars.length === 0 || spanCells <= REP_GRID) {
    return stars; // every cell is sampled: nothing to de-grid
  }
  // Population styling only where a point no longer stands for itself.
  const styled = spanCells > DITHER_MIN_SPAN_CELLS;
  const stride = side / REP_GRID;
  const hi = side * (1 - 1e-9);
  const n = stars.length;
  return stars.map((st, i) => {
    // Decorrelated unit values from the stable per-star hash.
    const u = (Math.imul(st.id ^ 0x9e3779b9, 0x85ebca6b) >>> 0) / 4294967296;
    const v = (Math.imul(st.id ^ 0x7f4a7c15, 0xc2b2ae35) >>> 0) / 4294967296;
    const w = (Math.imul(st.id ^ 0x2545f491, 0x27d4eb2f) >>> 0) / 4294967296;
    const dx = Math.min(hi, Math.max(0, st.x - bbox.minX + (u - 0.5) * stride));
    const dy = Math.min(hi, Math.max(0, st.y - bbox.minY + (v - 0.5) * stride));
    if (!styled) {
      // Two or three levels above the star lists the lattice skips only every
      // second or third cell: nudge by at most half a stride (≤ 62 units) to
      // break the cell columns, and keep the star's own attributes.
      return { ...st, x: bbox.minX + dx, y: bbox.minY + dy };
    }
    // Population styling. The tile lists its sample brightest-first, so every
    // representative is a near-identical luminous star and the field reads as
    // uniform white dots. Each drawn point stands for millions of stars here,
    // so give the field the look of a population: brightness and size fall off
    // with rank (a few beacons, many faint), and a stable, id-seeded share of
    // the points takes the warm colours of the unseen dwarf majority.
    const rank = n > 1 ? i / (n - 1) : 0;
    const dim = 1 - 0.62 * Math.pow(rank, 0.55);
    let k = st.k;
    let b = st.b * dim;
    if (w < 0.16) {
      k = 6; // M — red
      b *= 0.8;
    } else if (w < 0.36) {
      k = 5; // K — orange
      b *= 0.88;
    } else if (w < 0.52) {
      k = 4; // G — yellow
    }
    return {
      ...st,
      x: bbox.minX + dx,
      y: bbox.minY + dy,
      k,
      b,
      sz: st.sz * (0.72 + 0.5 * dim),
      g: rank < 0.04 ? st.g : 0,
    };
  });
}

/** World footprint of a tile address (mirrors the server's tile bounds). */
export function tileBbox(a: TileAddress, rMax: number): TileBbox {
  const side = (2 * rMax) / 2 ** a.level;
  const minX = -rMax + a.x * side;
  const minY = -rMax + a.y * side;
  return { minX, minY, maxX: minX + side, maxY: minY + side };
}

@Injectable({ providedIn: 'root' })
export class TileManager {
  private readonly tiles = inject(TileService);

  /** Render-mapped LRU keyed by quadkey (insertion-ordered Map → LRU). */
  private readonly mapped = new Map<string, MappedTile>();
  private readonly capacity = MANAGER_CACHE_CAPACITY;

  /** The last view assembled (levels + primitive counts). For diagnostics. */
  private lastView: Record<string, number | null> = {};

  constructor() {
    // Read-only diagnostics probe for the galaxy-scale perf script
    // (frontend/e2e/galaxy-scale.perf.mjs): cache occupancy, requests on the
    // wire, and what the last assembled view drew. Opt-in (dev mode or
    // ?diag=1, see diagnosticsEnabled); exposes no mutators.
    if (!diagnosticsEnabled()) {
      return;
    }
    (globalThis as { __stellarTiles?: () => Record<string, number | null> }).__stellarTiles = () =>
      this.diagnostics();
  }

  /** Bounded-resource counters: every number here is capped by the screen, not the galaxy. */
  diagnostics(): Record<string, number | null> {
    return {
      mappedTiles: this.mapped.size,
      mappedCapacity: this.capacity,
      cachedPrimitives: this.cachedPrimitives,
      payloadTiles: this.tiles.cacheSize,
      inFlight: this.tiles.inFlightCount,
      requestsStarted: this.tiles.requestsStarted,
      ...this.lastView,
    };
  }

  /** Current mapped-LRU occupancy (bounded). For tests/diagnostics. */
  get cacheSize(): number {
    return this.mapped.size;
  }

  /** Stars + impostors currently held by the mapped LRU. For diagnostics. */
  get cachedPrimitives(): number {
    let n = 0;
    for (const m of this.mapped.values()) {
      n += m.stars.length + m.aggregates.length;
    }
    return n;
  }

  /** Map a payload to render input, caching the result keyed by its quadkey. */
  private ingest(seed: string, shape: GalaxyShape, payload: TilePayloadDto): MappedTile {
    const k = tileKey(seed, payload, shape);
    const hit = this.mapped.get(k);
    if (hit) {
      // Cache HIT: refresh recency.
      this.mapped.delete(k);
      this.mapped.set(k, hit);
      return hit;
    }
    const m: MappedTile =
      payload.kind === 'starlist'
        ? { stars: payload.stars.map(toRenderStar), aggregates: [], bbox: payload.bbox }
        : {
            // An aggregate tile: its density glow plus its representative stars
            // (real catalog stars — the same ids the star lists below carry).
            stars: ditherRepresentatives((payload.stars ?? []).map(toRenderStar), payload.bbox),
            aggregates: toRenderAggregates(payload),
            bbox: payload.bbox,
          };
    this.mapped.set(k, m);
    while (this.mapped.size > this.capacity) {
      const oldest = this.mapped.keys().next().value;
      if (oldest === undefined) {
        break;
      }
      this.mapped.delete(oldest);
    }
    return m;
  }

  /** Whether a tile's MAPPED render input is cached (re-entry → hit). For tests. */
  hasMapped(seed: string, addr: TileAddress, rMax?: number): boolean {
    const shape = rMax === undefined ? undefined : shapeForRMax(rMax);
    return this.mapped.has(tileKey(seed, addr, shape));
  }

  /**
   * Fetch + assemble the cross-faded render input covering `bbox` at the camera
   * exponent `levelF`. Fetches only the viewport-covering tiles of the active
   * level(s); during a transition both levels are fetched and blended.
   */
  async assemble(
    seed: string,
    bbox: WorldBbox,
    levelF: number,
    rMax: number,
  ): Promise<LayeredScene> {
    const shape = shapeForRMax(rMax);
    const transition = viewTransition(bbox, levelF, rMax);
    const primaryAddrs = tilesForBbox(bbox, transition.primary, rMax);
    const secondaryAddrs =
      transition.secondary === null ? [] : tilesForBbox(bbox, transition.secondary, rMax);

    // Request cancellation: anything still loading that this view no longer
    // covers (panned/zoomed away mid-flight) is aborted before we fan out.
    const wanted = new Set<string>();
    for (const a of primaryAddrs) wanted.add(tileKey(seed, a, shape));
    for (const a of secondaryAddrs) wanted.add(tileKey(seed, a, shape));
    this.tiles.cancelExcept(wanted);

    // Both blended levels load in parallel (they are independent).
    const [primary, secondary] = await Promise.all([
      this.tiles.fetchAddresses(seed, primaryAddrs, shape),
      this.tiles.fetchAddresses(seed, secondaryAddrs, shape),
    ]);

    const stars: RenderStar[] = [];
    const aggregates: RenderAggregate[] = [];
    // Element loops, not push(...spread): a spread of a large tile's star array
    // can exceed the engine's argument limit and throw a RangeError.
    const append = (payloads: readonly TilePayloadDto[], weight: number): void => {
      for (const p of payloads) {
        const m = this.ingest(seed, shape, p);
        const ms = withStarWeight(m.stars, weight);
        for (const st of ms) stars.push(st);
        const ma = withAggWeight(m.aggregates, weight);
        for (const ag of ma) aggregates.push(ag);
      }
    };
    append(primary.payloads, transition.primaryWeight);
    append(secondary.payloads, transition.secondaryWeight);

    this.lastView = {
      primaryLevel: transition.primary,
      secondaryLevel: transition.secondary,
      starListMinLevel: shape.starListMinLevel,
      viewTiles: primaryAddrs.length + secondaryAddrs.length,
      viewStars: stars.length,
      viewAggregates: aggregates.length,
      failedTiles: primary.failed + secondary.failed,
    };
    return {
      stars,
      aggregates,
      transition,
      failedTiles: primary.failed + secondary.failed,
    };
  }

  /**
   * Cache-only, synchronous assembly of the same view `assemble()` would fetch.
   * Each wanted tile contributes, in order of preference:
   *   1. itself, if mapped;
   *   2. its cached children one level down (a finer stand-in while zooming out);
   *   3. its nearest cached ancestor, clipped to the tile's footprint (a coarser
   *      stand-in while zooming in or panning into fresh territory).
   * Never touches the network; work is bounded by the per-view tile budget.
   */
  snapshot(seed: string, bbox: WorldBbox, levelF: number, rMax: number): SceneSnapshot {
    const shape = shapeForRMax(rMax);
    const transition = viewTransition(bbox, levelF, rMax);
    const stars: RenderStar[] = [];
    const aggregates: RenderAggregate[] = [];
    let ready = 0;
    let placeholders = 0;
    let missing = 0;

    const emit = (m: MappedTile, weight: number, clip: TileBbox | null): void => {
      if (clip === null) {
        for (const st of withStarWeight(m.stars, weight)) stars.push(st);
        for (const ag of withAggWeight(m.aggregates, weight)) aggregates.push(ag);
        return;
      }
      for (const st of m.stars) {
        if (inside(clip, st.x, st.y)) stars.push(weight >= 1 ? st : { ...st, a: weight });
      }
      for (const ag of m.aggregates) {
        if (inside(clip, ag.x, ag.y)) aggregates.push(weight >= 1 ? ag : { ...ag, a: weight });
      }
    };

    const level = (lvl: number, weight: number): void => {
      for (const a of tilesForBbox(bbox, lvl, rMax)) {
        const own = this.mapped.get(tileKey(seed, a, shape));
        if (own) {
          ready++;
          emit(own, weight, null);
          continue;
        }
        // Finer stand-in: any cached children (they partition this tile).
        let shown = false;
        if (a.level < shape.maxLevel) {
          for (let i = 0; i < 4; i++) {
            const child = { level: a.level + 1, x: a.x * 2 + (i & 1), y: a.y * 2 + (i >> 1) };
            const m = this.mapped.get(tileKey(seed, child, shape));
            if (m) {
              emit(m, weight, null);
              shown = true;
            }
          }
        }
        // Coarser stand-in: nearest cached ancestor, clipped to this footprint.
        if (!shown) {
          const clip = tileBbox(a, rMax);
          for (let up = 1; up <= PLACEHOLDER_MAX_ANCESTORS && up <= a.level; up++) {
            const anc = { level: a.level - up, x: a.x >> up, y: a.y >> up };
            const m = this.mapped.get(tileKey(seed, anc, shape));
            if (m) {
              emit(m, weight, clip);
              shown = true;
              break;
            }
          }
        }
        if (shown) {
          placeholders++;
        } else {
          missing++;
        }
      }
    };
    level(transition.primary, transition.primaryWeight);
    if (transition.secondary !== null) {
      level(transition.secondary, transition.secondaryWeight);
    }
    return { stars, aggregates, transition, failedTiles: 0, ready, placeholders, missing };
  }

  /** Abort every tile request still in flight (the view is going away). */
  cancelPending(): void {
    this.tiles.cancelExcept(new Set());
  }

  clear(): void {
    this.mapped.clear();
    this.tiles.clear();
  }
}
