/**
 * Render quality tiers and the dynamic-resolution controller of the galaxy
 * renderer. Pure logic (no GL): the draw layer feeds it capabilities and
 * measured frame times and reads back the settings to render with.
 */

export type QualityTierName = 'high' | 'medium' | 'low';
/** A manual choice, or `auto` (pick from the device, adapt to frame time). */
export type QualityPreference = 'auto' | QualityTierName;

export interface QualityTier {
  readonly name: QualityTierName;
  /** Galaxy bake texels per device pixel (the galaxy is baked below native). */
  readonly bakeScale: number;
  /** Side of the whole-galaxy base bake, texels. */
  readonly baseSize: number;
  /** Noise octaves in the sliding detail window of a bake. */
  readonly octaves: number;
  /** Bloom mip levels. */
  readonly bloomMips: number;
  /** 13-tap (true) or 4-tap box (false) bloom downsample. */
  readonly bloomWide: boolean;
  /** Horizontal strips a detail bake is spread over (one strip per frame). */
  readonly bakeSlices: number;
  /** Lowest internal resolution scale dynamic resolution may reach. */
  readonly minScale: number;
  /** Longest side of any internal target, device px. */
  readonly maxTargetPx: number;
  /** Deep-field background layers (distant galaxies + faint stars). */
  readonly backgroundLayers: number;
  /** Film grain and vignette in the final composite. */
  readonly grain: boolean;
}

export const QUALITY_TIERS: Readonly<Record<QualityTierName, QualityTier>> = {
  high: {
    name: 'high',
    bakeScale: 0.75,
    baseSize: 2048,
    octaves: 7,
    bloomMips: 6,
    bloomWide: true,
    bakeSlices: 1,
    minScale: 0.7,
    maxTargetPx: 4096,
    backgroundLayers: 3,
    grain: true,
  },
  medium: {
    name: 'medium',
    bakeScale: 0.5,
    baseSize: 1024,
    octaves: 6,
    bloomMips: 5,
    bloomWide: true,
    bakeSlices: 2,
    minScale: 0.6,
    maxTargetPx: 2880,
    backgroundLayers: 3,
    grain: true,
  },
  low: {
    name: 'low',
    bakeScale: 0.35,
    baseSize: 512,
    octaves: 5,
    bloomMips: 4,
    bloomWide: false,
    bakeSlices: 4,
    minScale: 0.5,
    maxTargetPx: 1920,
    backgroundLayers: 2,
    grain: false,
  },
};

const TIER_ORDER: readonly QualityTierName[] = ['low', 'medium', 'high'];

/** What the device told us at context creation. */
export interface DeviceHints {
  /** RGBA16F render targets work (verified with a real attachment). */
  readonly hdr: boolean;
  /** WEBGL_debug_renderer_info renderer string, when exposed. */
  readonly renderer?: string;
  /** navigator.deviceMemory (GB), when exposed. */
  readonly deviceMemoryGb?: number;
  /** Coarse pointer / small screen. */
  readonly mobile?: boolean;
  /** Device pixels of the canvas backing store. */
  readonly pixels?: number;
}

/** True for CPU rasterisers (SwiftShader, llvmpipe, WARP…). */
export function isSoftwareRenderer(renderer: string | undefined): boolean {
  return /swiftshader|llvmpipe|software|softpipe|basic render|warp/i.test(renderer ?? '');
}

/**
 * The tier to START on. A manual preference always wins; `auto` picks from the
 * device and is then adapted by {@link DynamicResolution}.
 */
export function chooseTier(pref: QualityPreference, hints: DeviceHints): QualityTierName {
  if (pref !== 'auto') {
    return pref;
  }
  if (!hints.hdr || isSoftwareRenderer(hints.renderer)) {
    return 'low';
  }
  if (hints.mobile || (hints.deviceMemoryGb !== undefined && hints.deviceMemoryGb <= 4)) {
    return 'medium';
  }
  // Integrated GPUs driving a very large backing store start one tier down.
  if (/intel|uhd|iris|mali|adreno|powervr/i.test(hints.renderer ?? '')) {
    return 'medium';
  }
  return 'high';
}

/** Parse a stored / query-string preference; anything unknown is `auto`. */
export function parseQualityPreference(v: string | null | undefined): QualityPreference {
  return v === 'high' || v === 'medium' || v === 'low' ? v : 'auto';
}

export const RESOLUTION_STEPS: readonly number[] = [1, 0.85, 0.7, 0.6, 0.5];

/** Frame time above which resolution is reduced (below ~42 fps). */
export const SLOW_FRAME_MS = 24;
/** Frame time below which resolution may be raised again. */
export const FAST_FRAME_MS = 18.5;
/** Frames averaged before a decision. */
export const DECISION_FRAMES = 30;

export interface DynamicResolutionState {
  readonly tier: QualityTierName;
  readonly scale: number;
}

/**
 * Dynamic resolution + automatic tier adaptation driven by measured frame
 * time. Every {@link DECISION_FRAMES} frames it compares the average frame time
 * with the thresholds:
 *
 *  - slow  -> one resolution step down; at the tier's floor, one tier down;
 *  - fast  -> one step back up, but never above a level that was just found
 *             too slow until `RETRY_DECISIONS` decisions have passed (so it
 *             does not oscillate at a vsync boundary).
 *
 * A manual tier pins the tier (resolution still adapts within it). `locked`
 * freezes everything (screenshots, tests).
 */
export class DynamicResolution {
  private tierIdx: number;
  private stepIdx = 0;
  private sum = 0;
  private n = 0;
  private cooldown = 0;
  private readonly auto: boolean;
  locked = false;

  constructor(start: QualityTierName, pref: QualityPreference) {
    this.tierIdx = TIER_ORDER.indexOf(start);
    this.auto = pref === 'auto';
  }

  get state(): DynamicResolutionState {
    return { tier: TIER_ORDER[this.tierIdx], scale: RESOLUTION_STEPS[this.stepIdx] };
  }

  /** Pin an exact scale (diagnostics). */
  pin(scale: number): void {
    let best = 0;
    for (let i = 1; i < RESOLUTION_STEPS.length; i++) {
      if (Math.abs(RESOLUTION_STEPS[i] - scale) < Math.abs(RESOLUTION_STEPS[best] - scale)) {
        best = i;
      }
    }
    this.stepIdx = best;
    this.locked = true;
  }

  /**
   * Feed one frame time (ms). Returns true when the tier or scale changed.
   * Gaps (tab hidden, idle loop) must not be fed — the caller skips dt > 250 ms.
   */
  sample(frameMs: number): boolean {
    if (this.locked) {
      return false;
    }
    this.sum += frameMs;
    this.n++;
    if (this.n < DECISION_FRAMES) {
      return false;
    }
    const avg = this.sum / this.n;
    this.sum = 0;
    this.n = 0;
    if (this.cooldown > 0) {
      this.cooldown--;
    }
    const tier = QUALITY_TIERS[TIER_ORDER[this.tierIdx]];
    if (avg > SLOW_FRAME_MS) {
      this.cooldown = RETRY_DECISIONS;
      const next = this.stepIdx + 1;
      if (next < RESOLUTION_STEPS.length && RESOLUTION_STEPS[next] >= tier.minScale) {
        this.stepIdx = next;
        return true;
      }
      if (this.auto && this.tierIdx > 0) {
        this.tierIdx--;
        // Stay at the lower tier's floor or above; keep the reduced resolution.
        const floor = QUALITY_TIERS[TIER_ORDER[this.tierIdx]].minScale;
        while (this.stepIdx > 0 && RESOLUTION_STEPS[this.stepIdx] < floor) {
          this.stepIdx--;
        }
        return true;
      }
      return false;
    }
    if (avg < FAST_FRAME_MS && this.cooldown === 0 && this.stepIdx > 0) {
      this.stepIdx--;
      // If this proves too slow the slow branch re-arms the cooldown.
      this.cooldown = 2;
      return true;
    }
    return false;
  }
}

/** Decisions to wait after a slow verdict before trying a higher level again. */
export const RETRY_DECISIONS = 8;

/**
 * Internal target size for a canvas of `w`x`h` device px at `scale`, clamped
 * so the longest side never exceeds the tier's `maxTargetPx`.
 */
export function internalSize(
  w: number,
  h: number,
  scale: number,
  tier: QualityTier,
): { w: number; h: number; scale: number } {
  const longest = Math.max(w, h, 1);
  const s = Math.min(scale, tier.maxTargetPx / longest);
  return { w: Math.max(1, Math.round(w * s)), h: Math.max(1, Math.round(h * s)), scale: s };
}
