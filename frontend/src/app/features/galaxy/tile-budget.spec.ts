import { TestBed } from '@angular/core/testing';
import { provideZonelessChangeDetection } from '@angular/core';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import {
  MAX_TILES_PER_VIEW,
  TILE_STAR_LIST_MIN_LEVEL,
  TileAbortedError,
  TileService,
  effectiveTileLevel,
  isTilePayload,
  tileKey,
  tileRangeCount,
  tileRangeForBbox,
  tileUrl,
} from './tile.service';
import { viewKey, viewTransition } from './tile-manager';

const R = 50_000;

function bboxAround(cx: number, cy: number, halfW: number, halfH: number) {
  return { minX: cx - halfW, minY: cy - halfH, maxX: cx + halfW, maxY: cy + halfH };
}

describe('per-view tile budget', () => {
  it('keeps the nominal level when the covering set fits the budget', () => {
    const b = bboxAround(0, 0, 1000, 1000);
    expect(effectiveTileLevel(b, 5, R)).toBe(5);
  });

  it('coarsens the level until the whole viewport is covered within budget', () => {
    // A wide viewport at a deep level: hundreds of tiles nominally.
    const b = bboxAround(0, 0, 8000, 4500);
    const nominal = 10;
    expect(tileRangeCount(tileRangeForBbox(b, nominal, R))).toBeGreaterThan(MAX_TILES_PER_VIEW);
    const lvl = effectiveTileLevel(b, nominal, R);
    expect(lvl).toBeLessThan(nominal);
    expect(lvl).toBeGreaterThanOrEqual(TILE_STAR_LIST_MIN_LEVEL);
    const range = tileRangeForBbox(b, lvl, R);
    expect(tileRangeCount(range)).toBeLessThanOrEqual(MAX_TILES_PER_VIEW);
    // No holes: the range still spans the full bbox (bottom rows included).
    const side = (2 * R) / 2 ** lvl;
    expect(range.y1 * side - R + side).toBeGreaterThanOrEqual(b.maxY);
    expect(range.x1 * side - R + side).toBeGreaterThanOrEqual(b.maxX);
  });

  it('never substitutes an aggregate level for a star-list level', () => {
    const whole = bboxAround(0, 0, R, R);
    expect(effectiveTileLevel(whole, 12, R)).toBeGreaterThanOrEqual(TILE_STAR_LIST_MIN_LEVEL);
    // Aggregate levels are returned untouched.
    expect(effectiveTileLevel(whole, 1, R)).toBe(1);
  });

  it('viewTransition collapses to one level when both coarsen to the same', () => {
    const b = bboxAround(0, 0, 20_000, 20_000);
    const t = viewTransition(b, 14.5, R);
    if (t.secondary === null) {
      expect(t.primaryWeight).toBe(1);
      expect(t.secondaryWeight).toBe(0);
    } else {
      expect(t.secondary).not.toBe(t.primary);
    }
  });
});

describe('viewKey', () => {
  it('is stable for sub-tile pans and changes when a tile edge is crossed', () => {
    const levelF = 6;
    const side = (2 * R) / 2 ** 9; // generous upper bound on any fetched tile side
    const a = viewKey(bboxAround(10, 10, 500, 300), levelF, R);
    const b = viewKey(bboxAround(10 + side * 1e-3, 10, 500, 300), levelF, R);
    expect(b).toBe(a);
    const c = viewKey(bboxAround(10 + 40_000, 10, 500, 300), levelF, R);
    expect(c).not.toBe(a);
  });

  it('changes with the level', () => {
    const b = bboxAround(0, 0, 500, 300);
    expect(viewKey(b, 4, R)).not.toBe(viewKey(b, 8, R));
  });
});

describe('tile payload validation + URL', () => {
  it('encodes the seed as one path segment', () => {
    expect(tileUrl('a/b?c', { level: 3, x: 1, y: 2 })).toBe('/api/galaxy/a%2Fb%3Fc/tile/3/1/2');
  });

  it('rejects non-tile payloads', () => {
    expect(isTilePayload(null)).toBe(false);
    expect(isTilePayload('<html>')).toBe(false);
    expect(isTilePayload({})).toBe(false);
  });
});

describe('TileService cancellation', () => {
  let service: TileService;
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [
        provideZonelessChangeDetection(),
        provideHttpClient(),
        provideHttpClientTesting(),
      ],
    });
    service = TestBed.inject(TileService);
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => TestBed.resetTestingModule());

  it('aborts in-flight tiles that scrolled out of view and allows a refetch', async () => {
    const keep = { level: 3, x: 0, y: 0 };
    const drop = { level: 3, x: 1, y: 0 };
    const kept = service.fetchTile('s', keep);
    const dropped = service.fetchTile('s', drop);
    kept.catch(() => undefined);
    expect(service.inFlightCount).toBe(2);

    service.cancelExcept(new Set([tileKey('s', keep)]));

    await expect(dropped).rejects.toBeInstanceOf(TileAbortedError);
    expect(service.inFlightCount).toBe(1);
    const reqs = http.match(() => true);
    expect(reqs.filter((r) => r.cancelled).length).toBe(1);
    // The aborted tile is not poisoned in the cache: it can be requested again.
    expect(service.hasCached('s', drop)).toBe(false);

    // Re-requesting the aborted tile straight away starts a NEW request.
    const again = service.fetchTile('s', drop);
    again.catch(() => undefined);
    expect(service.inFlightCount).toBe(2);
    expect(http.match(() => true).length).toBe(1);

    service.clear();
    expect(service.inFlightCount).toBe(0);
    expect(service.cacheSize).toBe(0);
  });
});
