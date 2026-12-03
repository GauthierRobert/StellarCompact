import { QuadBatch, bindTex, linkProgram, loc, type GL } from './gl-utils';
import type { BakeRect } from './galaxy-field';
import { STAR_FRAG, STAR_VERT } from './shaders/stars.glsl';
import { classTint, psfSigma, starFlux, starGain, twinkleAmount } from './star-psf';
import type { RenderStar } from '../render-model';

/** Most stars whose PSF can be suppressed in one frame (they are drawn as suns). */
export const MAX_HIDDEN_STARS = 8;

export interface StarFrame {
  readonly stars: readonly RenderStar[];
  /** Floating origin (float64) subtracted from every position before float32. */
  readonly originX: number;
  readonly originY: number;
  /** Camera world centre (float64). */
  readonly camX: number;
  readonly camY: number;
  /** Target px per world unit / target size / target px per CSS px. */
  readonly scalePx: number;
  readonly widthPx: number;
  readonly heightPx: number;
  readonly px: number;
  readonly physicalLevel: number;
  readonly time: number;
  /** Scene encode gain (1 in HDR). */
  readonly encode: number;
  /** Whole-galaxy bake for dust extinction (a = optical depth), or null. */
  readonly baseTex: WebGLTexture | null;
  readonly baseRect: BakeRect | null;
  /** Multiplier decoding the bake's alpha into optical depth. */
  readonly tauScale: number;
}

/**
 * The resolved-star pass: ONE instanced draw of every star in the scene, each
 * the shared PSF scaled by its flux. The instance buffer is re-packed only when
 * the star set or the floating origin changes; pan and zoom touch uniforms.
 */
export class StarPass {
  private prog: WebGLProgram | null;
  private readonly batch: QuadBatch;
  private uploadedStars: readonly unknown[] | null = null;
  private uploadedOriginX = NaN;
  private uploadedOriginY = NaN;
  private readonly hide = new Float32Array(MAX_HIDDEN_STARS * 3);
  private hideCount = 0;
  /** Instance-buffer uploads so far (tests / diagnostics). */
  uploads = 0;

  constructor(private readonly gl: GL) {
    this.prog = linkProgram(gl, STAR_VERT, STAR_FRAG);
    this.batch = new QuadBatch(
      gl,
      [
        [1, 2],
        [2, 3],
        [3, 1],
        [4, 1],
      ],
      1024,
    );
  }

  /**
   * Stars drawn as suns this frame: their PSF is scaled by `keep` (0 = gone).
   * Positions are absolute world; call before `draw`.
   */
  setHidden(count: number, x: ArrayLike<number>, y: ArrayLike<number>, keep: number): void {
    this.hideCount = Math.min(count, MAX_HIDDEN_STARS);
    for (let i = 0; i < this.hideCount; i++) {
      this.hide[i * 3] = x[i];
      this.hide[i * 3 + 1] = y[i];
      this.hide[i * 3 + 2] = keep;
    }
  }

  /** Draw into the bound target (additive). Returns the instances drawn. */
  draw(f: StarFrame): number {
    const gl = this.gl;
    const prog = this.prog;
    const count = f.stars.length;
    if (!prog || count === 0) {
      return 0;
    }
    if (
      this.uploadedStars !== f.stars ||
      this.uploadedOriginX !== f.originX ||
      this.uploadedOriginY !== f.originY
    ) {
      const buf = this.batch.ensure(count);
      let o = 0;
      for (let i = 0; i < count; i++) {
        const st = f.stars[i];
        const tint = classTint(st.k);
        buf[o] = st.x - f.originX;
        buf[o + 1] = st.y - f.originY;
        buf[o + 2] = tint[0];
        buf[o + 3] = tint[1];
        buf[o + 4] = tint[2];
        // LOD cross-fade weight scales the flux, so tile levels never pop.
        buf[o + 5] = starFlux(st.b, st.g) * (st.a === undefined ? 1 : st.a);
        const s = st.id * 0.6180339887;
        buf[o + 6] = s - Math.floor(s);
        o += 7;
      }
      this.batch.upload(count);
      this.uploadedStars = f.stars;
      this.uploadedOriginX = f.originX;
      this.uploadedOriginY = f.originY;
      this.uploads++;
    }
    const { sigma, energy } = psfSigma(f.px);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE);
    gl.useProgram(prog);
    gl.uniform2f(loc(gl, prog, 'uCamWorld'), f.camX - f.originX, f.camY - f.originY);
    gl.uniform1f(loc(gl, prog, 'uScalePx'), f.scalePx);
    gl.uniform2f(loc(gl, prog, 'uViewportPx'), f.widthPx, f.heightPx);
    gl.uniform1f(loc(gl, prog, 'uPx'), f.px);
    gl.uniform1f(loc(gl, prog, 'uGain'), starGain(f.physicalLevel) * energy);
    gl.uniform1f(loc(gl, prog, 'uSigma'), sigma);
    gl.uniform1f(loc(gl, prog, 'uTwinkle'), twinkleAmount(f.physicalLevel));
    gl.uniform1f(loc(gl, prog, 'uTime'), f.time % 4096);
    gl.uniform1f(loc(gl, prog, 'uEncode'), f.encode);
    if (f.baseTex && f.baseRect) {
      bindTex(gl, prog, 'uBase', f.baseTex, 0);
      gl.uniform4f(
        loc(gl, prog, 'uBaseRect'),
        f.baseRect.cx - f.originX,
        f.baseRect.cy - f.originY,
        1 / (2 * f.baseRect.hx),
        1 / (2 * f.baseRect.hy),
      );
      gl.uniform1f(loc(gl, prog, 'uExtinction'), 1);
      gl.uniform1f(loc(gl, prog, 'uTauScale'), f.tauScale);
    } else {
      gl.uniform1f(loc(gl, prog, 'uExtinction'), 0);
    }
    gl.uniform1i(loc(gl, prog, 'uHideCount'), this.hideCount);
    if (this.hideCount > 0) {
      const h = this.hideScratch;
      for (let i = 0; i < this.hideCount; i++) {
        h[i * 3] = this.hide[i * 3] - f.originX;
        h[i * 3 + 1] = this.hide[i * 3 + 1] - f.originY;
        h[i * 3 + 2] = this.hide[i * 3 + 2];
      }
      gl.uniform3fv(loc(gl, prog, 'uHide'), h);
    }
    this.batch.draw(count);
    return count;
  }

  private readonly hideScratch = new Float32Array(MAX_HIDDEN_STARS * 3);

  /** Forget the uploaded set (the next draw re-packs). */
  invalidate(): void {
    this.uploadedStars = null;
  }

  dispose(): void {
    this.gl.deleteProgram(this.prog);
    this.prog = null;
    this.batch.dispose();
    this.uploadedStars = null;
  }
}
