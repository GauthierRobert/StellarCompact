import {
  FULLSCREEN_VERT,
  bindTex,
  freeTarget,
  linkProgram,
  loc,
  makeTarget,
  wrapToPeriod,
  type GL,
  type Target,
  type TargetFormat,
} from './gl-utils';
import {
  bakeKey,
  baseRect,
  detailStale,
  detailUseful,
  featureWindow,
  macroOrigins,
  octaveWindow,
  planDetailBake,
  resolveAmount,
  type BakeRect,
  type ViewRect,
} from './galaxy-field';
import type { QualityTier } from './quality';
import { GALAXY_BAKE_FRAG, GALAXY_FRAG } from './shaders/galaxy.glsl';

/** Seconds a freshly baked detail target takes to fade in over the old one. */
const DETAIL_FADE_S = 0.18;
/** Parallax of the three deep-field layers (fraction of the foreground pan). */
const BG_PARALLAX: readonly number[] = [0.11, 0.065, 0.03];
/** Slow drift of the deep-field layers, CSS px per second (frozen with the clock). */
const BG_DRIFT: readonly (readonly [number, number])[] = [
  [0.35, 0.1],
  [0.2, -0.06],
  [0.09, 0.04],
];
/** Cell size (CSS px) of each deep-field layer — mirrors GALAXY_FRAG. */
const BG_CELL_CSS: readonly number[] = [22, 37, 230];

interface DetailSlot {
  target: Target | null;
  rect: BakeRect | null;
  resolve: number;
}

/** Everything the per-frame galaxy draw needs to know about the camera. */
export interface GalaxyView {
  /** Camera world centre (float64). */
  readonly camX: number;
  readonly camY: number;
  /** Target px per world unit. */
  readonly scalePx: number;
  /** Target size. */
  readonly widthPx: number;
  readonly heightPx: number;
  /** Target px per CSS px. */
  readonly px: number;
  readonly rMax: number;
  /** Physical zoom level (0 = a small galaxy fills the screen). */
  readonly physicalLevel: number;
}

/**
 * The galaxy imagery: baked render targets + the cheap per-frame pass that
 * samples them.
 *
 *  - `base`    the whole galaxy, baked once per (radius, tier);
 *  - `detail`  the view grown by a margin, re-baked only when the camera
 *              leaves it or the zoom drifts ~30 % from the bake's texel size.
 *              A bake is spread over `tier.bakeSlices` frames (one strip per
 *              frame) into a spare target and then cross-faded in, so the
 *              frame never waits on it and nothing pops.
 *
 * While the camera moves inside a bake the per-frame cost is a few texture
 * taps per pixel — the fractal noise runs only in the bake.
 */
export class GalaxyPass {
  private bakeProg: WebGLProgram | null;
  private drawProg: WebGLProgram | null;
  private vao: WebGLVertexArrayObject | null;

  private base: Target | null = null;
  private baseRectV: BakeRect | null = null;
  private baseKey = '';

  private readonly slots: [DetailSlot, DetailSlot] = [
    { target: null, rect: null, resolve: 0 },
    { target: null, rect: null, resolve: 0 },
  ];
  /** Slot shown at full strength, or -1. */
  private cur = -1;
  private curMix = 0;
  /** Slot being baked / faded in, or -1. */
  private next = -1;
  private nextRows = 0;
  private nextFade = 0;
  private nextRmax = 0;

  /** Accumulated foreground pan in target px (drives the parallax layers). */
  private panX = 0;
  private panY = 0;
  private lastCamX = NaN;
  private lastCamY = NaN;
  private readonly bgOffsets = new Float32Array(6);
  private readonly rectScratch = new Float32Array(4);
  private readonly viewScratch = { cx: 0, cy: 0, hx: 0, hy: 0, widthPx: 0, heightPx: 0 };

  /** Bakes started (diagnostics / tests). */
  bakeCount = 0;
  /** Bake strips drawn (diagnostics / tests). */
  sliceCount = 0;

  constructor(
    private readonly gl: GL,
    private readonly format: TargetFormat,
  ) {
    this.bakeProg = linkProgram(gl, FULLSCREEN_VERT, GALAXY_BAKE_FRAG);
    this.drawProg = linkProgram(gl, FULLSCREEN_VERT, GALAXY_FRAG);
    this.vao = gl.createVertexArray();
  }

  /** True while a bake or a cross-fade is in progress (more frames needed). */
  get busy(): boolean {
    return this.next >= 0 || (this.cur < 0 && this.curMix > 0);
  }

  /** The whole-galaxy bake (rgb colour, a = dust optical depth), once built. */
  get baseTexture(): WebGLTexture | null {
    return this.base?.tex ?? null;
  }
  get baseBake(): BakeRect | null {
    return this.baseRectV;
  }

  /**
   * Advance the bakes for this frame. At most one strip of one bake is drawn
   * per call (plus, once per galaxy, the base bake). Leaves the framebuffer
   * binding and viewport undefined — the caller rebinds its scene target.
   */
  update(view: GalaxyView, tier: QualityTier, dtSeconds: number): void {
    const gl = this.gl;
    if (!this.bakeProg || view.rMax <= 0) {
      return;
    }
    this.ensureBase(view.rMax, tier);
    const base = this.baseRectV;
    if (!base) {
      return;
    }
    const vr = this.viewScratch;
    vr.cx = view.camX;
    vr.cy = view.camY;
    vr.hx = view.widthPx / 2 / view.scalePx;
    vr.hy = view.heightPx / 2 / view.scalePx;
    vr.widthPx = view.widthPx;
    vr.heightPx = view.heightPx;
    const resolve = Math.round(resolveAmount(view.physicalLevel) * 16) / 16;
    const useful = detailUseful(vr, tier.bakeScale, base);

    if (this.next >= 0) {
      const slot = this.slots[this.next];
      const t = slot.target as Target;
      if (this.nextRmax !== view.rMax) {
        this.next = -1; // galaxy changed mid-bake: abandon it
      } else if (this.nextRows < t.h) {
        const rows = Math.ceil(t.h / Math.max(1, tier.bakeSlices));
        const y0 = this.nextRows;
        const y1 = Math.min(t.h, y0 + rows);
        this.bake(t, slot.rect as BakeRect, view.rMax, slot.resolve, tier.octaves, y0, y1);
        this.nextRows = y1;
      } else {
        this.nextFade += dtSeconds / DETAIL_FADE_S;
        if (this.nextFade >= 1 || this.cur < 0) {
          this.cur = this.next;
          this.curMix = 1;
          this.next = -1;
        }
      }
    } else if (useful) {
      const curSlot = this.cur >= 0 ? this.slots[this.cur] : null;
      const stale =
        !curSlot ||
        detailStale(curSlot.rect, vr, tier.bakeScale) ||
        Math.abs(curSlot.resolve - resolve) >= 0.124;
      if (stale) {
        this.startBake(vr, tier, view.rMax, resolve);
      }
    } else if (this.cur >= 0) {
      // Whole-galaxy view: the base bake is as sharp as detail would be.
      this.cur = -1;
    }
    if (this.cur < 0 && this.curMix > 0) {
      this.curMix = Math.max(0, this.curMix - dtSeconds / DETAIL_FADE_S);
    }
    gl.disable(gl.SCISSOR_TEST);
  }

  private startBake(vr: ViewRect, tier: QualityTier, rMax: number, resolve: number): void {
    const gl = this.gl;
    const rect = planDetailBake(vr, tier.bakeScale);
    const idx = this.cur === 0 ? 1 : 0;
    const slot = this.slots[idx];
    if (!slot.target || slot.target.w !== rect.w || slot.target.h !== rect.h) {
      freeTarget(gl, slot.target);
      slot.target = null;
      try {
        slot.target = makeTarget(gl, rect.w, rect.h, this.format);
      } catch {
        return; // out of memory: keep showing what we have
      }
    }
    slot.rect = rect;
    slot.resolve = resolve;
    this.next = idx;
    this.nextRows = 0;
    this.nextFade = 0;
    this.nextRmax = rMax;
    this.bakeCount++;
  }

  private ensureBase(rMax: number, tier: QualityTier): void {
    const gl = this.gl;
    const key = `${rMax}|${tier.baseSize}`;
    if (this.base && this.baseKey === key) {
      return;
    }
    freeTarget(gl, this.base);
    this.base = null;
    this.baseRectV = null;
    // A new galaxy invalidates every detail bake.
    this.cur = -1;
    this.curMix = 0;
    this.next = -1;
    try {
      this.base = makeTarget(gl, tier.baseSize, tier.baseSize, this.format);
    } catch {
      return;
    }
    const rect = baseRect(rMax, tier.baseSize);
    this.bake(this.base, rect, rMax, 0, tier.octaves, 0, rect.h);
    this.baseRectV = rect;
    this.baseKey = key;
    this.bakeCount++;
  }

  /** Render rows [y0, y1) of `rect` into `target`. */
  private bake(
    target: Target,
    rect: BakeRect,
    rMax: number,
    resolve: number,
    octaves: number,
    y0: number,
    y1: number,
  ): void {
    const gl = this.gl;
    const prog = this.bakeProg;
    const cxN = rect.cx / rMax;
    const cyN = rect.cy / rMax;
    const texelN = rect.texel / rMax;
    const oct = octaveWindow(cxN, cyN, texelN, rMax, octaves);
    const feat = featureWindow(cxN, cyN, texelN);
    const macro = macroOrigins(cxN, cyN);
    gl.bindFramebuffer(gl.FRAMEBUFFER, target.fb);
    gl.viewport(0, 0, target.w, target.h);
    gl.disable(gl.BLEND);
    gl.enable(gl.SCISSOR_TEST);
    gl.scissor(0, y0, target.w, y1 - y0);
    gl.useProgram(prog);
    gl.uniform2f(loc(gl, prog, 'uCenterN'), cxN, cyN);
    gl.uniform2f(loc(gl, prog, 'uHalfN'), rect.hx / rMax, rect.hy / rMax);
    gl.uniform1fv(loc(gl, prog, 'uOctFreq'), oct.freq);
    gl.uniform2fv(loc(gl, prog, 'uOctOrigin'), oct.origin);
    gl.uniform1fv(loc(gl, prog, 'uOctWeight'), oct.weight);
    gl.uniform1fv(loc(gl, prog, 'uOctGrain'), oct.grain);
    gl.uniform1fv(loc(gl, prog, 'uOctIndex'), oct.index);
    gl.uniform2fv(loc(gl, prog, 'uMacroOrigin'), macro.origin);
    gl.uniform1fv(loc(gl, prog, 'uMacroFreq'), macro.freq);
    gl.uniform1fv(loc(gl, prog, 'uFeatFreq'), feat.freq);
    gl.uniform2fv(loc(gl, prog, 'uFeatOrigin'), feat.origin);
    gl.uniform1fv(loc(gl, prog, 'uFeatWeight'), feat.weight);
    gl.uniform1f(loc(gl, prog, 'uResolve'), resolve);
    gl.uniform1f(loc(gl, prog, 'uPack'), this.format === 'rgba8' ? 1 : 0);
    gl.bindVertexArray(this.vao);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    gl.bindVertexArray(null);
    gl.disable(gl.SCISSOR_TEST);
    gl.enable(gl.BLEND);
    this.sliceCount++;
  }

  /** Identity of the detail bake on screen (tests / diagnostics). */
  currentKey(rMax: number): string {
    const s = this.cur >= 0 ? this.slots[this.cur] : null;
    return s?.rect ? bakeKey(rMax, s.rect, s.resolve) : '';
  }

  /**
   * Draw void + deep field + galaxy into the bound target (no blending).
   * `encode` is the scene encode gain (1 for an HDR target); `dither` adds
   * ordered noise for 8-bit targets.
   */
  draw(
    view: GalaxyView,
    tier: QualityTier,
    galaxyGain: number,
    encode: number,
    dither: boolean,
    timeSeconds: number,
    ldrTonemap = -1,
  ): void {
    const gl = this.gl;
    const prog = this.drawProg;
    if (!prog || !this.base || !this.baseRectV) {
      return;
    }
    // Parallax: accumulate the foreground pan in px (zoom alone moves nothing).
    if (Number.isFinite(this.lastCamX)) {
      this.panX += (view.camX - this.lastCamX) * view.scalePx;
      this.panY += (view.camY - this.lastCamY) * view.scalePx;
    }
    this.lastCamX = view.camX;
    this.lastCamY = view.camY;
    for (let i = 0; i < 3; i++) {
      const period = BG_CELL_CSS[i] * view.px * 1024;
      this.bgOffsets[i * 2] = wrapToPeriod(
        this.panX * BG_PARALLAX[i] + BG_DRIFT[i][0] * timeSeconds * view.px,
        period,
      );
      this.bgOffsets[i * 2 + 1] = wrapToPeriod(
        this.panY * BG_PARALLAX[i] + BG_DRIFT[i][1] * timeSeconds * view.px,
        period,
      );
    }
    // Keep the accumulator itself bounded (common multiple of every period).
    const wrapAll = 22 * 37 * 230 * 1024 * view.px * 1000;
    this.panX = this.panX % wrapAll;
    this.panY = this.panY % wrapAll;

    gl.disable(gl.BLEND);
    gl.useProgram(prog);
    gl.uniform2f(loc(gl, prog, 'uViewportPx'), view.widthPx, view.heightPx);
    gl.uniform1f(loc(gl, prog, 'uScalePx'), view.scalePx);
    gl.uniform1f(loc(gl, prog, 'uPx'), view.px);
    gl.uniform1f(loc(gl, prog, 'uGalaxyGain'), galaxyGain);
    gl.uniform1f(loc(gl, prog, 'uEncode'), encode);
    gl.uniform1f(loc(gl, prog, 'uDither'), dither ? 1 : 0);
    gl.uniform1f(loc(gl, prog, 'uPack'), this.format === 'rgba8' ? 1 : 0);
    gl.uniform1f(loc(gl, prog, 'uLdr'), ldrTonemap >= 0 ? 1 : 0);
    gl.uniform1i(loc(gl, prog, 'uTonemap'), Math.max(0, ldrTonemap));
    gl.uniform1i(loc(gl, prog, 'uBgLayers'), tier.backgroundLayers);
    gl.uniform2fv(loc(gl, prog, 'uBgOffset'), this.bgOffsets);
    bindTex(gl, prog, 'uBase', this.base.tex, 0);
    gl.uniform4fv(loc(gl, prog, 'uBaseRect'), this.rectUniform(this.baseRectV, view));

    const a = this.cur >= 0 ? this.slots[this.cur] : null;
    const fading = this.next >= 0 && this.nextRows >= (this.slots[this.next].target?.h ?? 1e9);
    const b = fading ? this.slots[this.next] : null;
    // A slot fading OUT (cur just dropped) keeps drawing through curMix.
    const out = !a && this.curMix > 0 ? this.lastShown : null;
    const shownA = a ?? out;
    if (a) {
      this.lastShown = a;
    }
    if (shownA?.target && shownA.rect) {
      bindTex(gl, prog, 'uDetailA', shownA.target.tex, 1);
      gl.uniform4fv(loc(gl, prog, 'uDetARect'), this.rectUniform(shownA.rect, view));
      gl.uniform1f(loc(gl, prog, 'uDetAMix'), a ? 1 : this.curMix);
    } else {
      bindTex(gl, prog, 'uDetailA', this.base.tex, 1);
      gl.uniform1f(loc(gl, prog, 'uDetAMix'), 0);
    }
    if (b?.target && b.rect) {
      bindTex(gl, prog, 'uDetailB', b.target.tex, 2);
      gl.uniform4fv(loc(gl, prog, 'uDetBRect'), this.rectUniform(b.rect, view));
      const f = Math.min(1, this.nextFade);
      gl.uniform1f(loc(gl, prog, 'uDetBMix'), f * f * (3 - 2 * f));
    } else {
      bindTex(gl, prog, 'uDetailB', this.base.tex, 2);
      gl.uniform1f(loc(gl, prog, 'uDetBMix'), 0);
    }
    gl.bindVertexArray(this.vao);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    gl.bindVertexArray(null);
    gl.enable(gl.BLEND);
  }

  private lastShown: DetailSlot | null = null;

  /** Camera-relative rect uniform: centre offset + reciprocal size (float32-safe). */
  private rectUniform(r: BakeRect, view: GalaxyView): Float32Array {
    const u = this.rectScratch;
    u[0] = r.cx - view.camX;
    u[1] = r.cy - view.camY;
    u[2] = 1 / (2 * r.hx);
    u[3] = 1 / (2 * r.hy);
    return u;
  }

  dispose(): void {
    const gl = this.gl;
    freeTarget(gl, this.base);
    for (const s of this.slots) {
      freeTarget(gl, s.target);
      s.target = null;
      s.rect = null;
    }
    gl.deleteProgram(this.bakeProg);
    gl.deleteProgram(this.drawProg);
    gl.deleteVertexArray(this.vao);
    this.base = null;
    this.baseRectV = null;
    this.bakeProg = null;
    this.drawProg = null;
    this.vao = null;
    this.cur = -1;
    this.next = -1;
    this.lastShown = null;
  }
}
