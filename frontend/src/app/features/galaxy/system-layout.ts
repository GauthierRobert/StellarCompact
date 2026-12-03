/**
 * Geometry of the system-level view, shared by the WebGL and Canvas2D layers
 * and by the component that decides which stars become systems. Pure maths.
 *
 * A system is drawn at a stylised (not physical) scale chosen so that it reads
 * as a miniature around its star from ~14 px per world unit and fills the
 * screen two zoom levels later; neighbouring stars (tens of units away) are
 * then far off screen.
 */

/** Wire biome names in declaration order (`stellar_galaxy::Biome`). */
export const SYSTEM_BIOMES = [
  'OCEANIC',
  'TERRAN',
  'ARID',
  'DESERT',
  'VOLCANIC',
  'FROZEN',
  'TOXIC',
  'GAS_GIANT',
] as const;
export const BIOME_GAS_GIANT = 7;

/** Biome index of a wire name; unknown names read as ARID (a plain rock). */
export function biomeIndex(name: string): number {
  const i = (SYSTEM_BIOMES as readonly string[]).indexOf(name.toUpperCase());
  return i < 0 ? 2 : i;
}

/** Size class 0..2 of a wire planet size (SMALL / MEDIUM / LARGE). */
export function sizeIndex(name: string): number {
  const n = name.toUpperCase();
  return n === 'SMALL' || n === 'TINY' ? 0 : n === 'LARGE' || n === 'HUGE' ? 2 : 1;
}

/** CSS px per world unit at which system detail starts / is fully in. */
export const SYSTEM_DETAIL_START = 12;
export const SYSTEM_DETAIL_FULL = 44;
/** Most systems / planets per system drawn in one frame. */
export const MAX_SYSTEMS = 8;
export const MAX_PLANETS = 8;

/** Opacity 0..1 of system detail at `scaleCss` CSS px per world unit. */
export function systemDetailAlpha(scaleCss: number): number {
  const t = (scaleCss - SYSTEM_DETAIL_START) / (SYSTEM_DETAIL_FULL - SYSTEM_DETAIL_START);
  const c = t < 0 ? 0 : t > 1 ? 1 : t;
  return c * c * (3 - 2 * c);
}

/** Radius of the star's disc, world units (`sz` = perceptual size 0.3..1.4). */
export function sunRadiusWorld(sz: number): number {
  return 0.04 + 0.034 * Math.min(1.6, Math.max(0.2, sz));
}

/** Orbit radius of orbit index `i`, world units. */
export function orbitRadiusWorld(i: number): number {
  return 0.36 + 0.27 * i + 0.012 * i * i;
}

/** Planet radius, world units, from its size class and biome. */
export function planetRadiusWorld(size: number, biome: number): number {
  const base = size <= 0 ? 0.019 : size >= 2 ? 0.038 : 0.027;
  return biome === BIOME_GAS_GIANT ? base * 1.7 : base;
}

/** Stable 0..1 hash of (star id, salt) for phases and cosmetic choices. */
export function systemHash(id: number, salt: number): number {
  let h = Math.imul((id | 0) ^ 0x9e3779b9, 2246822519) ^ Math.imul(salt + 1, 3266489917);
  h = Math.imul(h ^ (h >>> 15), 2246822519);
  h = (h ^ (h >>> 13)) >>> 0;
  return h / 4294967296;
}

/**
 * Orbital angle (rad) of the planet on orbit `i` of star `id` at `time`
 * seconds: a stable phase plus a slow Kepler-ish drift (inner planets faster).
 */
export function planetAngle(id: number, i: number, time: number): number {
  const phase = systemHash(id, i * 7 + 3) * Math.PI * 2;
  const speed = 0.11 / Math.pow(1 + i, 1.5);
  return phase + time * speed;
}

/** True when the planet carries a ring system (large gas giants only). */
export function planetHasRings(biome: number, size: number): boolean {
  return biome === BIOME_GAS_GIANT && size >= 2;
}
