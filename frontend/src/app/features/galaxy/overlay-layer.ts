import type { RouteOverlay, SystemOverlay } from '../../stores';
import { activeSystemIdOf } from './render-model';
import type {
  RenderFogReveal,
  RenderOverlayMark,
  RenderRoute,
  RenderStar,
  RenderTerritory,
} from './render-model';

/**
 * Active-overlay compositing layer (E8-06) — the CLIENT-SIDE join between the
 * thin dynamic overlay (ownership tint, fleet/battle markers, live routes) and
 * the cacheable star tiles, keyed by system id.
 *
 * Architecture (docs/architecture/02-galaxy-scale.md §3,§5 + lod-tiling skill):
 *   - The heavy star tiles are immutable scenery, fetched/cached over HTTP/CDN.
 *     They are NEVER mutated or refetched when only the live overlay changes.
 *   - The overlay is a SEPARATE thin layer streamed over STOMP (E7-03) into the
 *     OverlayStore (E7-01) and resynced over REST (E6-03). It changes every tick.
 *   - This module joins the two ON THE CATALOG STAR ID: an overlay system carries
 *     the `starId` of its star, a tile star carries the same id as `starId`
 *     (`localId` on the wire). For each overlay system whose star is rendered it
 *     emits a RenderOverlayMark anchored at that star's already-resolved WORLD
 *     position. The renderer then draws these
 *     in a dedicated compositing pass ON TOP of the instanced star field.
 *
 * Fog-correctness (the security crux, X-01): every mark/route is derived ONLY
 * from entries the OverlayStore already holds. The store is fed exclusively by
 * the server-authoritative, fog-filtered overlay stream/REST, so a system the
 * server did not disclose has no entry here and therefore no mark. We never
 * infer ownership, fleets, routes, or any hidden state on the client.
 *
 * Everything here is pure (no Angular, no I/O), so it is trivially unit-testable
 * and shared by both the WebGL2 and Canvas2D draw backends.
 */

/**
 * Stamp the rendered stars that are live systems with their `systemId`, by
 * joining each overlay system's `starId` to a tile star's `starId`. Stars that
 * are not in the overlay are returned untouched (same object); when nothing
 * joins, the input array itself is returned so callers can memoise on identity.
 * Bounded by the visible star count, never the catalog.
 */
export function activateStars(
  stars: readonly RenderStar[],
  systems: readonly SystemOverlay[],
): readonly RenderStar[] {
  if (stars.length === 0 || systems.length === 0) {
    return stars;
  }
  const systemByStar = new Map<string, string>();
  for (const sys of systems) {
    if (sys.starId !== undefined && sys.starId !== '') {
      systemByStar.set(sys.starId, sys.systemId);
    }
  }
  if (systemByStar.size === 0) {
    return stars;
  }
  let out: RenderStar[] | null = null;
  for (let i = 0; i < stars.length; i++) {
    const star = stars[i];
    const systemId = star.starId === undefined ? undefined : systemByStar.get(star.starId);
    if (systemId !== undefined && star.systemId !== systemId) {
      out ??= stars.slice();
      out[i] = { ...star, systemId };
    }
  }
  return out ?? stars;
}

/**
 * Index the rendered stars that are live systems by system id.
 *
 * The join key is the catalog star id: every overlay system in `systems` whose
 * `starId` equals a rendered star's `starId` maps `systemId → star`. Stars
 * already stamped (see {@link activateStars}) and in-process demo stars (which
 * carry a numeric `activeSystemId` instead) are indexed directly. Pure scenery
 * is skipped. Bounded by the visible star count, never the catalog.
 */
export function indexStarsBySystemId(
  stars: readonly RenderStar[],
  systems: readonly SystemOverlay[] = [],
): Map<string, RenderStar> {
  const byId = new Map<string, RenderStar>();
  const byStarId = new Map<string, RenderStar>();
  for (const s of stars) {
    const systemId = activeSystemIdOf(s);
    if (systemId !== null) {
      byId.set(systemId, s);
    }
    if (s.starId !== undefined) {
      byStarId.set(s.starId, s);
    }
  }
  for (const sys of systems) {
    if (sys.starId === undefined || byId.has(sys.systemId)) {
      continue;
    }
    const star = byStarId.get(sys.starId);
    if (star) {
      byId.set(sys.systemId, star);
    }
  }
  return byId;
}

/** A world-space position (galaxy units). A {@link RenderStar} is one. */
export interface WorldPoint {
  readonly x: number;
  readonly y: number;
}

/**
 * Where each active system is, by system id. The tile star is authoritative
 * when it is loaded; otherwise the overlay's own `x`,`y` (sent by the server
 * with every system) places the mark. That second source is what lets
 * ownership, territory, fleets and routes draw at GALAXY zoom, where the view
 * is made of aggregate tiles and no individual star is loaded at all.
 */
export function positionIndex(
  systems: readonly SystemOverlay[],
  starsById: ReadonlyMap<string, WorldPoint>,
): Map<string, WorldPoint> {
  const out = new Map<string, WorldPoint>(starsById);
  for (const sys of systems) {
    if (!out.has(sys.systemId) && sys.x !== undefined && sys.y !== undefined) {
      out.set(sys.systemId, { x: sys.x, y: sys.y });
    }
  }
  return out;
}

/**
 * Resolve a faction colour hex string (e.g. "#4ad6a0") to a 0..1 RGB triplet.
 * Returns null for an unknown/blank colour so callers can fall back gracefully.
 */
export function hexToRgb01(
  hex: string | undefined | null,
): readonly [number, number, number] | null {
  if (!hex) {
    return null;
  }
  let h = hex.trim();
  if (h.startsWith('#')) {
    h = h.slice(1);
  }
  if (h.length === 3) {
    h = h[0] + h[0] + h[1] + h[1] + h[2] + h[2];
  }
  if (h.length !== 6 || /[^0-9a-fA-F]/.test(h)) {
    return null;
  }
  const r = parseInt(h.slice(0, 2), 16) / 255;
  const g = parseInt(h.slice(2, 4), 16) / 255;
  const b = parseInt(h.slice(4, 6), 16) / 255;
  return [r, g, b];
}

/** A lookup from faction id to its display colour hex (from the FactionStore). */
export type FactionColourLookup = (factionId: string) => string | undefined;

/**
 * Build the overlay marks by joining the (fog-filtered, server-authoritative)
 * overlay systems to the visible rendered stars by system id.
 *
 * - `systems`   : the OverlayStore's accumulated SystemOverlay entries.
 * - `starsById` : rendered stars indexed by live system id (see indexStarsBySystemId).
 * - `colourOf`  : resolves a faction id to its display colour (ownership tint).
 *
 * An overlay system with no matching rendered star in view is skipped (its star
 * is off-screen or its tile is not loaded yet) — bounded work, no invention.
 */
export function buildOverlayMarks(
  systems: readonly SystemOverlay[],
  starsById: ReadonlyMap<string, WorldPoint>,
  colourOf: FactionColourLookup,
): RenderOverlayMark[] {
  if (systems.length === 0 || starsById.size === 0) {
    return [];
  }
  const out: RenderOverlayMark[] = [];
  for (const sys of systems) {
    const star = starsById.get(sys.systemId);
    if (!star) {
      // Star not in the loaded/visible tile set → nothing to composite onto.
      continue;
    }
    const tint =
      sys.ownerFactionId === null
        ? null
        : hexToRgb01(colourOf(sys.ownerFactionId));
    out.push({
      systemId: sys.systemId,
      x: star.x,
      y: star.y,
      tint,
      activity: sys.activityLevel,
      battle: sys.battle,
      blockaded: sys.blockaded,
    });
  }
  return out;
}

/**
 * Build the route segments by joining each active RouteOverlay's endpoints to
 * the rendered stars by system id. A route whose endpoints are not both in the
 * visible set is skipped (bounded work). Mirrors the prior in-component join so
 * the route + mark joins now share one fog-correct code path.
 */
export function buildOverlayRoutes(
  routes: readonly RouteOverlay[],
  starsById: ReadonlyMap<string, WorldPoint>,
): RenderRoute[] {
  if (routes.length === 0 || starsById.size === 0) {
    return [];
  }
  const out: RenderRoute[] = [];
  for (const r of routes) {
    const a = starsById.get(r.fromSystemId);
    const b = starsById.get(r.toSystemId);
    if (!a || !b) {
      continue;
    }
    out.push({
      id: r.routeId,
      ax: a.x,
      ay: a.y,
      bx: b.x,
      by: b.y,
      kind: r.kind,
      len: Math.hypot(a.x - b.x, a.y - b.y),
    });
  }
  return out;
}

/** Default vision radius (world units) revealed around an explored system. */
export const DEFAULT_VISION_RADIUS = 95;

/**
 * Build per-faction empire influence fields by grouping the visible owned
 * systems by controlling faction. Each territory carries the faction tint and
 * the world positions of that faction's in-view systems, which the renderer
 * paints as a summed additive glow. Unowned systems and factions with no visible
 * node (or no resolvable colour) are skipped. Bounded by the visible systems.
 */
export function buildTerritories(
  systems: readonly SystemOverlay[],
  starsById: ReadonlyMap<string, WorldPoint>,
  colourOf: FactionColourLookup,
): RenderTerritory[] {
  if (systems.length === 0 || starsById.size === 0) {
    return [];
  }
  const byFaction = new Map<string, { x: number; y: number }[]>();
  for (const sys of systems) {
    if (sys.ownerFactionId === null) {
      continue;
    }
    const star = starsById.get(sys.systemId);
    if (!star) {
      continue;
    }
    let nodes = byFaction.get(sys.ownerFactionId);
    if (!nodes) {
      nodes = [];
      byFaction.set(sys.ownerFactionId, nodes);
    }
    nodes.push({ x: star.x, y: star.y });
  }
  const out: RenderTerritory[] = [];
  for (const [factionId, nodes] of byFaction) {
    const tint = hexToRgb01(colourOf(factionId));
    if (!tint || nodes.length === 0) {
      continue;
    }
    out.push({ factionId, tint, nodes });
  }
  return out;
}

/**
 * Build the fog-of-war reveal set: one soft vision disk around every visible
 * explored/monitored system, plus a disk around the camera's current world
 * position so the immediate surroundings are always navigable. The renderer
 * darkens everything outside the union of these disks. Bounded by the visible
 * known systems; nothing hidden is implied. Owned systems get a slightly wider
 * reveal than merely-sighted ones, so an empire's core reads as well-lit.
 */
export function buildFogReveals(
  systems: readonly SystemOverlay[],
  starsById: ReadonlyMap<string, WorldPoint>,
  camWorld: { x: number; y: number },
  camRevealRadius: number,
  visionRadius = DEFAULT_VISION_RADIUS,
): RenderFogReveal[] {
  const out: RenderFogReveal[] = [];
  for (const sys of systems) {
    const star = starsById.get(sys.systemId);
    if (!star) {
      continue;
    }
    const owned = sys.ownerFactionId !== null;
    const activityBoost = 1 + 0.12 * Math.min(2, sys.activityLevel);
    out.push({
      x: star.x,
      y: star.y,
      r: visionRadius * (owned ? 1.25 : 0.85) * activityBoost,
    });
  }
  if (camRevealRadius > 0) {
    out.push({ x: camWorld.x, y: camWorld.y, r: camRevealRadius });
  }
  return out;
}
