/**
 * Small WebGL2 helpers shared by the galaxy render passes: shader/program
 * build, a memoised uniform lookup, render targets and instanced-quad batches.
 * Plain TypeScript, no Angular.
 */

export type GL = WebGL2RenderingContext;

/** One offscreen colour target (texture + framebuffer). */
export interface Target {
  readonly fb: WebGLFramebuffer;
  readonly tex: WebGLTexture;
  readonly w: number;
  readonly h: number;
}

/** Texture storage of a render target. */
export type TargetFormat = 'rgba8' | 'rgba16f';

export function compileShader(gl: GL, type: number, src: string): WebGLShader {
  const shader = gl.createShader(type);
  if (!shader) {
    throw new Error('WebGL2: failed to create shader');
  }
  gl.shaderSource(shader, src);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    const log = gl.getShaderInfoLog(shader);
    gl.deleteShader(shader);
    throw new Error('WebGL2: shader compile failed: ' + log);
  }
  return shader;
}

export function linkProgram(gl: GL, vertSrc: string, fragSrc: string): WebGLProgram {
  const vs = compileShader(gl, gl.VERTEX_SHADER, vertSrc);
  const fs = compileShader(gl, gl.FRAGMENT_SHADER, fragSrc);
  const program = gl.createProgram();
  if (!program) {
    throw new Error('WebGL2: failed to create program');
  }
  gl.attachShader(program, vs);
  gl.attachShader(program, fs);
  gl.linkProgram(program);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    const log = gl.getProgramInfoLog(program);
    gl.deleteProgram(program);
    throw new Error('WebGL2: program link failed: ' + log);
  }
  return program;
}

const UNIFORM_CACHE = new WeakMap<WebGLProgram, Map<string, WebGLUniformLocation | null>>();

/**
 * Uniform location, memoised per program (getUniformLocation is a synchronous
 * driver round-trip and the passes ask for dozens per frame). Keyed weakly on
 * the program so entries die with it (dispose / context loss).
 */
export function loc(gl: GL, prog: WebGLProgram | null, name: string): WebGLUniformLocation | null {
  if (!prog) {
    return null;
  }
  let byName = UNIFORM_CACHE.get(prog);
  if (!byName) {
    byName = new Map();
    UNIFORM_CACHE.set(prog, byName);
  }
  let l = byName.get(name);
  if (l === undefined) {
    l = gl.getUniformLocation(prog, name);
    byName.set(name, l);
  }
  return l;
}

/** Bind `tex` to texture unit `unit` and point sampler `name` at it. */
export function bindTex(
  gl: GL,
  prog: WebGLProgram | null,
  name: string,
  tex: WebGLTexture | null,
  unit: number,
): void {
  gl.activeTexture(gl.TEXTURE0 + unit);
  gl.bindTexture(gl.TEXTURE_2D, tex);
  gl.uniform1i(loc(gl, prog, name), unit);
}

/** True when the context exposes the framebuffer/texture entry points we use. */
export function hasFramebufferApi(gl: GL): boolean {
  return (
    typeof gl.createFramebuffer === 'function' &&
    typeof gl.createTexture === 'function' &&
    typeof gl.framebufferTexture2D === 'function' &&
    typeof gl.texImage2D === 'function' &&
    typeof gl.bindFramebuffer === 'function' &&
    typeof gl.drawArrays === 'function'
  );
}

/**
 * Create a colour render target. Throws when the framebuffer is incomplete
 * (the caller degrades). `repeat` wraps the texture (tiling lookups).
 */
export function makeTarget(
  gl: GL,
  w: number,
  h: number,
  format: TargetFormat,
  repeat = false,
): Target {
  const tex = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, tex);
  if (format === 'rgba16f') {
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA16F, w, h, 0, gl.RGBA, gl.HALF_FLOAT, null);
  } else {
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
  }
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
  const wrap = repeat ? gl.REPEAT : gl.CLAMP_TO_EDGE;
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, wrap);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, wrap);
  const fb = gl.createFramebuffer();
  gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
  gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
  const incomplete =
    typeof gl.checkFramebufferStatus === 'function' &&
    gl.FRAMEBUFFER_COMPLETE !== undefined &&
    gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE;
  gl.bindFramebuffer(gl.FRAMEBUFFER, null);
  gl.bindTexture(gl.TEXTURE_2D, null);
  if (!tex || !fb || incomplete) {
    gl.deleteFramebuffer(fb);
    gl.deleteTexture(tex);
    throw new Error('WebGL2: framebuffer incomplete');
  }
  return { fb, tex, w, h };
}

export function freeTarget(gl: GL, t: Target | null): void {
  if (t) {
    gl.deleteFramebuffer(t.fb);
    gl.deleteTexture(t.tex);
  }
}

/**
 * Can this context render to (and blend into) RGBA16F? Requests the float
 * colour-buffer extension, then verifies with a real attachment — never trust
 * the extension string alone.
 */
export function supportsHalfFloatTargets(gl: GL): boolean {
  if (!hasFramebufferApi(gl) || typeof gl.getExtension !== 'function') {
    return false;
  }
  try {
    const ext =
      gl.getExtension('EXT_color_buffer_float') ?? gl.getExtension('EXT_color_buffer_half_float');
    if (!ext) {
      return false;
    }
    const t = makeTarget(gl, 4, 4, 'rgba16f');
    freeTarget(gl, t);
    return true;
  } catch {
    return false;
  }
}

/** [location, component count] of each per-instance attribute, in buffer order. */
export type InstanceLayout = readonly (readonly [number, number])[];

/**
 * An instanced-quad batch: one shared unit quad (TRIANGLE_STRIP, corners in
 * [-1,1] at attribute 0) plus a per-instance float buffer. The staging array
 * grows geometrically and is reused, so a steady frame allocates nothing.
 */
export class QuadBatch {
  private vao: WebGLVertexArrayObject | null;
  private quadBuf: WebGLBuffer | null;
  private instBuf: WebGLBuffer | null;
  readonly floatsPer: number;
  /** Staging array; write instances here, then `upload(count)`. */
  data = new Float32Array(0);
  private capacity = 0;

  constructor(
    private readonly gl: GL,
    layout: InstanceLayout,
    private readonly minCapacity = 256,
  ) {
    this.floatsPer = layout.reduce((n, [, size]) => n + size, 0);
    this.vao = gl.createVertexArray();
    gl.bindVertexArray(this.vao);
    this.quadBuf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, this.quadBuf);
    gl.bufferData(gl.ARRAY_BUFFER, UNIT_QUAD, gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    this.instBuf = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, this.instBuf);
    const stride = this.floatsPer * 4;
    let offset = 0;
    for (const [location, size] of layout) {
      gl.enableVertexAttribArray(location);
      gl.vertexAttribPointer(location, size, gl.FLOAT, false, stride, offset * 4);
      gl.vertexAttribDivisor(location, 1);
      offset += size;
    }
    gl.bindVertexArray(null);
  }

  /** Make room for `instances`; returns the staging array to fill. */
  ensure(instances: number): Float32Array {
    if (instances > this.capacity) {
      let cap = Math.max(this.capacity, this.minCapacity);
      while (cap < instances) {
        cap *= 2;
      }
      this.capacity = cap;
      this.data = new Float32Array(cap * this.floatsPer);
    }
    return this.data;
  }

  /** Upload the first `count` staged instances. */
  upload(count: number): void {
    const gl = this.gl;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.instBuf);
    gl.bufferData(gl.ARRAY_BUFFER, this.data.subarray(0, count * this.floatsPer), gl.DYNAMIC_DRAW);
  }

  /** Draw `count` instances with the currently bound program. */
  draw(count: number): void {
    const gl = this.gl;
    gl.bindVertexArray(this.vao);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, count);
    gl.bindVertexArray(null);
  }

  dispose(): void {
    const gl = this.gl;
    gl.deleteVertexArray(this.vao);
    gl.deleteBuffer(this.quadBuf);
    gl.deleteBuffer(this.instBuf);
    this.vao = null;
    this.quadBuf = null;
    this.instBuf = null;
    this.data = new Float32Array(0);
    this.capacity = 0;
  }
}

const UNIT_QUAD = new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]);

/** Single oversized triangle from gl_VertexID (no buffers; bind an empty VAO). */
export const FULLSCREEN_VERT = `#version 300 es
precision highp float;
out vec2 vUv;
void main() {
  vec2 p = vec2((gl_VertexID == 2) ? 3.0 : -1.0, (gl_VertexID == 1) ? 3.0 : -1.0);
  vUv = p * 0.5 + 0.5;
  gl_Position = vec4(p, 0.0, 1.0);
}
`;

/** `v` wrapped into `[0, period)` (float64; exact for the magnitudes used). */
export function wrapToPeriod(v: number, period: number): number {
  const m = v % period;
  return m < 0 ? m + period : m;
}
