import { TONEMAP_GLSL } from './post.glsl';
import { NOISE_GLSL } from './noise.glsl';

/** Octave slots of the sliding detail window in the bake shader. */
export const MAX_OCTAVES = 8;
/** Feature (blob lattice) slots: 0-3 H II knots, 4-5 star clusters, 6 globulars. */
export const MAX_FEATURES = 7;

/**
 * GALAXY BAKE — the whole "Deep Field" picture of the galaxy for one world
 * rectangle, written as linear HDR colour (rgb) + dust optical depth (a).
 *
 * It is evaluated only when a bake target is (re)built, never per frame:
 * the per-frame galaxy pass just samples the baked targets.
 *
 * Structure comes from the catalog density field (same 4-arm log spiral, same
 * disc scale length and bulge radius, in normalised coordinates), so the
 * imagery and the stars agree:
 *
 *   old stars    warm, broad arms (the catalog arm) + bulge + short bar
 *   young ridge  blue, narrow, clumpy, on the arm
 *   H II knots   pink, sparse, between the dust lane and the ridge
 *   dust         MULTIPLICATIVE, reddening extinction on the inner arm edge,
 *                filamentary (ridged, domain-warped), never additive paint
 *
 * Fine structure is a sliding window of noise octaves chosen on the CPU from
 * the bake's texel footprint (band-limited: nothing below ~2.6 texels), each
 * octave anchored in world space through a wrapped float64 origin.
 */
export const GALAXY_BAKE_FRAG = `#version 300 es
precision highp float;
in vec2 vUv;
out vec4 outColor;

uniform vec2 uCenterN;                 // bake centre, normalised (rMax = 1)
uniform vec2 uHalfN;                   // bake half extents, normalised
uniform float uOctFreq[${MAX_OCTAVES}];     // lattice cells per normalised unit
uniform vec2 uOctOrigin[${MAX_OCTAVES}];    // bake centre in lattice cells, wrapped
uniform float uOctWeight[${MAX_OCTAVES}];   // band-limit weight 0..1
uniform float uOctGrain[${MAX_OCTAVES}];    // share of this octave in the star grain
uniform float uOctIndex[${MAX_OCTAVES}];    // absolute octave number (hash seed)
uniform vec2 uMacroOrigin[3];          // octaves 0..2, always evaluated
uniform float uMacroFreq[3];
uniform float uFeatFreq[${MAX_FEATURES}];
uniform vec2 uFeatOrigin[${MAX_FEATURES}];
uniform float uFeatWeight[${MAX_FEATURES}];
uniform float uResolve;
uniform float uPack;                // 0 = stars unresolved (full haze) .. 1 = resolved

${NOISE_GLSL}

const float PI = 3.14159265359;
const float ARM_SPACING = PI * 0.5;    // 4 arms
const float WIND = 2.7;

// Signed angular distance (rad) to the nearest arm ridge at p.
float armDelta(vec2 p, float r) {
  float phase = WIND * log(r * 4.0 + 1.0);
  float d = atan(p.y, p.x) - phase;
  return d - ARM_SPACING * floor(d / ARM_SPACING + 0.5);
}
float gauss(float x, float s) { return exp(-(x * x) / (2.0 * s * s)); }

void main() {
  vec2 l = (vUv - 0.5) * 2.0 * uHalfN;   // offset from the bake centre
  vec2 p = uCenterN + l;
  float r = length(p);

  // --- macro warp: three fixed coarse octaves bend the arms / lanes --------
  vec2 mw = vec2(0.0);
  float macroN = 0.0;
  for (int i = 0; i < 3; i++) {
    vec2 q = uMacroOrigin[i] + l * uMacroFreq[i];
    float a = gnoise(q, uint(100 + i * 2));
    float b = gnoise(q + 19.37, uint(101 + i * 2));
    mw += vec2(a, b) * (0.20 / uMacroFreq[i]);
    macroN += a * (i == 0 ? 0.6 : 0.4);
  }
  // Keep the warp out of the nucleus (the bulge must stay round).
  vec2 pa = p + mw * smoothstep(0.03, 0.25, r);
  float ra = length(pa);

  // --- sliding octave window: dust filaments, gas clumps, star grain -------
  vec2 warp = vec2(0.0);
  float dustF = 0.0;
  float gasF = 0.0;
  float grain = 0.0;
  for (int j = 0; j < ${MAX_OCTAVES}; j++) {
    float w = uOctWeight[j];
    if (w <= 0.0) { continue; }
    float fq = uOctFreq[j];
    uint s = uint(uOctIndex[j]) * 4u;
    vec2 q = uOctOrigin[j] + (l + warp) * fq;
    float n1 = gnoise(q, s + 1u);
    float n2 = gnoise(q + 41.7, s + 2u);
    // Each octave displaces the finer ones: domain warping -> swirled filaments.
    warp += vec2(n1, n2) * (w * 0.42 / fq);
    float ridge = 1.0 - abs(n1);
    dustF += w * (ridge * ridge - 0.44);
    gasF += w * n2;
    grain += uOctGrain[j] * n2;
  }

  // --- catalog structure (normalised units) --------------------------------
  float edge = 1.0 - smoothstep(0.92, 1.14, r);
  float disc = exp(-r / 0.42) * edge;
  float d0 = armDelta(p, max(r, 1e-4));                 // the stars' own arm
  float armOld = gauss(d0, 0.32);
  float d = armDelta(pa, max(ra, 1e-4));                // warped: gas, dust, young stars
  float armStart = smoothstep(0.07, 0.24, ra);
  float ridge = gauss(d + 0.02, 0.105);
  // Dust lane on the INNER (concave) edge of the arm = positive delta.
  float lane = gauss(d - 0.20, 0.060);
  float hiiBand = gauss(d - 0.085, 0.075);

  // Feathery spurs branching off the arms (a second, more open spiral).
  float sp = atan(pa.y, pa.x) - 5.2 * log(ra * 4.0 + 1.0);
  float spW = PI * 2.0 / 9.0;
  sp -= spW * floor(sp / spW + 0.5);
  float spur = gauss(sp, 0.10) * smoothstep(0.2, 0.45, ra) * (0.5 + 0.5 * macroN);

  // Bulge + a short bar (render-only; inside the catalog bulge radius).
  const vec2 BAR = vec2(0.8525, 0.5227);                // 0.55 rad
  vec2 pb = vec2(dot(p, BAR), dot(p, vec2(-BAR.y, BAR.x)));
  float rb = length(vec2(pb.x * 0.62, pb.y * 1.45));
  float bulge = 1.9 * exp(-pow(r / 0.105, 1.25)) + 11.0 * exp(-r / 0.022)
              + 1.1 * exp(-pow(rb / 0.115, 1.7));

  // --- emission (linear HDR) -----------------------------------------------
  const vec3 C_BULGE = vec3(1.00, 0.66, 0.34);
  const vec3 C_CORE  = vec3(1.00, 0.83, 0.58);
  const vec3 C_OLD   = vec3(1.00, 0.80, 0.60);
  const vec3 C_YOUNG = vec3(0.30, 0.52, 1.00);
  const vec3 C_HII   = vec3(1.00, 0.13, 0.30);
  const vec3 C_OIII  = vec3(0.25, 0.85, 0.80);
  const vec3 C_HALO  = vec3(0.62, 0.70, 0.95);

  float clump = exp(1.15 * gasF);                       // lognormal gas clumpiness
  float hazeGrain = 1.0 + 0.55 * grain;                 // unresolved-star grain
  float haze = mix(1.0, 0.32, uResolve);                // starlight hands off to stars

  vec3 oldL = C_OLD * disc * (0.085 + 0.50 * armOld) * hazeGrain * haze;
  vec3 bulgeL = mix(C_BULGE, C_CORE, smoothstep(0.10, 0.0, r)) * bulge * hazeGrain
              * mix(1.0, 0.55, uResolve);
  float youngA = disc * armStart * (ridge * (0.25 + 0.75 * clump) + 0.30 * spur * clump);
  vec3 youngL = C_YOUNG * youngA * 1.15 * mix(1.0, 0.55, uResolve);

  // H II knots: persistent blobs at four fixed galactic scales, strung along
  // the arm between the dust lane and the ridge; their interior is lit by the
  // windowed gas noise so a knot you fly into becomes a filamentary nebula.
  float hii = 0.0;
  float hiiCore = 0.0;
  float knotDust = 0.0;
  for (int k = 0; k < 4; k++) {
    float w = uFeatWeight[k];
    if (w <= 0.0) { continue; }
    vec2 q = uFeatOrigin[k] + (l + warp * 0.6) * uFeatFreq[k];
    vec3 bl = cellBlob(q, uint(200 + k), 0.34);
    float amp = w * bl.x * (0.55 + 0.9 * bl.y);
    hii += amp;
    hiiCore += amp * bl.x * bl.x;
    knotDust += amp;
  }
  float hiiEnv = disc * armStart * (hiiBand + 0.25 * spur) * 3.2;
  float hiiTex = 0.35 + 0.65 * clamp(clump, 0.0, 3.0);
  vec3 hiiL = (C_HII * hii * hiiTex + C_OIII * hiiCore * 0.55) * hiiEnv * 2.4;

  // Young clusters / OB associations: compact blue-white knots on the ridge.
  float clus = 0.0;
  for (int k = 4; k < 6; k++) {
    float w = uFeatWeight[k];
    if (w <= 0.0) { continue; }
    vec2 q = uFeatOrigin[k] + (l + warp * 0.4) * uFeatFreq[k];
    vec3 bl = cellBlob(q, uint(200 + k), 0.22);
    clus += w * bl.x * bl.x * (0.4 + bl.y);
  }
  vec3 clusL = vec3(0.62, 0.78, 1.0) * clus * disc * armStart * ridge * 3.4 * (1.0 + grain);

  // Globular clusters: warm specks scattered through the halo.
  float gc = 0.0;
  if (uFeatWeight[6] > 0.0) {
    vec2 q = uFeatOrigin[6] + l * uFeatFreq[6];
    vec3 bl = cellBlob(q, 206u, 0.30);
    float core = max(0.0, 1.0 - bl.z * 6.0);
    gc = uFeatWeight[6] * (core * core * 2.2 + bl.x * 0.25) * (1.0 + 0.8 * grain);
    gc *= smoothstep(0.12, 0.35, r) * (1.0 - smoothstep(1.0, 1.32, r));
  }
  vec3 gcL = vec3(1.0, 0.86, 0.66) * gc * 0.16;

  // Faint stellar halo, to black well outside the disc.
  vec3 haloL = C_HALO * 0.010 * exp(-r / 0.50) * (1.0 - smoothstep(1.05, 1.38, r)) * haze;

  // Two satellite dwarfs just outside the disc (irregular, clumpy, a few knots).
  vec3 satL = vec3(0.0);
  {
    vec2 s1 = p - vec2(-0.93, 0.78);
    vec2 s2 = p - vec2(1.02, -0.62);
    float a1 = exp(-dot(s1 * vec2(1.0, 1.7), s1 * vec2(1.0, 1.7)) / (2.0 * 0.045 * 0.045));
    float a2 = exp(-dot(s2, s2) / (2.0 * 0.028 * 0.028));
    float tex = (0.55 + 0.45 * clump) * hazeGrain;
    satL = (vec3(0.70, 0.80, 1.0) * a1 * 0.16 + vec3(0.95, 0.85, 0.75) * a2 * 0.12) * tex * haze;
    satL += C_HII * a1 * hii * 0.5;
  }

  // --- dust: optical depth, then multiplicative reddening extinction -------
  float dustStart = smoothstep(0.035, 0.16, ra);
  float lanes = 3.4 * lane + 0.9 * spur * gauss(d - 0.1, 0.3) + 0.30 * (0.6 + macroN);
  float tau = pow(disc, 0.62) * dustStart * max(lanes, 0.0) * exp(1.55 * dustF);
  // Dark globules inside the star-forming knots.
  tau += knotDust * hiiEnv * 0.5 * max(0.0, dustF + 0.25) * 4.0;
  tau = min(tau, 9.0);
  vec3 T = exp(-tau * vec3(0.60, 1.00, 1.58));

  // Mixed geometry: part of each population lies in front of the dust layer.
  vec3 L = oldL * (0.22 + 0.78 * T)
         + bulgeL * (0.38 + 0.62 * T)
         + (youngL + clusL) * (0.12 + 0.88 * T)
         + hiiL * (0.20 + 0.80 * T)
         + gcL + haloL + satL;

  // 8-bit targets (LDR tier) store sqrt-packed colour and scaled depth.
  outColor = uPack > 0.5 ? vec4(sqrt(max(L, 0.0) / 16.0), tau / 8.0) : vec4(max(L, 0.0), tau);
}
`;

/**
 * GALAXY PASS (per frame) — void + deep field + the baked galaxy. A handful of
 * texture taps and single-cell hash lookups; no fractal noise.
 */
export const GALAXY_FRAG = `#version 300 es
precision highp float;
in vec2 vUv;
out vec4 outColor;

uniform vec2 uViewportPx;      // target size, px
uniform float uScalePx;        // target px per world unit
uniform float uPx;             // target px per CSS px
uniform sampler2D uBase;
uniform sampler2D uDetailA;
uniform sampler2D uDetailB;
uniform vec4 uBaseRect;        // xy: centre relative to the camera, zw: 1 / size
uniform vec4 uDetARect;
uniform vec4 uDetBRect;
uniform float uDetAMix;
uniform float uDetBMix;
uniform float uGalaxyGain;     // exposure of the diffuse galaxy at this zoom
uniform float uEncode;         // scene encode gain (1 in HDR; exposure in LDR)
uniform vec2 uBgOffset[3];     // accumulated parallax pan per layer, px (wrapped)
uniform int uBgLayers;
uniform float uDither;         // > 0: dither here (8-bit scene target)
uniform float uPack;           // > 0: bakes are sqrt-packed 8-bit
uniform float uLdr;            // > 0: tone-map here (no HDR scene target)
uniform int uTonemap;

${NOISE_GLSL}
${TONEMAP_GLSL}

float feather(vec2 uv) {
  vec2 e = min(uv, 1.0 - uv);
  return smoothstep(0.0, 0.05, e.x) * smoothstep(0.0, 0.05, e.y);
}

// Faint point stars of one deep-field layer: one star per cell, steep
// brightness distribution (many faint, very few bright), pale colour.
vec3 fieldStars(vec2 fragPx, int layer) {
  float cell = (22.0 + 15.0 * float(layer)) * uPx;
  vec2 uv = (fragPx + uBgOffset[layer]) / cell;
  vec2 i = floor(uv);
  vec2 f = uv - i;
  uint h = hash2(uvec2(ivec2(i)) & 1023u, uint(11 + layer));
  vec2 pos = 0.18 + 0.64 * h2(h);
  float m = h01(h * 0x9E3779B1u);
  float mag = 0.010 + 0.55 * pow(m, 14.0) + 0.05 * pow(m, 4.0);
  float sig = 0.62 * uPx;
  vec2 dpx = (f - pos) * cell;
  float s = exp(-dot(dpx, dpx) / (2.0 * sig * sig));
  float t = h01(h * 0x85EBCA77u);
  vec3 tint = mix(vec3(1.0, 0.72, 0.48), vec3(0.62, 0.76, 1.0), smoothstep(0.15, 0.85, t));
  return tint * (s * mag / (1.0 + 0.9 * float(layer)));
}

// Distant galaxies: a small tilted exponential disc + core in ~1 cell of 3.
vec3 fieldGalaxies(vec2 fragPx) {
  float cell = 230.0 * uPx;
  vec2 uv = (fragPx + uBgOffset[2]) / cell + 0.37;
  vec2 i = floor(uv);
  vec2 f = uv - i;
  uint h = hash2(uvec2(ivec2(i)) & 1023u, 31u);
  if (h01(h) > 0.42) { return vec3(0.0); }
  vec2 j = h2(hash2(uvec2(ivec2(i)) & 1023u, 32u));
  vec2 k = h2(hash2(uvec2(ivec2(i)) & 1023u, 33u));
  vec2 pos = 0.2 + 0.6 * j;
  float ang = k.x * 6.2831853;
  float q = 0.22 + 0.78 * k.y * k.y;
  float size = (2.2 + 9.0 * j.x * j.y) * uPx;
  vec2 dv = (f - pos) * cell;
  dv = vec2(dv.x * cos(ang) + dv.y * sin(ang), -dv.x * sin(ang) + dv.y * cos(ang));
  dv.y /= q;
  float rr = length(dv) / size;
  float prof = exp(-rr * 1.9) * 0.7 + exp(-rr * rr * 7.0);
  vec3 warm = vec3(1.0, 0.78, 0.55);
  vec3 cool = vec3(0.65, 0.78, 1.0);
  vec3 c = mix(warm, cool, smoothstep(0.2, 1.4, rr) * step(0.5, k.x)) ;
  return c * prof * (0.006 + 0.022 * j.y);
}

void main() {
  vec2 fragPx = vec2(vUv.x, 1.0 - vUv.y) * uViewportPx;
  vec2 rel = (fragPx - uViewportPx * 0.5) / max(uScalePx, 1e-12);  // world, camera-relative

  vec2 uvB = (rel - uBaseRect.xy) * uBaseRect.zw + 0.5;
  vec4 g = texture(uBase, uvB) * feather(uvB);
  if (uDetAMix > 0.0) {
    vec2 uvA = (rel - uDetARect.xy) * uDetARect.zw + 0.5;
    g = mix(g, texture(uDetailA, uvA), uDetAMix * feather(uvA));
  }
  if (uDetBMix > 0.0) {
    vec2 uvD = (rel - uDetBRect.xy) * uDetBRect.zw + 0.5;
    g = mix(g, texture(uDetailB, uvD), uDetBMix * feather(uvD));
  }

  if (uPack > 0.5) { g = vec4(g.rgb * g.rgb * 16.0, g.a * 8.0); }

  // The void: blue-black, never grey, never pure black.
  vec3 col = vec3(0.00085, 0.00115, 0.0026);
  vec3 bg = vec3(0.0);
  for (int L = 0; L < 2; L++) {
    if (L < uBgLayers) { bg += fieldStars(fragPx, L); }
  }
  if (uBgLayers > 2) { bg += fieldGalaxies(fragPx); }
  // The far field is seen THROUGH the galaxy's dust.
  col += bg * exp(-g.a * 1.3);
  col += g.rgb * uGalaxyGain;
  col *= uEncode;
  if (uLdr > 0.5) { col = tonemap(col, uTonemap); }
  if (uDither > 0.0) {
    float n = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
    col += (n - 0.5) / 255.0;
  }
  outColor = vec4(max(col, 0.0), 1.0);
}
`;
