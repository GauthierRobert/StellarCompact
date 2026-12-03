import { BLUE_NOISE_SIZE, blueNoise } from './blue-noise';
import {
  FULLSCREEN_VERT,
  bindTex,
  freeTarget,
  linkProgram,
  loc,
  makeTarget,
  type GL,
  type Target,
} from './gl-utils';
import type { QualityTier } from './quality';
import {
  BLOOM_DOWN_FRAG,
  BLOOM_UP_FRAG,
  COMPOSITE_FRAG,
  TONEMAP_MODES,
  type TonemapName,
} from './shaders/post.glsl';

/** Scene-linear luminance where bloom starts to pick up. */
export const BLOOM_KNEE = 0.55;
/** Smallest bloom mip side, px. */
const MIN_MIP_PX = 4;

export interface CompositeOptions {
  readonly exposure: number;
  readonly tonemap: TonemapName;
  readonly bloomStrength: number;
  readonly vignette: number;
  readonly grain: number;
  /** Seconds (frozen under reduced motion): steps the grain pattern. */
  readonly time: number;
}

/** Bloom mip sizes for a `w`x`h` scene: halves until a side reaches the floor. */
export function bloomMipSizes(w: number, h: number, mips: number): { w: number; h: number }[] {
  const out: { w: number; h: number }[] = [];
  let mw = w;
  let mh = h;
  for (let i = 0; i < mips; i++) {
    mw = Math.max(1, Math.floor(mw / 2));
    mh = Math.max(1, Math.floor(mh / 2));
    if (Math.min(mw, mh) < MIN_MIP_PX && out.length > 0) {
      break;
    }
    out.push({ w: mw, h: mh });
  }
  return out;
}

/**
 * The HDR scene target and everything between it and the screen: mip-chain
 * bloom, then one composite pass (exposure, vignette, grain, tone map, sRGB,
 * blue-noise dither). The scene target may be smaller than the canvas (dynamic
 * resolution); the composite upsamples it.
 */
export class PostPipeline {
  private downProg: WebGLProgram | null;
  private upProg: WebGLProgram | null;
  private compositeProg: WebGLProgram | null;
  private vao: WebGLVertexArrayObject | null;
  private noiseTex: WebGLTexture | null;
  private scene: Target | null = null;
  private mips: Target[] = [];
  private mipKey = '';

  constructor(private readonly gl: GL) {
    this.downProg = linkProgram(gl, FULLSCREEN_VERT, BLOOM_DOWN_FRAG);
    this.upProg = linkProgram(gl, FULLSCREEN_VERT, BLOOM_UP_FRAG);
    this.compositeProg = linkProgram(gl, FULLSCREEN_VERT, COMPOSITE_FRAG);
    this.vao = gl.createVertexArray();
    this.noiseTex = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, this.noiseTex);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.R8,
      BLUE_NOISE_SIZE,
      BLUE_NOISE_SIZE,
      0,
      gl.RED,
      gl.UNSIGNED_BYTE,
      blueNoise(),
    );
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.REPEAT);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.REPEAT);
    gl.bindTexture(gl.TEXTURE_2D, null);
  }

  /** Scene target size (0 before the first `ensure`). */
  get width(): number {
    return this.scene?.w ?? 0;
  }
  get height(): number {
    return this.scene?.h ?? 0;
  }
  /** Render targets alive (tests / diagnostics). */
  get targetCount(): number {
    return (this.scene ? 1 : 0) + this.mips.length;
  }

  /** (Re)allocate the scene + bloom targets. False when allocation failed. */
  ensure(w: number, h: number, tier: QualityTier): boolean {
    const gl = this.gl;
    const key = `${w}x${h}|${tier.bloomMips}`;
    if (this.scene && this.mipKey === key) {
      return true;
    }
    this.freeTargets();
    try {
      this.scene = makeTarget(gl, w, h, 'rgba16f');
      for (const s of bloomMipSizes(w, h, tier.bloomMips)) {
        this.mips.push(makeTarget(gl, s.w, s.h, 'rgba16f'));
      }
    } catch {
      this.freeTargets();
      return false;
    }
    this.mipKey = key;
    return true;
  }

  /** Bind and clear the scene target; the caller then draws the HDR passes. */
  beginScene(): void {
    const gl = this.gl;
    const s = this.scene as Target;
    gl.bindFramebuffer(gl.FRAMEBUFFER, s.fb);
    gl.viewport(0, 0, s.w, s.h);
    gl.clearColor(0, 0, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
  }

  /** Re-bind the scene target (after a pass that bound something else). */
  bindScene(): void {
    const gl = this.gl;
    const s = this.scene as Target;
    gl.bindFramebuffer(gl.FRAMEBUFFER, s.fb);
    gl.viewport(0, 0, s.w, s.h);
  }

  /** Bloom + composite the scene to the default framebuffer (`outW`x`outH`). */
  finish(outW: number, outH: number, tier: QualityTier, o: CompositeOptions): void {
    const gl = this.gl;
    const scene = this.scene;
    if (!scene) {
      return;
    }
    gl.bindVertexArray(this.vao);
    gl.disable(gl.BLEND);
    const mips = this.mips;
    const bloomOn = o.bloomStrength > 0 && mips.length > 0;
    if (bloomOn) {
      gl.useProgram(this.downProg);
      gl.uniform1f(loc(gl, this.downProg, 'uWide'), tier.bloomWide ? 1 : 0);
      gl.uniform1f(loc(gl, this.downProg, 'uKnee'), BLOOM_KNEE);
      let src: Target = scene;
      for (let i = 0; i < mips.length; i++) {
        const dst = mips[i];
        gl.bindFramebuffer(gl.FRAMEBUFFER, dst.fb);
        gl.viewport(0, 0, dst.w, dst.h);
        bindTex(gl, this.downProg, 'uSrc', src.tex, 0);
        gl.uniform2f(loc(gl, this.downProg, 'uTexel'), 1 / src.w, 1 / src.h);
        gl.uniform1f(loc(gl, this.downProg, 'uFirst'), i === 0 ? 1 : 0);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        src = dst;
      }
      // Upsample: each coarser level is tent-filtered and ADDED onto the finer.
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.ONE, gl.ONE);
      gl.useProgram(this.upProg);
      gl.uniform1f(loc(gl, this.upProg, 'uWeight'), 1);
      for (let i = mips.length - 2; i >= 0; i--) {
        const dst = mips[i];
        const from = mips[i + 1];
        gl.bindFramebuffer(gl.FRAMEBUFFER, dst.fb);
        gl.viewport(0, 0, dst.w, dst.h);
        bindTex(gl, this.upProg, 'uSrc', from.tex, 0);
        gl.uniform2f(loc(gl, this.upProg, 'uTexel'), 1 / from.w, 1 / from.h);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
      }
      gl.disable(gl.BLEND);
    }

    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, outW, outH);
    const prog = this.compositeProg;
    gl.useProgram(prog);
    bindTex(gl, prog, 'uScene', scene.tex, 0);
    bindTex(gl, prog, 'uBloom', bloomOn ? mips[0].tex : scene.tex, 1);
    bindTex(gl, prog, 'uNoise', this.noiseTex, 2);
    // The pyramid sums `mips` levels: normalise so strength is level-independent.
    gl.uniform1f(
      loc(gl, prog, 'uBloomStrength'),
      bloomOn ? o.bloomStrength / Math.max(1, mips.length) : 0,
    );
    gl.uniform1f(loc(gl, prog, 'uExposure'), o.exposure);
    gl.uniform1i(loc(gl, prog, 'uTonemap'), Math.max(0, TONEMAP_MODES.indexOf(o.tonemap)));
    gl.uniform1f(loc(gl, prog, 'uVignette'), o.vignette);
    gl.uniform1f(loc(gl, prog, 'uGrain'), o.grain);
    // Grain steps 12x a second with the scene clock (still when paused).
    const step = Math.floor(o.time * 12);
    gl.uniform2f(loc(gl, prog, 'uNoiseOffset'), (step * 17) % 64, (step * 29) % 64);
    const m = Math.max(outW, outH, 1);
    gl.uniform2f(loc(gl, prog, 'uAspect'), outW / m, outH / m);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    gl.bindVertexArray(null);
    gl.enable(gl.BLEND);
  }

  private freeTargets(): void {
    const gl = this.gl;
    freeTarget(gl, this.scene);
    for (const m of this.mips) {
      freeTarget(gl, m);
    }
    this.scene = null;
    this.mips = [];
    this.mipKey = '';
  }

  dispose(): void {
    const gl = this.gl;
    this.freeTargets();
    gl.deleteProgram(this.downProg);
    gl.deleteProgram(this.upProg);
    gl.deleteProgram(this.compositeProg);
    gl.deleteVertexArray(this.vao);
    gl.deleteTexture(this.noiseTex);
    this.downProg = null;
    this.upProg = null;
    this.compositeProg = null;
    this.vao = null;
    this.noiseTex = null;
  }
}
