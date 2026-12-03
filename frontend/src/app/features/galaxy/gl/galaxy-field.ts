/**
 * CPU side of the baked galaxy imagery: which noise octaves a bake may contain
 * (band-limiting), where a bake sits (cache key + staleness) and a cheap
 * analytic mirror of the picture for exposure, the Canvas2D fallback and the
 * minimap. Pure functions — the GL work lives in `galaxy-pass.ts`.
 */
import { NOISE_PERIOD } from './shaders/noise.glsl';
import { MAX_FEATURES, MAX_OCTAVES } from './shaders/galaxy.glsl';

/** Lattice cells per normalised unit (rMax = 1) of octave 0. */
export const OCTAVE0_FREQ = 2.5;
/** An octave is fully faded out once its cell is this many bake texels. */
export const NYQUIST_TEXELS = 2.6;
/** Finest detail the picture carries, world units (below this: smooth glow). */
export const FINEST_DETAIL_WORLD = 5;
/** Half extent of the whole-galaxy base bake, in rMax. */
export const BASE_HALF_RMAX = 1.42;
/** Margin of a detail bake around the view (fraction of the view half-size). */
export const DETAIL_MARGIN = 0.32;
/** Longest side of a detail bake, texels. */
export const DETAIL_MAX_TEXELS = 2048;

/** Lattice frequencies (cells per rMax) of the fixed feature lattices. */
export const FEATURE_FREQ: readonly number[] = [14, 30, 62, 128, 90, 310, 15];
/** A feature lattice fades out below this many texels per cell. */
const FEATURE_MIN_TEXELS = 4;

export interface OctaveWindow {
  readonly freq: Float32Array;
  /** Bake centre in lattice cells per octave, wrapped to the noise period (x,y pairs). */
  readonly origin: Float32Array;
  readonly weight: Float32Array;
  readonly grain: Float32Array;
  readonly index: Float32Array;
  /** Continuous index of the finest representable octave. */
  readonly finest: number;
}

function smooth01(t: number): number {
  const c = t < 0 ? 0 : t > 1 ? 1 : t;
  return c * c * (3 - 2 * c);
}

function wrapCells(v: number): number {
  const m = v % NOISE_PERIOD;
  // +PERIOD keeps `origin + local` positive for any local offset in a bake.
  return (m < 0 ? m + NOISE_PERIOD : m) + NOISE_PERIOD;
}

/**
 * Continuous index of the finest octave a bake with normalised texel size
 * `texelN` can represent: the octave whose lattice cell is exactly
 * {@link NYQUIST_TEXELS} texels. Capped by the physical detail floor.
 */
export function finestOctave(texelN: number, rMax: number): number {
  const byFootprint = Math.log2(1 / (Math.max(texelN, 1e-30) * OCTAVE0_FREQ * NYQUIST_TEXELS));
  const byPhysics = Math.log2(Math.max(rMax, 1) / (FINEST_DETAIL_WORLD * OCTAVE0_FREQ));
  return Math.min(byFootprint, byPhysics);
}

/**
 * Band-limit weight of integer octave `i` for a window of `count` octaves
 * ending at continuous index `finest`: fades IN over the last octave before
 * the Nyquist limit (so new detail arrives gradually as you zoom) and fades
 * OUT over 1.5 octaves at the coarse end (so the window slides without a pop).
 */
export function octaveWeight(i: number, finest: number, count: number): number {
  if (i < 0) {
    return 0;
  }
  const fine = 1 - smooth01(i - (finest - 1));
  const coarse = smooth01((i - (finest - count)) / 1.5);
  return fine * coarse;
}

/**
 * The octave window of a bake centred at normalised `(cxN, cyN)` with
 * normalised texel size `texelN`. Slots are filled coarse to fine; unused
 * slots have weight 0. All origins are wrapped in float64 so the shader's
 * float32 never holds a large lattice coordinate.
 */
export function octaveWindow(
  cxN: number,
  cyN: number,
  texelN: number,
  rMax: number,
  count: number,
): OctaveWindow {
  const finest = finestOctave(texelN, rMax);
  const n = Math.min(count, MAX_OCTAVES - 1);
  const first = Math.max(0, Math.ceil(finest - n));
  const freq = new Float32Array(MAX_OCTAVES);
  const origin = new Float32Array(MAX_OCTAVES * 2);
  const weight = new Float32Array(MAX_OCTAVES);
  const grain = new Float32Array(MAX_OCTAVES);
  const index = new Float32Array(MAX_OCTAVES);
  for (let s = 0; s < MAX_OCTAVES; s++) {
    const i = first + s;
    const f = OCTAVE0_FREQ * Math.pow(2, i);
    freq[s] = f;
    index[s] = i;
    origin[s * 2] = wrapCells(cxN * f);
    origin[s * 2 + 1] = wrapCells(cyN * f);
    const w = i <= Math.floor(finest) ? octaveWeight(i, finest, n) : 0;
    weight[s] = w;
    // Star grain lives in the two finest octaves only.
    grain[s] = w * smooth01((i - (finest - 2.2)) / 1.2);
  }
  return { freq, origin, weight, grain, index, finest };
}

export interface FeatureWindow {
  readonly freq: Float32Array;
  readonly origin: Float32Array;
  readonly weight: Float32Array;
}

/** Feature lattices (fixed galactic scales), band-limited by the texel size. */
export function featureWindow(cxN: number, cyN: number, texelN: number): FeatureWindow {
  const freq = new Float32Array(MAX_FEATURES);
  const origin = new Float32Array(MAX_FEATURES * 2);
  const weight = new Float32Array(MAX_FEATURES);
  for (let k = 0; k < MAX_FEATURES; k++) {
    const f = FEATURE_FREQ[k];
    freq[k] = f;
    origin[k * 2] = wrapCells(cxN * f);
    origin[k * 2 + 1] = wrapCells(cyN * f);
    const texelsPerCell = 1 / (f * Math.max(texelN, 1e-30));
    weight[k] = smooth01((texelsPerCell - FEATURE_MIN_TEXELS) / FEATURE_MIN_TEXELS);
  }
  return { freq, origin, weight };
}

/** The three always-on macro octaves (0..2) that bend the arms. */
export function macroOrigins(cxN: number, cyN: number): { freq: Float32Array; origin: Float32Array } {
  const freq = new Float32Array(3);
  const origin = new Float32Array(6);
  for (let i = 0; i < 3; i++) {
    const f = OCTAVE0_FREQ * Math.pow(2, i);
    freq[i] = f;
    origin[i * 2] = wrapCells(cxN * f);
    origin[i * 2 + 1] = wrapCells(cyN * f);
  }
  return { freq, origin };
}

// ---------------------------------------------------------------------------
// Bake placement
// ---------------------------------------------------------------------------

/** A world rectangle baked into a texture. */
export interface BakeRect {
  /** World centre (float64). */
  readonly cx: number;
  readonly cy: number;
  /** World half extents. */
  readonly hx: number;
  readonly hy: number;
  /** Texture size, texels. */
  readonly w: number;
  readonly h: number;
  /** World units per texel. */
  readonly texel: number;
}

/** What the camera currently sees. */
export interface ViewRect {
  readonly cx: number;
  readonly cy: number;
  /** Visible half extents, world units. */
  readonly hx: number;
  readonly hy: number;
  /** Target size in px. */
  readonly widthPx: number;
  readonly heightPx: number;
}

/** The whole-galaxy base bake for a galaxy of radius `rMax`. */
export function baseRect(rMax: number, size: number): BakeRect {
  const half = BASE_HALF_RMAX * rMax;
  return { cx: 0, cy: 0, hx: half, hy: half, w: size, h: size, texel: (2 * half) / size };
}

/**
 * Where to bake detail for `view`: the view grown by {@link DETAIL_MARGIN},
 * at `bakeScale` texels per target pixel, the centre snapped to the texel grid
 * (so successive bakes sample the same world lattice — no shimmer on rebake).
 */
export function planDetailBake(view: ViewRect, bakeScale: number): BakeRect {
  const grow = 1 + DETAIL_MARGIN;
  let w = Math.ceil(view.widthPx * bakeScale * grow);
  let h = Math.ceil(view.heightPx * bakeScale * grow);
  const longest = Math.max(w, h);
  if (longest > DETAIL_MAX_TEXELS) {
    const k = DETAIL_MAX_TEXELS / longest;
    w = Math.max(1, Math.round(w * k));
    h = Math.max(1, Math.round(h * k));
  }
  w = Math.max(w, 8);
  h = Math.max(h, 8);
  const hx = view.hx * grow;
  const texel = (2 * hx) / w;
  return {
    cx: Math.round(view.cx / texel) * texel,
    cy: Math.round(view.cy / texel) * texel,
    hx,
    hy: (texel * h) / 2,
    w,
    h,
    texel,
  };
}

/** Stable identity of a bake (same key = same pixels). */
export function bakeKey(rMax: number, r: BakeRect, resolve: number): string {
  return `${rMax}|${r.w}x${r.h}|${r.cx}|${r.cy}|${r.texel}|${Math.round(resolve * 16)}`;
}

/**
 * Is detail worth baking at all? Not while the base bake is at least as sharp
 * as the detail bake would be (whole-galaxy views).
 */
export function detailUseful(view: ViewRect, bakeScale: number, base: BakeRect): boolean {
  return planDetailBake(view, bakeScale).texel < base.texel * 0.85;
}

/**
 * Must the current detail bake be replaced for `view`? Yes when the view left
 * it, or when its texels are no longer a good match for the zoom (more than
 * ~1.3x too coarse after zooming in, or ~1.6x too fine after zooming out).
 */
export function detailStale(current: BakeRect | null, view: ViewRect, bakeScale: number): boolean {
  if (!current) {
    return true;
  }
  const ideal = planDetailBake(view, bakeScale).texel;
  const ratio = current.texel / ideal;
  if (ratio > 1.3 || ratio < 0.62) {
    return true;
  }
  // 4 % slack: the feathered rim of the bake must not enter the view.
  const sx = current.hx * 0.94 - view.hx;
  const sy = current.hy * 0.94 - view.hy;
  return Math.abs(view.cx - current.cx) > sx || Math.abs(view.cy - current.cy) > sy;
}

// ---------------------------------------------------------------------------
// Analytic mirror of the picture (no noise) — exposure, Canvas2D, minimap
// ---------------------------------------------------------------------------

const ARM_SPACING = Math.PI / 2;

function armDelta(x: number, y: number, r: number): number {
  const phase = 2.7 * Math.log(r * 4 + 1);
  const d = Math.atan2(y, x) - phase;
  return d - ARM_SPACING * Math.floor(d / ARM_SPACING + 0.5);
}
function gauss(x: number, s: number): number {
  return Math.exp(-(x * x) / (2 * s * s));
}

/**
 * Linear HDR colour of the smooth galaxy at normalised `(x, y)` (rMax = 1):
 * the same populations, palette and dust law as the bake shader, without the
 * noise. Good enough to expose for a view and to paint small previews.
 */
export function galaxyColourAt(x: number, y: number): [number, number, number] {
  const r = Math.hypot(x, y);
  const edgeT = Math.min(1, Math.max(0, (r - 0.92) / 0.22));
  const edge = 1 - edgeT * edgeT * (3 - 2 * edgeT);
  const disc = Math.exp(-r / 0.42) * edge;
  const d = armDelta(x, y, Math.max(r, 1e-4));
  const armOld = gauss(d, 0.32);
  const armStart = smooth01((r - 0.07) / 0.17);
  const ridge = gauss(d + 0.02, 0.105);
  const lane = gauss(d - 0.2, 0.06);
  const bx = x * 0.8525 + y * 0.5227;
  const by = -x * 0.5227 + y * 0.8525;
  const rb = Math.hypot(bx * 0.62, by * 1.45);
  const bulge =
    1.9 * Math.exp(-Math.pow(r / 0.105, 1.25)) +
    11 * Math.exp(-r / 0.022) +
    1.1 * Math.exp(-Math.pow(rb / 0.115, 1.7));
  const tau = Math.pow(disc, 0.62) * smooth01((r - 0.035) / 0.125) * (3.4 * lane + 0.18);
  const t = [Math.exp(-tau * 0.6), Math.exp(-tau), Math.exp(-tau * 1.58)];
  const old = disc * (0.085 + 0.5 * armOld);
  const young = disc * armStart * ridge * 0.7 * 1.15;
  const hii = disc * armStart * gauss(d - 0.085, 0.075) * 0.35;
  const core = smooth01((0.1 - r) / 0.1);
  const cb = [1, 0.66 + 0.17 * core, 0.34 + 0.24 * core];
  const halo = 0.01 * Math.exp(-r / 0.5) * (1 - smooth01((r - 1.05) / 0.33));
  const out: [number, number, number] = [0, 0, 0];
  const cOld = [1, 0.8, 0.6];
  const cYoung = [0.3, 0.52, 1];
  const cHii = [1, 0.13, 0.3];
  const cHalo = [0.62, 0.7, 0.95];
  for (let c = 0; c < 3; c++) {
    out[c] =
      cOld[c] * old * (0.22 + 0.78 * t[c]) +
      cb[c] * bulge * (0.38 + 0.62 * t[c]) +
      cYoung[c] * young * (0.12 + 0.88 * t[c]) +
      cHii[c] * hii * (0.2 + 0.8 * t[c]) +
      cHalo[c] * halo;
  }
  return out;
}

/** Luminance of {@link galaxyColourAt}. */
export function galaxyLumaAt(x: number, y: number): number {
  const c = galaxyColourAt(x, y);
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}

/** Luminance the exposure is anchored to (a bright arm at overview). */
export const EXPOSURE_KEY = 0.11;

/**
 * Exposure gain of the diffuse galaxy for a view: 1 while the whole galaxy is
 * on screen, then eased toward keeping the view's mean luminance near
 * {@link EXPOSURE_KEY} — the core does not white out when you fly into it and
 * the rim does not go black. Mean over a 5x5 grid of the analytic picture.
 */
export function galaxyExposure(view: ViewRect, rMax: number, zoomFactor: number): number {
  const blend = smooth01((zoomFactor - 1.3) / 3);
  if (blend <= 0) {
    return 1;
  }
  let sum = 0;
  for (let j = 0; j < 5; j++) {
    for (let i = 0; i < 5; i++) {
      const x = (view.cx + ((i - 2) / 2) * view.hx * 0.9) / rMax;
      const y = (view.cy + ((j - 2) / 2) * view.hy * 0.9) / rMax;
      sum += galaxyLumaAt(x, y);
    }
  }
  const mean = sum / 25;
  const gain = Math.pow(EXPOSURE_KEY / (mean + 0.012), 0.72);
  const clamped = Math.min(3.2, Math.max(0.12, gain));
  return 1 + (clamped - 1) * blend;
}

/** Fraction of starlight handed off from the haze to resolved stars (0..1). */
export function resolveAmount(physicalLevel: number): number {
  return smooth01((physicalLevel - 1.2) / 4);
}

/** sRGB-encode one linear channel after a simple filmic shoulder (previews). */
export function previewTone(v: number): number {
  const x = Math.max(0, v) * 2.2;
  const m = x / (1 + x);
  return m <= 0.0031308 ? 12.92 * m : 1.055 * Math.pow(m, 1 / 2.4) - 0.055;
}
