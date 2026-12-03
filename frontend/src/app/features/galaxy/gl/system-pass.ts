import { QuadBatch, linkProgram, loc, type GL } from './gl-utils';
import {
  ORBIT_FRAG,
  ORBIT_VERT,
  PLANET_FRAG,
  PLANET_VERT,
  SUN_FRAG,
  SUN_VERT,
} from './shaders/system.glsl';
import { classTint } from './star-psf';
import type { RenderSystem, ViewTransform } from '../render-model';
import {
  MAX_PLANETS,
  MAX_SYSTEMS,
  orbitRadiusWorld,
  planetAngle,
  planetHasRings,
  planetRadiusWorld,
  sunRadiusWorld,
  systemHash,
} from '../system-layout';

/** Smallest drawn sun / planet radius, CSS px (they stay readable dots). */
const MIN_SUN_CSS_PX = 1.4;
const MIN_PLANET_CSS_PX = 1.1;

export interface SystemFrame {
  readonly systems: readonly RenderSystem[];
  readonly view: ViewTransform;
  /** Target px per device px (internal resolution scale). */
  readonly k: number;
  /** Target px per world unit / target size / target px per CSS px. */
  readonly scalePx: number;
  readonly widthPx: number;
  readonly heightPx: number;
  readonly px: number;
  /** System-detail opacity 0..1 (zoom gate). */
  readonly alpha: number;
  readonly time: number;
  readonly encode: number;
}

/**
 * The system view: an HDR sun, anti-aliased orbit rings and lit planets for the
 * few stars nearest the view centre. Three instanced draws, bounded by
 * MAX_SYSTEMS x MAX_PLANETS; nothing is drawn below system zoom.
 */
export class SystemPass {
  private sunProg: WebGLProgram | null;
  private orbitProg: WebGLProgram | null;
  private planetProg: WebGLProgram | null;
  private readonly suns: QuadBatch;
  private readonly orbits: QuadBatch;
  private readonly planets: QuadBatch;

  constructor(private readonly gl: GL) {
    this.sunProg = linkProgram(gl, SUN_VERT, SUN_FRAG);
    this.orbitProg = linkProgram(gl, ORBIT_VERT, ORBIT_FRAG);
    this.planetProg = linkProgram(gl, PLANET_VERT, PLANET_FRAG);
    const one = (n: number, from = 2): [number, number][] =>
      Array.from({ length: n }, (_, i) => [from + i, 1] as [number, number]);
    this.suns = new QuadBatch(gl, [[1, 2], [2, 1], [3, 3], [4, 1], [5, 1]], MAX_SYSTEMS);
    this.orbits = new QuadBatch(gl, [[1, 2], ...one(3)], MAX_SYSTEMS * MAX_PLANETS);
    this.planets = new QuadBatch(gl, [[1, 2], ...one(6)], MAX_SYSTEMS * MAX_PLANETS);
    this.suns.ensure(MAX_SYSTEMS);
    this.orbits.ensure(MAX_SYSTEMS * MAX_PLANETS);
    this.planets.ensure(MAX_SYSTEMS * MAX_PLANETS);
  }

  /** Draw into the bound target. Returns the number of instanced draw calls. */
  draw(f: SystemFrame): number {
    const gl = this.gl;
    if (!this.sunProg || f.alpha <= 0.003 || f.systems.length === 0) {
      return 0;
    }
    const W = f.widthPx;
    const H = f.heightPx;
    const sun = this.suns.data;
    const orb = this.orbits.data;
    const pl = this.planets.data;
    let ns = 0;
    let no = 0;
    let np = 0;
    const nSys = Math.min(f.systems.length, MAX_SYSTEMS);
    for (let s = 0; s < nSys; s++) {
      const sys = f.systems[s];
      const p = f.view.w2s(sys.x, sys.y);
      const cx = p.x * f.k;
      const cy = p.y * f.k;
      const reach = (orbitRadiusWorld(MAX_PLANETS) + 0.3) * f.scalePx;
      if (cx < -reach || cx > W + reach || cy < -reach || cy > H + reach) {
        continue;
      }
      const tint = classTint(sys.k);
      const sunR = Math.max(MIN_SUN_CSS_PX * f.px, sunRadiusWorld(sys.sz) * f.scalePx);
      let o = ns * 8;
      sun[o] = cx;
      sun[o + 1] = cy;
      sun[o + 2] = sunR;
      sun[o + 3] = tint[0];
      sun[o + 4] = tint[1];
      sun[o + 5] = tint[2];
      sun[o + 6] = systemHash(sys.id, 1);
      sun[o + 7] = f.alpha;
      ns++;
      const nPl = Math.min(sys.planets.length, MAX_PLANETS);
      for (let i = 0; i < nPl; i++) {
        const planet = sys.planets[i];
        const ang = planetAngle(sys.id, planet.orbit, f.time);
        const orbitR = orbitRadiusWorld(planet.orbit) * f.scalePx;
        o = no * 5;
        orb[o] = cx;
        orb[o + 1] = cy;
        orb[o + 2] = orbitR;
        orb[o + 3] = ang;
        orb[o + 4] = f.alpha;
        no++;
        const px = cx + Math.cos(ang) * orbitR;
        const py = cy + Math.sin(ang) * orbitR;
        const r = Math.max(
          MIN_PLANET_CSS_PX * f.px,
          planetRadiusWorld(planet.size, planet.biome) * f.scalePx,
        );
        const ring = planetHasRings(planet.biome, planet.size);
        const ext = r * (ring ? 2.6 : 1.45);
        if (px < -ext || px > W + ext || py < -ext || py > H + ext) {
          continue;
        }
        o = np * 8;
        pl[o] = px;
        pl[o + 1] = py;
        pl[o + 2] = r;
        pl[o + 3] = ang + Math.PI; // direction back to the star
        pl[o + 4] = planet.biome;
        pl[o + 5] = systemHash(sys.id, 40 + planet.orbit);
        pl[o + 6] = f.alpha;
        pl[o + 7] = ring ? 1 : 0;
        np++;
      }
    }
    let calls = 0;
    gl.enable(gl.BLEND);
    const t = f.time % 4096;
    if (no > 0) {
      gl.blendFunc(gl.ONE, gl.ONE);
      gl.useProgram(this.orbitProg);
      gl.uniform2f(loc(gl, this.orbitProg, 'uViewportPx'), W, H);
      gl.uniform1f(loc(gl, this.orbitProg, 'uPx'), f.px);
      gl.uniform1f(loc(gl, this.orbitProg, 'uEncode'), f.encode);
      this.orbits.upload(no);
      this.orbits.draw(no);
      calls++;
    }
    if (ns > 0) {
      gl.blendFunc(gl.ONE, gl.ONE);
      gl.useProgram(this.sunProg);
      gl.uniform2f(loc(gl, this.sunProg, 'uViewportPx'), W, H);
      gl.uniform1f(loc(gl, this.sunProg, 'uMaxQuad'), Math.max(W, H) * 1.1);
      gl.uniform1f(loc(gl, this.sunProg, 'uTime'), t);
      gl.uniform1f(loc(gl, this.sunProg, 'uEncode'), f.encode);
      this.suns.upload(ns);
      this.suns.draw(ns);
      calls++;
    }
    if (np > 0) {
      // Planets occlude what is behind them: premultiplied alpha.
      gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
      gl.useProgram(this.planetProg);
      gl.uniform2f(loc(gl, this.planetProg, 'uViewportPx'), W, H);
      gl.uniform1f(loc(gl, this.planetProg, 'uTime'), t);
      gl.uniform1f(loc(gl, this.planetProg, 'uEncode'), f.encode);
      this.planets.upload(np);
      this.planets.draw(np);
      calls++;
    }
    gl.blendFunc(gl.ONE, gl.ONE);
    return calls;
  }

  dispose(): void {
    const gl = this.gl;
    gl.deleteProgram(this.sunProg);
    gl.deleteProgram(this.orbitProg);
    gl.deleteProgram(this.planetProg);
    this.sunProg = null;
    this.orbitProg = null;
    this.planetProg = null;
    this.suns.dispose();
    this.orbits.dispose();
    this.planets.dispose();
  }
}
