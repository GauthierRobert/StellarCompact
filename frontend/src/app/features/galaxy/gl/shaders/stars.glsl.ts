import {
  PSF_FLOOR,
  PSF_MAX_RADIUS_CSS_PX,
  SPIKE_FLUX_FULL,
  SPIKE_FLUX_MIN,
  SPIKE_ROLL,
  WING_K,
  WING_R0_CSS_PX,
} from '../star-psf';

const f = (v: number): string => (Number.isInteger(v) ? v.toFixed(1) : String(v));

/**
 * STAR PASS — instanced quads, one shared point-spread function.
 *
 * Every star is the same PSF scaled by its flux: a Gaussian core (sigma clamped
 * to a stable minimum, energy conserved on the CPU), a faint theta^-3 wing and,
 * for the brightest few only, four diffraction spikes with ONE shared
 * orientation. The quad is cropped where the wing drops below the floor, so
 * its radius grows with the cube root of flux. Stars are dimmed and reddened
 * by the baked dust they sit behind (one vertex texture fetch).
 */
export const STAR_VERT = `#version 300 es
precision highp float;
layout(location = 0) in vec2 aCorner;
layout(location = 1) in vec2 aWorld;    // world, relative to the floating origin
layout(location = 2) in vec3 aTint;     // linear black-body tint
layout(location = 3) in float aFlux;    // linear flux (x LOD fade)
layout(location = 4) in float aSeed;    // 0..1, stable per star

uniform vec2 uCamWorld;                 // camera, relative to the floating origin
uniform float uScalePx;                 // target px per world unit
uniform vec2 uViewportPx;
uniform float uPx;                      // target px per CSS px
uniform float uGain;                    // exposure gain x PSF energy factor
uniform float uSigma;                   // core sigma, target px
uniform float uTwinkle;                 // twinkle amplitude (0 = off)
uniform float uTime;
uniform float uEncode;
uniform sampler2D uBase;                // baked galaxy: a = dust optical depth
uniform vec4 uBaseRect;                 // xy centre (origin-relative), zw 1/size
uniform float uExtinction;              // 1 when uBase is bound
uniform float uTauScale;                // 8 when the bake is 8-bit packed
uniform int uHideCount;
uniform vec3 uHide[8];                  // xy origin-relative, z = flux kept

out vec2 vPx;
out vec3 vCol;
out float vSpike;
out float vSpikeLen;
out float vRadius;

void main() {
  float F = aFlux * uGain;
  vec3 tint = aTint;
  if (uExtinction > 0.5) {
    vec2 uv = (aWorld - uBaseRect.xy) * uBaseRect.zw + 0.5;
    float tau = min(textureLod(uBase, uv, 0.0).a * uTauScale, 4.0);
    F *= exp(-tau * 0.5);
    tint *= exp(-tau * vec3(0.0, 0.22, 0.55));
  }
  if (uTwinkle > 0.0) {
    F *= 1.0 + uTwinkle * sin(mod(uTime * (0.9 + 3.2 * aSeed), 6.2831853) + aSeed * 43.0);
  }
  // Stars drawn as suns by the system pass hand their light over to it.
  for (int i = 0; i < 8; i++) {
    if (i < uHideCount) {
      vec2 dh = (aWorld - uHide[i].xy) * uScalePx;
      if (dot(dh, dh) < 0.25) { F *= uHide[i].z; }
    }
  }
  float core = 3.0 * uSigma;
  float wing = ${f(WING_R0_CSS_PX)} * uPx * pow(max(F, 0.0) * ${f(WING_K / PSF_FLOOR)}, 1.0 / 3.0);
  float R = min(max(core, wing), ${f(PSF_MAX_RADIUS_CSS_PX)} * uPx);
  float sp = smoothstep(${f(SPIKE_FLUX_MIN)}, ${f(SPIKE_FLUX_FULL)}, F);
  float spLen = min(7.0 * sqrt(max(F, 0.0)), 120.0) * uPx;
  if (sp > 0.0) { R = max(R, spLen * 1.6); }

  vec2 screenPx = (aWorld - uCamWorld) * uScalePx + uViewportPx * 0.5;
  vec2 clip = ((screenPx + aCorner * R) / uViewportPx) * 2.0 - 1.0;
  clip.y = -clip.y;
  gl_Position = vec4(clip, 0.0, 1.0);
  vPx = aCorner * R;
  vCol = tint * F * uEncode;
  vSpike = sp;
  vSpikeLen = spLen;
  vRadius = R;
}
`;

export const STAR_FRAG = `#version 300 es
precision highp float;
in vec2 vPx;
in vec3 vCol;
in float vSpike;
in float vSpikeLen;
in float vRadius;
out vec4 outColor;
uniform float uSigma;
uniform float uPx;

void main() {
  float d2 = dot(vPx, vPx);
  float d = sqrt(d2);
  float core = exp(-d2 / (2.0 * uSigma * uSigma));
  float rr = d / (${f(WING_R0_CSS_PX)} * uPx);
  float wing = ${f(WING_K)} / (1.0 + rr * rr * rr);
  float I = core + wing;
  if (vSpike > 0.0) {
    const vec2 ROLL = vec2(${f(Math.cos(SPIKE_ROLL))}, ${f(Math.sin(SPIKE_ROLL))});
    vec2 q = vec2(vPx.x * ROLL.x + vPx.y * ROLL.y, -vPx.x * ROLL.y + vPx.y * ROLL.x);
    float sw = 0.55 * uPx;
    vec2 a = abs(q);
    float s1 = exp(-(a.y * a.y) / (2.0 * sw * sw)) * exp(-a.x / max(vSpikeLen, 1.0) * 2.6);
    float s2 = exp(-(a.x * a.x) / (2.0 * sw * sw)) * exp(-a.y / max(vSpikeLen, 1.0) * 2.6);
    I += (s1 + s2) * 0.16 * vSpike;
  }
  // Fade to exactly zero at the quad rim: no visible square.
  I *= 1.0 - smoothstep(0.82, 1.0, d / vRadius);
  outColor = vec4(vCol * I, 0.0);
}
`;
