/**
 * POST shaders: mip-chain bloom and the final composite (exposure, vignette,
 * grain, tone mapping, sRGB encode, blue-noise dither). The scene they read is
 * scene-linear HDR; everything after `tonemap()` is display-referred.
 */

/** Tone-map operators selectable in the composite (`uTonemap`). */
export const TONEMAP_MODES = ['agx', 'aces', 'neutral'] as const;
export type TonemapName = (typeof TONEMAP_MODES)[number];

/**
 * Bloom downsample. First level: soft-knee prefilter + Karis (1 / (1 + luma))
 * weighting, so one hot pixel cannot flicker the whole pyramid ("fireflies").
 * `uWide` selects the 13-tap filter (stable under motion) over a 4-tap box.
 */
export const BLOOM_DOWN_FRAG = `#version 300 es
precision highp float;
in vec2 vUv;
out vec4 outColor;
uniform sampler2D uSrc;
uniform vec2 uTexel;      // 1 / source size
uniform float uFirst;     // 1 on the first level (prefilter + Karis)
uniform float uWide;
uniform float uKnee;      // luminance where bloom starts
float luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
vec3 pre(vec3 c) {
  if (uFirst < 0.5) { return c; }
  c = min(c, vec3(64.0));
  float m = max(c.r, max(c.g, c.b));
  // A little of everything (veiling glare) + most of the highlights.
  return c * (0.07 + 0.93 * smoothstep(uKnee, uKnee * 5.0, m));
}
vec3 tap(vec2 o) { return pre(texture(uSrc, vUv + o * uTexel).rgb); }
vec3 karis(vec3 a, vec3 b, vec3 c, vec3 d) {
  if (uFirst < 0.5) { return (a + b + c + d) * 0.25; }
  float wa = 1.0 / (1.0 + luma(a));
  float wb = 1.0 / (1.0 + luma(b));
  float wc = 1.0 / (1.0 + luma(c));
  float wd = 1.0 / (1.0 + luma(d));
  return (a * wa + b * wb + c * wc + d * wd) / (wa + wb + wc + wd);
}
void main() {
  vec3 i0 = tap(vec2(-1.0, -1.0));
  vec3 i1 = tap(vec2( 1.0, -1.0));
  vec3 i2 = tap(vec2(-1.0,  1.0));
  vec3 i3 = tap(vec2( 1.0,  1.0));
  vec3 c = karis(i0, i1, i2, i3);
  if (uWide > 0.5) {
    vec3 a = tap(vec2(-2.0, -2.0));
    vec3 b = tap(vec2( 0.0, -2.0));
    vec3 cc = tap(vec2( 2.0, -2.0));
    vec3 d = tap(vec2(-2.0,  0.0));
    vec3 e = tap(vec2( 0.0,  0.0));
    vec3 f = tap(vec2( 2.0,  0.0));
    vec3 g = tap(vec2(-2.0,  2.0));
    vec3 h = tap(vec2( 0.0,  2.0));
    vec3 k = tap(vec2( 2.0,  2.0));
    c = c * 0.5
      + karis(a, b, d, e) * 0.125
      + karis(b, cc, e, f) * 0.125
      + karis(d, e, g, h) * 0.125
      + karis(e, f, h, k) * 0.125;
  }
  outColor = vec4(c, 1.0);
}
`;

/** Bloom upsample: 3x3 tent of the coarser level, added onto the finer one. */
export const BLOOM_UP_FRAG = `#version 300 es
precision highp float;
in vec2 vUv;
out vec4 outColor;
uniform sampler2D uSrc;
uniform vec2 uTexel;      // 1 / source size
uniform float uWeight;
void main() {
  vec2 t = uTexel;
  vec3 c = texture(uSrc, vUv).rgb * 4.0;
  c += (texture(uSrc, vUv + vec2(-t.x, 0.0)).rgb + texture(uSrc, vUv + vec2(t.x, 0.0)).rgb
      + texture(uSrc, vUv + vec2(0.0, -t.y)).rgb + texture(uSrc, vUv + vec2(0.0, t.y)).rgb) * 2.0;
  c += texture(uSrc, vUv + vec2(-t.x, -t.y)).rgb + texture(uSrc, vUv + vec2(t.x, -t.y)).rgb
     + texture(uSrc, vUv + vec2(-t.x, t.y)).rgb + texture(uSrc, vUv + vec2(t.x, t.y)).rgb;
  outColor = vec4(c * (uWeight / 16.0), 1.0);
}
`;

/** Shared by the HDR composite and the LDR direct path (display transform). */
export const TONEMAP_GLSL = `
vec3 toSrgb(vec3 c) {
  c = clamp(c, 0.0, 1.0);
  return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(vec3(0.0031308), c));
}
// ACES (Stephen Hill's RRT+ODT fit).
vec3 tmAces(vec3 c) {
  const mat3 IN = mat3(0.59719, 0.07600, 0.02840, 0.35458, 0.90834, 0.13383, 0.04823, 0.01566, 0.83777);
  const mat3 OUT = mat3(1.60475, -0.10208, -0.00327, -0.53108, 1.10813, -0.07276, -0.07367, -0.00605, 1.07602);
  vec3 v = IN * c;
  vec3 a = v * (v + 0.0245786) - 0.000090537;
  vec3 b = v * (0.983729 * v + 0.4329510) + 0.238081;
  return toSrgb(OUT * (a / b));
}
// AgX (minimal fit by B. Wrensch) with a mild "punchy" look.
vec3 tmAgx(vec3 c) {
  const mat3 M = mat3(0.842479062253094, 0.0423282422610123, 0.0423756549057051,
                      0.0784335999999992, 0.878468636469772, 0.0784336,
                      0.0792237451477643, 0.0791661274605434, 0.879142973793104);
  const mat3 MI = mat3(1.19687900512017, -0.0528968517574562, -0.0529716355144438,
                       -0.0980208811401368, 1.15190312990417, -0.0980434501171241,
                       -0.0989611768448433, -0.0989611768448433, 1.15107367264116);
  const float MIN_EV = -12.47393;
  const float MAX_EV = 4.026069;
  vec3 v = M * max(c, vec3(0.0));
  v = clamp(log2(max(v, vec3(1e-10))), MIN_EV, MAX_EV);
  v = (v - MIN_EV) / (MAX_EV - MIN_EV);
  vec3 v2 = v * v;
  vec3 v4 = v2 * v2;
  v = 15.5 * v4 * v2 - 40.14 * v4 * v + 31.96 * v4 - 6.868 * v2 * v + 0.4298 * v2 + 0.1191 * v - 0.00232;
  // Look: a touch more contrast and saturation than the flat base.
  float l = dot(v, vec3(0.2126, 0.7152, 0.0722));
  v = pow(max(v, vec3(0.0)), vec3(1.22));
  v = l + (v - l) * 1.32;
  return clamp(MI * v, 0.0, 1.0);
}
// Khronos PBR Neutral.
vec3 tmNeutral(vec3 c) {
  const float START = 0.76;
  const float DESAT = 0.15;
  float x = min(c.r, min(c.g, c.b));
  float off = x < 0.08 ? x - 6.25 * x * x : 0.04;
  c -= off;
  float peak = max(c.r, max(c.g, c.b));
  if (peak >= START) {
    float d = 1.0 - START;
    float np = 1.0 - d * d / (peak + d - START);
    c *= np / peak;
    float g = 1.0 - 1.0 / (DESAT * (peak - np) + 1.0);
    c = mix(c, vec3(np), g);
  }
  return toSrgb(c);
}
vec3 tonemap(vec3 c, int mode) {
  if (mode == 1) { return tmAces(c); }
  if (mode == 2) { return tmNeutral(c); }
  return tmAgx(c);
}
`;

/** Final composite: HDR scene + bloom -> display, dithered to 8 bits. */
export const COMPOSITE_FRAG = `#version 300 es
precision highp float;
in vec2 vUv;
out vec4 outColor;
uniform sampler2D uScene;
uniform sampler2D uBloom;
uniform sampler2D uNoise;       // 64x64 blue noise, R8, repeat
uniform float uBloomStrength;
uniform float uExposure;
uniform int uTonemap;
uniform float uVignette;
uniform float uGrain;
uniform vec2 uNoiseOffset;      // texels; steps with the (pausable) clock
uniform vec2 uAspect;           // viewport / max(viewport side)
${TONEMAP_GLSL}
void main() {
  vec3 c = texture(uScene, vUv).rgb;
  if (uBloomStrength > 0.0) {
    c += texture(uBloom, vUv).rgb * uBloomStrength;
  }
  c *= uExposure;
  vec2 v = (vUv - 0.5) * uAspect * 2.0;
  c *= 1.0 - uVignette * smoothstep(0.55, 1.5, length(v));
  float n1 = texture(uNoise, (gl_FragCoord.xy + uNoiseOffset) / 64.0).r;
  float n2 = texture(uNoise, (gl_FragCoord.xy + uNoiseOffset.yx + vec2(23.0, 41.0)) / 64.0).r;
  // Photon grain: multiplicative, so it lives in the mid-tones, not the void.
  c *= 1.0 + (n1 - 0.5) * uGrain;
  vec3 o = tonemap(c, uTonemap);
  // Triangular blue-noise dither, +-1 LSB: no banding in any gradient.
  o += (n1 + n2 - 1.0) / 255.0;
  outColor = vec4(o, 1.0);
}
`;
