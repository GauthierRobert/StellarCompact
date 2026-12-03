import { TestBed } from '@angular/core/testing';
import { provideZonelessChangeDetection } from '@angular/core';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import {
  CATALOG_CONSTANTS,
  GALAXY_SHAPES,
  MAX_IMPOSTORS,
  MAX_REPRESENTATIVES,
  SHAPE_MAX_LEVEL,
  SMALL_SHAPE,
  STAR_LIST_BUDGET,
  densityAt,
  densityAtShape,
  generateCell,
  shapeByName,
  shapeForRMax,
  starListMinLevelFor,
  summariseAggregate,
  type GalaxyShape,
} from './catalog-generator';
import {
  MAX_TILES_PER_VIEW,
  TILE_CACHE_CAPACITY,
  TILE_MAX_LEVEL,
  TileService,
  effectiveTileLevel,
  isStarListLevel,
  levelForZoom,
  tileKey,
  tileRangeCount,
  tileRangeForBbox,
  tileSide,
  tileUrl,
  tilesForBbox,
  toRenderAggregates,
  toRenderStar,
  type AggregateTileDto,
  type StarListTileDto,
  type TileAddress,
} from './tile.service';
import {
  DITHER_MIN_SPAN_CELLS,
  MANAGER_CACHE_CAPACITY,
  TileManager,
  ditherRepresentatives,
  tileBbox,
  viewKey,
  viewTransition,
} from './tile-manager';
import { BG_WORLD_PERIOD, wrapToPeriod } from './webgl-draw-layer';
import { cameraZMax } from '../../stores/camera.store';

/**
 * Galaxy scale: the tile maths, LOD selection and client cache behaviour for
 * every galaxy shape, up to the billion-star `colossal` class. The Rust half of
 * these rules lives in `stellar-galaxy` (`shape.rs`, `aggregate.rs`); bit-level
 * parity of the generator is pinned by `backend/crates/galaxy/tests/ts_parity.rs`.
 */

const ALL: readonly GalaxyShape[] = Object.values(GALAXY_SHAPES);
const { small, medium, large, colossal } = GALAXY_SHAPES;

/** A 16:9 viewport bbox centred on a world point at camera exponent z. */
function viewport(shape: GalaxyShape, cx: number, cy: number, z: number, w = 1920, h = 1080) {
  // fitScale = min(w,h) / (2 * rMax) px per unit; scale = fit * 2^z.
  const scale = (Math.min(w, h) / (2 * shape.rMax)) * 2 ** z;
  const hw = w / 2 / scale;
  const hh = h / 2 / scale;
  return { minX: cx - hw, minY: cy - hh, maxX: cx + hw, maxY: cy + hh };
}

describe('galaxy shapes', () => {
  it('are the small galaxy magnified by 2^k, with the LOD pyramid derived from the budget', () => {
    expect(ALL.map((s) => [s.name, s.scaleExp, s.rMax, s.starListMinLevel])).toEqual([
      ['small', 0, 1000, 3],
      ['medium', 4, 16_000, 7],
      ['large', 7, 128_000, 10],
      ['colossal', 11, 2_048_000, 14],
    ]);
    for (const s of ALL) {
      expect(s.maxLevel).toBe(SHAPE_MAX_LEVEL);
      expect(s.maxLevel).toBe(TILE_MAX_LEVEL);
      expect(s.invScale * 2 ** s.scaleExp).toBe(1);
      expect(s.starListMinLevel).toBe(starListMinLevelFor(s.scaleExp));
      // The rule: peak expected stars of a star-list tile fits the budget; one
      // level coarser would not.
      const cells = (2 * s.rMax) / CATALOG_CONSTANTS.CELL_SIZE;
      const peak = (lvl: number) =>
        (cells * cells * (CATALOG_CONSTANTS.MAX_CANDIDATES_PER_CELL / 2)) / 4 ** lvl;
      expect(peak(s.starListMinLevel)).toBeLessThanOrEqual(STAR_LIST_BUDGET);
      expect(peak(s.starListMinLevel - 1)).toBeGreaterThan(STAR_LIST_BUDGET);
      // A star-list tile at the first star-list level is always 5x5 cells.
      expect(tileSide(s.starListMinLevel, s.rMax)).toBe(250);
    }
  });

  it('state their expected star counts; colossal is a billion-star galaxy', () => {
    expect(small.expectedStars).toBeCloseTo(683.2, 6);
    expect(medium.expectedStars).toBeCloseTo(683.2 * 4 ** 4, 3);
    expect(large.expectedStars).toBeGreaterThan(1.1e7);
    expect(colossal.expectedStars).toBeGreaterThan(1e9);
    expect(colossal.expectedStars).toBeLessThan(3e9);
  });

  it('resolve by wire name and by radius, defaulting to small', () => {
    expect(shapeByName('colossal')).toBe(colossal);
    expect(shapeByName(' Large ')).toBe(large);
    expect(shapeByName('galactic')).toBeNull();
    expect(shapeByName(undefined)).toBeNull();
    for (const s of ALL) {
      expect(shapeForRMax(s.rMax)).toBe(s);
    }
    // Legacy / demo radii keep the pre-shape LOD rules.
    expect(shapeForRMax(8000)).toBe(SMALL_SHAPE);
    expect(shapeForRMax(50_000)).toBe(SMALL_SHAPE);
  });

  it('share one scale-invariant density field', () => {
    for (const s of ALL) {
      const k = 2 ** s.scaleExp;
      for (const [x, y] of [
        [0, 0],
        [137.5, -412.25],
        [-700, 650],
        [999, 0],
        [1200, 0],
      ]) {
        expect(densityAtShape(s, x * k, y * k)).toBe(densityAt(x, y));
      }
      // Outside the disc there is nothing, in every shape.
      expect(densityAtShape(s, s.rMax * 1.01, 0)).toBe(0);
    }
  });

  it('generate the small galaxy exactly as before, and bounded cells at the colossal rim', () => {
    const seed = 0xc0ffeen;
    expect(generateCell(seed, { x: 3, y: -2 }, small)).toEqual(generateCell(seed, { x: 3, y: -2 }));
    // A rim cell of the colossal galaxy: ~2e6 units out, still exact dyadic cells.
    const rimCell = { x: Math.floor((colossal.rMax * 0.7) / 50), y: Math.floor((colossal.rMax * 0.7) / 50) };
    let found = 0;
    for (let dx = 0; dx < 12; dx++) {
      for (let dy = 0; dy < 12; dy++) {
        const cell = { x: rimCell.x + dx, y: rimCell.y + dy };
        const stars = generateCell(seed, cell, colossal);
        expect(stars.length).toBeLessThanOrEqual(CATALOG_CONSTANTS.MAX_CANDIDATES_PER_CELL);
        for (const s of stars) {
          expect(Math.floor(s.x / 50)).toBe(cell.x);
          expect(Math.floor(s.y / 50)).toBe(cell.y);
        }
        found += stars.length;
      }
    }
    expect(found).toBeGreaterThan(0);
  });
});

describe('aggregate summary (client mirror of stellar_galaxy::aggregate)', () => {
  const seed = 0x5eedn;

  it('is bounded for every level of the colossal pyramid, including the root', () => {
    for (let level = 0; level < colossal.starListMinLevel; level++) {
      const n = 2 ** level;
      const addr = { level, x: Math.floor(n * 0.62), y: Math.floor(n * 0.55) };
      const sum = summariseAggregate(seed, colossal, tileBbox(addr, colossal.rMax));
      expect(sum.impostors.length).toBeLessThanOrEqual(MAX_IMPOSTORS);
      expect(sum.representatives.length).toBeLessThanOrEqual(MAX_REPRESENTATIVES);
      expect(sum.sampledCells).toBeLessThanOrEqual(256);
      // Brightest first.
      for (let i = 1; i < sum.representatives.length; i++) {
        expect(sum.representatives[i - 1].brightness).toBeGreaterThanOrEqual(
          sum.representatives[i].brightness,
        );
      }
      for (let i = 1; i < sum.impostors.length; i++) {
        expect(sum.impostors[i - 1].weight).toBeGreaterThanOrEqual(sum.impostors[i].weight);
      }
    }
  });

  it('estimates ~2.9e9 stars for the whole colossal galaxy from 64 samples', () => {
    const root = summariseAggregate(seed, colossal, tileBbox({ level: 0, x: 0, y: 0 }, colossal.rMax));
    expect(root.estimatedStars).toBeGreaterThan(1e9);
    expect(root.estimatedStars).toBeLessThan(6e9);
  });

  it('representative stars are real catalog stars that stay put as you zoom in', () => {
    // The last aggregate level samples every cell of its footprint, so its
    // representatives are exactly the brightest stars of the star lists below.
    const level = colossal.starListMinLevel - 1;
    const n = 2 ** level;
    const addr = { level, x: Math.floor(n * 0.56), y: Math.floor(n * 0.5) };
    const b = tileBbox(addr, colossal.rMax);
    const sum = summariseAggregate(seed, colossal, b);
    const all = [];
    for (let cx = Math.floor(b.minX / 50); cx < Math.floor(b.maxX / 50); cx++) {
      for (let cy = Math.floor(b.minY / 50); cy < Math.floor(b.maxY / 50); cy++) {
        all.push(...generateCell(seed, { x: cx, y: cy }, colossal));
      }
    }
    expect(sum.sampledCells).toBe(100);
    expect(all.length).toBeGreaterThan(0);
    const ids = new Set(all.map((s) => s.id));
    for (const r of sum.representatives) {
      expect(ids.has(r.id)).toBe(true);
    }
    expect(sum.representatives.length).toBe(Math.min(all.length, MAX_REPRESENTATIVES));
  });
});

describe('tile addressing per shape', () => {
  it('keeps the small URL and cache key unchanged; other shapes are separate resources', () => {
    const a: TileAddress = { level: 5, x: 7, y: 9 };
    expect(tileUrl('s1', a)).toBe('/api/galaxy/s1/tile/5/7/9');
    expect(tileUrl('s1', a, small)).toBe('/api/galaxy/s1/tile/5/7/9');
    expect(tileUrl('s1', a, colossal)).toBe('/api/galaxy/s1/tile/5/7/9?shape=colossal');
    expect(tileUrl('a b', a, large)).toBe('/api/galaxy/a%20b/tile/5/7/9?shape=large');
    expect(tileKey('s1', a)).toBe('s1/5/7/9');
    expect(tileKey('s1', a, small)).toBe('s1/5/7/9');
    const keys = new Set(ALL.map((s) => tileKey('s1', a, s)));
    expect(keys.size).toBe(ALL.length);
  });

  it('gives sub-cell tiles at the deepest level of the largest shape, on exact dyadic edges', () => {
    const side = tileSide(TILE_MAX_LEVEL, colossal.rMax);
    expect(side).toBe(3.90625);
    expect(side).toBeLessThan(CATALOG_CONSTANTS.CELL_SIZE);
    const last = 2 ** TILE_MAX_LEVEL - 1;
    const b = tileBbox({ level: TILE_MAX_LEVEL, x: last, y: last }, colossal.rMax);
    expect(b.maxX).toBe(colossal.rMax);
    expect(b.maxX - b.minX).toBe(side);
    // Adjacent tiles share an edge exactly (no gaps / overlaps from rounding).
    const left = tileBbox({ level: TILE_MAX_LEVEL, x: last - 1, y: last }, colossal.rMax);
    expect(left.maxX).toBe(b.minX);
  });

  it('classifies levels by shape', () => {
    for (const s of ALL) {
      expect(isStarListLevel(s.starListMinLevel - 1, s)).toBe(false);
      expect(isStarListLevel(s.starListMinLevel, s)).toBe(true);
      expect(isStarListLevel(TILE_MAX_LEVEL, s)).toBe(true);
    }
    expect(isStarListLevel(3)).toBe(true);
    expect(isStarListLevel(3, colossal)).toBe(false);
  });
});

describe('LOD selection per shape (work bounded by the screen, never the galaxy)', () => {
  it('extends the zoom range so star lists and single systems are reachable in every shape', () => {
    for (const s of ALL) {
      const zMax = cameraZMax(s.rMax);
      expect(zMax).toBe(15 + s.scaleExp);
      // The zoom at which the nominal level becomes a star list is inside the range.
      const zStars = s.starListMinLevel - 3;
      expect(levelForZoom(zStars)).toBe(s.starListMinLevel);
      expect(zStars).toBeLessThan(zMax);
      // Deepest zoom clamps to the deepest tile level.
      expect(levelForZoom(zMax)).toBe(Math.min(zMax + 3, TILE_MAX_LEVEL));
    }
  });

  it('never needs more than the tile budget for any view, at any zoom, anywhere', () => {
    for (const s of ALL) {
      const zMax = cameraZMax(s.rMax);
      const spots: [number, number][] = [
        [0, 0],
        [s.rMax * 0.5, s.rMax * 0.1],
        [s.rMax * 0.7, -s.rMax * 0.7],
        [-s.rMax, s.rMax],
      ];
      for (const [cx, cy] of spots) {
        for (let z = 0; z <= zMax; z += 0.25) {
          for (const [w, h] of [
            [1920, 1080],
            [3840, 2160],
            [390, 844],
          ]) {
            const bbox = viewport(s, cx, cy, z, w, h);
            const t = viewTransition(bbox, z, s.rMax);
            const levels = t.secondary === null ? [t.primary] : [t.primary, t.secondary];
            for (const lvl of levels) {
              const range = tileRangeForBbox(bbox, lvl, s.rMax);
              expect(tileRangeCount(range)).toBeLessThanOrEqual(MAX_TILES_PER_VIEW);
              expect(tilesForBbox(bbox, lvl, s.rMax).length).toBe(tileRangeCount(range));
              expect(lvl).toBeGreaterThanOrEqual(0);
              expect(lvl).toBeLessThanOrEqual(TILE_MAX_LEVEL);
            }
          }
        }
      }
    }
  });

  it('a fly-through of the colossal galaxy never holds more than the cache capacity', () => {
    // Count distinct tiles a zoom-in to the rim would touch per step: bounded
    // per view, so the LRU (not the galaxy) bounds memory.
    const s = colossal;
    let worst = 0;
    for (let z = 0; z <= cameraZMax(s.rMax); z += 0.1) {
      const bbox = viewport(s, s.rMax * 0.69, s.rMax * 0.69, z);
      const t = viewTransition(bbox, z, s.rMax);
      let n = tilesForBbox(bbox, t.primary, s.rMax).length;
      if (t.secondary !== null) n += tilesForBbox(bbox, t.secondary, s.rMax).length;
      worst = Math.max(worst, n);
    }
    expect(worst).toBeLessThanOrEqual(2 * MAX_TILES_PER_VIEW);
    expect(worst).toBeLessThan(TILE_CACHE_CAPACITY);
    expect(worst).toBeLessThan(MANAGER_CACHE_CAPACITY);
  });

  it('coarsens aggregate levels on huge viewports instead of dropping tiles', () => {
    const s = colossal;
    // An 8K-wide view at a mid aggregate zoom.
    const bbox = viewport(s, 0, 0, 5, 7680, 4320);
    const nominal = levelForZoom(5);
    expect(tileRangeCount(tileRangeForBbox(bbox, nominal, s.rMax))).toBeGreaterThan(
      MAX_TILES_PER_VIEW,
    );
    const eff = effectiveTileLevel(bbox, nominal, s.rMax);
    expect(eff).toBeLessThan(nominal);
    expect(tileRangeCount(tileRangeForBbox(bbox, eff, s.rMax))).toBeLessThanOrEqual(
      MAX_TILES_PER_VIEW,
    );
  });

  it('the view key changes when panning across a tile edge deep inside a colossal galaxy', () => {
    const s = colossal;
    const z = 20;
    const side = tileSide(levelForZoom(z), s.rMax);
    const a = viewport(s, 1_400_000, 1_400_000, z);
    const b = viewport(s, 1_400_000 + side * 2, 1_400_000, z);
    expect(viewKey(a, z, s.rMax)).not.toBe(viewKey(b, z, s.rMax));
    // ...and is stable for a sub-tile nudge that crosses no edge.
    const base = viewport(s, 1_400_000 + side * 0.5, 1_400_000 + side * 0.5, z);
    const nudged = viewport(s, 1_400_000 + side * 0.5 + 1e-4, 1_400_000 + side * 0.5, z);
    expect(viewKey(base, z, s.rMax)).toBe(viewKey(nudged, z, s.rMax));
  });
});

describe('TileManager at galaxy scale', () => {
  let mgr: TileManager;
  let svc: TileService;
  let http: HttpTestingController;
  const R = colossal.rMax;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [
        provideZonelessChangeDetection(),
        provideHttpClient(),
        provideHttpClientTesting(),
        TileManager,
        TileService,
      ],
    });
    mgr = TestBed.inject(TileManager);
    svc = TestBed.inject(TileService);
    http = TestBed.inject(HttpTestingController);
  });

  function star(id: string, x: number, y: number) {
    return { localId: id, x, y, spectral: 'G', brightness: 1, size: 1, activeSystemId: null };
  }

  function aggregate(a: TileAddress, stars: ReturnType<typeof star>[]): AggregateTileDto {
    const bbox = tileBbox(a, R);
    return {
      kind: 'aggregate',
      ...a,
      bbox,
      impostors: [{ x: (bbox.minX + bbox.maxX) / 2, y: (bbox.minY + bbox.maxY) / 2, weight: 0.5 }],
      colorStats: { avgDensity: 0.1, peakDensity: 0.5, sampleCount: 64, estimatedStars: 1e6 },
      stars,
      shape: 'colossal',
      schemaVersion: 3,
    } as AggregateTileDto;
  }

  function starlist(a: TileAddress, stars: ReturnType<typeof star>[]): StarListTileDto {
    return {
      kind: 'starlist',
      ...a,
      bbox: tileBbox(a, R),
      stars,
      shape: 'colossal',
      schemaVersion: 3,
    } as StarListTileDto;
  }

  /** Flush every pending tile request with `make(addr)`; returns the addresses. */
  async function drain(make: (a: TileAddress) => object): Promise<TileAddress[]> {
    const seen: TileAddress[] = [];
    for (let pass = 0; pass < 20; pass++) {
      for (const r of http.match((q) => q.url.startsWith('/api/galaxy/s1/tile/'))) {
        expect(r.request.urlWithParams.endsWith('?shape=colossal')).toBe(true);
        const p = r.request.url.split('?')[0].split('/');
        const a = { level: Number(p[5]), x: Number(p[6]), y: Number(p[7]) };
        seen.push(a);
        r.flush(make(a));
      }
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    }
    return seen;
  }

  it('fetches shape-qualified tiles and draws an aggregate tile as glow + representative stars', async () => {
    const bbox = viewport(colossal, 0, 0, 0);
    const p = mgr.assemble('s1', bbox, 0, R);
    const seen = await drain((a) => {
      const b = tileBbox(a, R);
      return aggregate(a, [star(`${a.x}-${a.y}`, b.minX + 1, b.minY + 1)]);
    });
    const scene = await p;
    expect(seen.length).toBeGreaterThan(0);
    expect(seen.length).toBeLessThanOrEqual(MAX_TILES_PER_VIEW);
    expect(seen.every((a) => a.level === 3)).toBe(true);
    expect(scene.aggregates.length).toBe(seen.length);
    expect(scene.stars.length).toBe(seen.length);
    expect(mgr.hasMapped('s1', seen[0], R)).toBe(true);
    // The same address in the small galaxy is a different cache entry.
    expect(mgr.hasMapped('s1', seen[0])).toBe(false);
    expect(svc.hasCached('s1', seen[0], colossal)).toBe(true);
    expect(svc.hasCached('s1', seen[0])).toBe(false);
    http.verify();
  });

  it('snapshot draws a clipped ancestor while finer tiles are still loading, then the tiles themselves', async () => {
    // Load level 14 (first star-list level) around a rim point. On a 1080p
    // viewport the nominal level (z + 3) needs > 64 tiles, so the budget
    // coarsens it by one: level 14 is what z = 12 actually fetches.
    const cx = R * 0.6;
    const cy = R * 0.6;
    const z14 = 12;
    const coarse = viewport(colossal, cx, cy, z14);
    const p1 = mgr.assemble('s1', coarse, z14, R);
    await drain((a) => {
      const b = tileBbox(a, R);
      // Four stars, one per quadrant of the tile.
      const q = (b.maxX - b.minX) / 4;
      return starlist(a, [
        star(`${a.level}/${a.x}/${a.y}/0`, b.minX + q, b.minY + q),
        star(`${a.level}/${a.x}/${a.y}/1`, b.minX + 3 * q, b.minY + q),
        star(`${a.level}/${a.x}/${a.y}/2`, b.minX + q, b.minY + 3 * q),
        star(`${a.level}/${a.x}/${a.y}/3`, b.minX + 3 * q, b.minY + 3 * q),
      ]);
    });
    const first = await p1;
    expect(first.transition.primary).toBe(14);
    expect(first.stars.length).toBeGreaterThan(0);

    // Zoom two levels in: nothing at level 16 is cached, but every wanted tile
    // has a level-14 ancestor, so the snapshot is fully covered by placeholders.
    const z16 = 14;
    const fine = viewport(colossal, cx, cy, z16);
    const snap = mgr.snapshot('s1', fine, z16, R);
    expect(snap.transition.primary).toBe(16);
    expect(snap.ready).toBe(0);
    expect(snap.missing).toBe(0);
    expect(snap.placeholders).toBeGreaterThan(0);
    expect(snap.stars.length).toBeGreaterThan(0);
    // Clipping: no star is drawn twice even though many tiles share an ancestor.
    expect(new Set(snap.stars.map((s) => s.id)).size).toBe(snap.stars.length);
    // The snapshot never touched the network.
    http.expectNone((q) => q.url.includes('/tile/16/'));

    // Once the real tiles arrive the snapshot is all `ready`.
    const p2 = mgr.assemble('s1', fine, z16, R);
    await drain((a) => starlist(a, [star(`${a.level}/${a.x}/${a.y}`, tileBbox(a, R).minX, tileBbox(a, R).minY)]));
    await p2;
    const after = mgr.snapshot('s1', fine, z16, R);
    expect(after.placeholders).toBe(0);
    expect(after.missing).toBe(0);
    expect(after.ready).toBeGreaterThan(0);

    // Zooming back out one level: level 15 is not cached, but its level-16
    // children are — a finer stand-in.
    const z15 = 12;
    const mid = viewport(colossal, cx, cy, z16); // same footprint, coarser level
    const out = mgr.snapshot('s1', mid, z15, R);
    expect(out.transition.primary).toBe(15);
    expect(out.ready).toBe(0);
    expect(out.placeholders).toBeGreaterThan(0);
    expect(out.stars.length).toBeGreaterThan(0);
    http.verify();
  });

  it('reports missing tiles when nothing is cached, and stays bounded', () => {
    const snap = mgr.snapshot('s1', viewport(colossal, -R * 0.4, R * 0.3, 18), 18, R);
    expect(snap.ready + snap.placeholders).toBe(0);
    expect(snap.missing).toBeGreaterThan(0);
    expect(snap.missing).toBeLessThanOrEqual(2 * MAX_TILES_PER_VIEW);
    expect(snap.stars).toEqual([]);
  });

  it('a long pan aborts off-screen requests and keeps the caches bounded', async () => {
    const z = 16;
    const side = tileSide(levelForZoom(z), R);
    const pending: Promise<unknown>[] = [];
    for (let step = 0; step < 60; step++) {
      const bbox = viewport(colossal, R * 0.3 + step * side * 12, R * 0.2, z);
      pending.push(mgr.assemble('s1', bbox, z, R).catch(() => undefined));
      await Promise.resolve();
      // Only the current view's tiles may be on the wire.
      expect(svc.inFlightCount).toBeLessThanOrEqual(2 * MAX_TILES_PER_VIEW);
      expect(svc.cacheSize).toBeLessThanOrEqual(TILE_CACHE_CAPACITY);
    }
    const open = http.match((q) => q.url.startsWith('/api/galaxy/s1/tile/'));
    const live = open.filter((r) => !r.cancelled);
    expect(live.length).toBeLessThanOrEqual(2 * MAX_TILES_PER_VIEW);
    expect(open.length - live.length).toBeGreaterThan(0);
    for (const r of live) {
      const p = r.request.url.split('?')[0].split('/');
      r.flush(starlist({ level: Number(p[5]), x: Number(p[6]), y: Number(p[7]) }, []));
    }
    await Promise.all(pending);
    expect(mgr.cacheSize).toBeLessThanOrEqual(MANAGER_CACHE_CAPACITY);
    expect(svc.cacheSize).toBeLessThanOrEqual(TILE_CACHE_CAPACITY);
  });
});

describe('representative-star dithering (coarse aggregate tiles only)', () => {
  const seed = 0x5eedn;
  const render = (level: number, x: number, y: number) => {
    const bbox = tileBbox({ level, x, y }, colossal.rMax);
    const reps = summariseAggregate(seed, colossal, bbox).representatives.map((r) =>
      toRenderStar({ localId: r.id, x: r.x, y: r.y, spectral: r.spectral, brightness: r.brightness, size: r.size }),
    );
    return { bbox, reps };
  };

  it('leaves the last aggregate level untouched and only nudges the next two', () => {
    // Level 13: every cell is sampled — identical array back.
    {
      const n = 2 ** 13;
      const { bbox, reps } = render(13, Math.floor(n * 0.56), Math.floor(n * 0.5));
      expect(reps.length).toBeGreaterThan(0);
      expect(ditherRepresentatives(reps, bbox)).toBe(reps);
    }
    // Levels 12 and 11: positions move by at most half a lattice stride (≤ 62.5
    // units) to break the cell columns; every other attribute is the star's own.
    for (const level of [12, 11]) {
      const n = 2 ** level;
      const { bbox, reps } = render(level, Math.floor(n * 0.56), Math.floor(n * 0.5));
      const span = (bbox.maxX - bbox.minX) / 50;
      expect(span).toBeLessThanOrEqual(DITHER_MIN_SPAN_CELLS);
      const out = ditherRepresentatives(reps, bbox);
      expect(out.length).toBe(reps.length);
      out.forEach((s, i) => {
        expect({ ...s, x: 0, y: 0 }).toEqual({ ...reps[i], x: 0, y: 0 });
        expect(Math.abs(s.x - reps[i].x)).toBeLessThanOrEqual((span / 16) * 25 + 1e-6);
        expect(Math.abs(s.y - reps[i].y)).toBeLessThanOrEqual(62.5 + 1e-6);
      });
    }
  });

  it('breaks the sampling lattice of coarse tiles, deterministically and inside the tile', () => {
    const { bbox, reps } = render(3, 4, 4);
    expect(reps.length).toBeGreaterThan(50);
    const stride = (bbox.maxX - bbox.minX) / 16;
    // Undithered, every star sits within one cell of a lattice point.
    const offLattice = (v: number, min: number) => ((v - min) % stride) / stride;
    expect(reps.every((s) => offLattice(s.x, bbox.minX) < 0.002)).toBe(true);
    const out = ditherRepresentatives(reps, bbox);
    expect(out).toEqual(ditherRepresentatives(reps, bbox));
    expect(out.length).toBe(reps.length);
    let spread = 0;
    out.forEach((s, i) => {
      expect(s.id).toBe(reps[i].id);
      expect(s.starId).toBe(reps[i].starId);
      expect(s.x).toBeGreaterThanOrEqual(bbox.minX);
      expect(s.x).toBeLessThan(bbox.maxX);
      expect(s.y).toBeGreaterThanOrEqual(bbox.minY);
      expect(s.y).toBeLessThan(bbox.maxY);
      expect(Math.abs(s.x - reps[i].x)).toBeLessThanOrEqual(stride / 2 + 1e-6);
      expect(Math.abs(s.y - reps[i].y)).toBeLessThanOrEqual(stride / 2 + 1e-6);
      if (offLattice(s.x, bbox.minX) > 0.05 && offLattice(s.x, bbox.minX) < 0.95) spread++;
    });
    expect(spread / out.length).toBeGreaterThan(0.7);
    // Population styling: brightest-first becomes a visible falloff, and a
    // stable share of the points takes warm (G/K/M) colours.
    expect(out[0].b).toBeGreaterThanOrEqual(reps[0].b * 0.8 - 1e-9);
    expect(out[out.length - 1].b).toBeLessThan(reps[reps.length - 1].b * 0.5);
    const warm = out.filter((s) => s.k >= 4).length / out.length;
    expect(warm).toBeGreaterThan(0.3);
    expect(warm).toBeLessThan(0.95);
  });

  it('jitters impostors of the larger shapes off their sample lattice; small is untouched', () => {
    const bbox = tileBbox({ level: 3, x: 4, y: 4 }, colossal.rMax);
    const sum = summariseAggregate(seed, colossal, bbox);
    const dto = {
      kind: 'aggregate' as const,
      level: 3,
      x: 4,
      y: 4,
      bbox,
      impostors: sum.impostors,
      colorStats: { avgDensity: 0, peakDensity: 0, sampleCount: 64 },
      schemaVersion: 3,
    };
    const spacing = (bbox.maxX - bbox.minX) / 8;
    const big = toRenderAggregates({ ...dto, shape: 'colossal' } as AggregateTileDto);
    expect(big).toEqual(toRenderAggregates({ ...dto, shape: 'colossal' } as AggregateTileDto));
    expect(big.length).toBe(sum.impostors.length);
    let moved = 0;
    big.forEach((a, i) => {
      expect(a.spacing).toBe(spacing);
      expect(a.weight).toBe(sum.impostors[i].weight);
      expect(Math.abs(a.x - sum.impostors[i].x)).toBeLessThanOrEqual(spacing * 0.45 + 1e-6);
      expect(Math.abs(a.y - sum.impostors[i].y)).toBeLessThanOrEqual(spacing * 0.45 + 1e-6);
      if (Math.hypot(a.x - sum.impostors[i].x, a.y - sum.impostors[i].y) > spacing * 0.05) moved++;
    });
    expect(moved / big.length).toBeGreaterThan(0.9);
    // Small (and shape-less v2 payloads): the historical impostors, exactly.
    for (const shape of ['small', undefined]) {
      const out = toRenderAggregates({ ...dto, shape } as AggregateTileDto);
      expect(out).toEqual(sum.impostors.map((im) => ({ x: im.x, y: im.y, weight: im.weight })));
    }
  });
});

describe('background-star precision helper', () => {
  it('wraps world coordinates into one period without losing the fractional part', () => {
    expect(wrapToPeriod(0, BG_WORLD_PERIOD)).toBe(0);
    expect(wrapToPeriod(BG_WORLD_PERIOD, BG_WORLD_PERIOD)).toBe(0);
    expect(wrapToPeriod(-1, BG_WORLD_PERIOD)).toBe(BG_WORLD_PERIOD - 1);
    const rim = 1_448_154.03125; // exactly representable
    const w = wrapToPeriod(rim, BG_WORLD_PERIOD);
    expect(w).toBeGreaterThanOrEqual(0);
    expect(w).toBeLessThan(BG_WORLD_PERIOD);
    expect((rim - w) % BG_WORLD_PERIOD).toBe(0);
    // In float32 the wrapped value keeps sub-unit precision the raw one loses.
    expect(Math.abs(Math.fround(w) - w)).toBeLessThan(0.005);
    // The period is a whole number of background cells for every dusting scale.
    expect(BG_WORLD_PERIOD % 1024).toBe(0);
  });
});
