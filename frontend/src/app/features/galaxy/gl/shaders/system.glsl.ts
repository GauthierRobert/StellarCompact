import { SPIKE_ROLL } from '../star-psf';
import { NOISE_GLSL } from './noise.glsl';

const f = (v: number): string => (Number.isInteger(v) ? v.toFixed(1) : String(v));
const ROLL = `vec2(${f(Math.cos(SPIKE_ROLL))}, ${f(Math.sin(SPIKE_ROLL))})`;

/** Shared vertex stage: a screen-space quad per instance. */
const QUAD_VERT_HEAD = `#version 300 es
precision highp float;
layout(location = 0) in vec2 aCorner;
uniform vec2 uViewportPx;
vec4 toClip(vec2 px) {
  vec2 c = (px / uViewportPx) * 2.0 - 1.0;
  return vec4(c.x, -c.y, 0.0, 1.0);
}
`;

/**
 * SUN — the star as a destination: limb-darkened HDR disc with granulation,
 * corona with streamers, soft glare and the instrument's four spikes.
 */
export const SUN_VERT = `${QUAD_VERT_HEAD}
layout(location = 1) in vec2 aCenter;   // target px
layout(location = 2) in float aRadius;  // disc radius, target px
layout(location = 3) in vec3 aTint;     // linear
layout(location = 4) in float aSeed;
layout(location = 5) in float aAlpha;
uniform float uMaxQuad;                 // largest quad half-size, px
out vec2 vP;                            // position in disc radii
out vec3 vTint;
out float vSeed;
out float vAlpha;
out float vExtent;                      // quad half-size in disc radii
void main() {
  float q = min(aRadius * 14.0, uMaxQuad);
  gl_Position = toClip(aCenter + aCorner * q);
  vExtent = q / max(aRadius, 1e-3);
  vP = aCorner * vExtent;
  vTint = aTint;
  vSeed = aSeed;
  vAlpha = aAlpha;
}
`;

export const SUN_FRAG = `#version 300 es
precision highp float;
in vec2 vP;
in vec3 vTint;
in float vSeed;
in float vAlpha;
in float vExtent;
out vec4 outColor;
uniform float uTime;
uniform float uEncode;
uniform float uDiscPx;                  // unused per instance; AA from derivatives
${NOISE_GLSL}
void main() {
  float r = length(vP);
  float aa = fwidth(r) * 1.2;
  vec3 col = vec3(0.0);
  vec3 hot = mix(vTint, vec3(1.0), 0.55);
  if (r < 1.0 + aa) {
    float mu = sqrt(max(0.0, 1.0 - r * r));
    // Limb darkening: the limb is dimmer AND carries more of the star's colour.
    float limb = 0.30 + 0.70 * pow(mu, 0.55);
    vec2 sp = vP * (1.0 + 0.35 * (1.0 - mu)) + vSeed * 31.0 + 64.0;
    float t = mod(uTime * 0.035, 64.0);
    float gran = gnoise(sp * 9.0 + t, 3u) * 0.55 + gnoise(sp * 21.0 - t, 4u) * 0.45;
    float cells = gnoise(sp * 2.6 + t * 0.3, 5u);
    float spots = smoothstep(0.62, 0.9, gnoise(sp * 1.7 + 9.0, 6u));
    float I = limb * (1.0 + 0.10 * gran + 0.08 * cells) * (1.0 - 0.55 * spots * mu);
    vec3 disc = mix(vTint, hot, mu) * I * 14.0;
    col = disc * (1.0 - smoothstep(1.0 - aa, 1.0 + aa, r));
  }
  // Corona: steep inner glow + streamers, then a long faint r^-2.6 skirt.
  float ang = atan(vP.y, vP.x);
  float rr = max(r, 1.0);
  float stream = 0.62 + 0.38 * gnoise(vec2(ang * 2.2 + vSeed * 20.0 + 40.0, rr * 0.35 + 12.0), 7u)
               + 0.22 * gnoise(vec2(ang * 7.0 + 80.0, rr * 0.9 + mod(uTime * 0.02, 32.0) + 12.0), 8u);
  float corona = 2.4 * exp(-(rr - 1.0) * 3.2) + 0.55 * exp(-(rr - 1.0) * 0.9) * stream;
  float glare = 0.16 / pow(rr, 2.6);
  col += mix(vTint, hot, 0.35) * (corona + glare) * smoothstep(0.92, 1.02, r);
  // Diffraction spikes, the same roll as every star.
  const vec2 ROLL = ${ROLL};
  vec2 q = abs(vec2(vP.x * ROLL.x + vP.y * ROLL.y, -vP.x * ROLL.y + vP.y * ROLL.x));
  float sw = 0.045 + 0.012 * max(q.x, q.y);
  float s1 = exp(-(q.y * q.y) / (2.0 * sw * sw)) / (1.0 + pow(q.x / 2.6, 1.7));
  float s2 = exp(-(q.x * q.x) / (2.0 * sw * sw)) / (1.0 + pow(q.y / 2.6, 1.7));
  col += hot * (s1 + s2) * 0.85 * smoothstep(0.9, 1.2, r);
  // Fade to zero at the quad rim.
  col *= 1.0 - smoothstep(0.80, 1.0, r / vExtent);
  outColor = vec4(col * vAlpha * uEncode, 0.0);
}
`;

/** ORBIT — a crisp anti-aliased ring (signed distance), brighter behind its planet. */
export const ORBIT_VERT = `${QUAD_VERT_HEAD}
layout(location = 1) in vec2 aCenter;   // target px
layout(location = 2) in float aRadius;  // orbit radius, target px
layout(location = 3) in float aAngle;   // planet angle, rad
layout(location = 4) in float aAlpha;
uniform float uPx;
out vec2 vPx;
out float vRadius;
out float vAngle;
out float vAlpha;
void main() {
  float q = aRadius + 3.0 * uPx;
  gl_Position = toClip(aCenter + aCorner * q);
  vPx = aCorner * q;
  vRadius = aRadius;
  vAngle = aAngle;
  vAlpha = aAlpha;
}
`;

export const ORBIT_FRAG = `#version 300 es
precision highp float;
in vec2 vPx;
in float vRadius;
in float vAngle;
in float vAlpha;
out vec4 outColor;
uniform float uPx;
uniform float uEncode;
void main() {
  float d = abs(length(vPx) - vRadius);
  float line = 1.0 - smoothstep(0.35 * uPx, 1.15 * uPx, d);
  if (line <= 0.0) { discard; }
  // Trail: brightest just behind the planet, fading round the orbit.
  float a = mod(vAngle - atan(vPx.y, vPx.x), 6.2831853) / 6.2831853;
  float trail = 0.16 + 0.84 * pow(1.0 - a, 5.0);
  vec3 c = mix(vec3(0.30, 0.40, 0.58), vec3(0.62, 0.76, 1.0), trail);
  outColor = vec4(c * line * trail * 0.42 * vAlpha * uEncode, 0.0);
}
`;

/**
 * PLANET — a lit sphere with a biome-driven procedural surface, clouds, an
 * atmosphere rim and a terminator that faces the star. Large gas giants carry
 * rings. Premultiplied alpha (ONE, ONE_MINUS_SRC_ALPHA).
 */
export const PLANET_VERT = `${QUAD_VERT_HEAD}
layout(location = 1) in vec2 aCenter;   // target px
layout(location = 2) in float aRadius;  // planet radius, target px
layout(location = 3) in float aLight;   // direction TO the star, rad
layout(location = 4) in float aBiome;
layout(location = 5) in float aSeed;
layout(location = 6) in float aAlpha;
layout(location = 7) in float aRing;
out vec2 vP;                            // position in planet radii
out vec2 vLight;
out float vBiome;
out float vSeed;
out float vAlpha;
out float vRing;
out float vPxPerRadius;
void main() {
  float ext = aRing > 0.5 ? 2.6 : 1.45;
  gl_Position = toClip(aCenter + aCorner * aRadius * ext);
  vP = aCorner * ext;
  vLight = vec2(cos(aLight), sin(aLight));
  vBiome = aBiome;
  vSeed = aSeed;
  vAlpha = aAlpha;
  vRing = aRing;
  vPxPerRadius = aRadius;
}
`;

export const PLANET_FRAG = `#version 300 es
precision highp float;
in vec2 vP;
in vec2 vLight;
in float vBiome;
in float vSeed;
in float vAlpha;
in float vRing;
in float vPxPerRadius;
out vec4 outColor;
uniform float uTime;
uniform float uEncode;
${NOISE_GLSL}

float fbm(vec2 p, uint s) {
  float v = 0.0;
  float a = 0.5;
  for (int i = 0; i < 4; i++) {
    v += a * gnoise(p, s + uint(i));
    p = p * 2.03 + 17.3;
    a *= 0.5;
  }
  return v;
}
float ridged(vec2 p, uint s) {
  float v = 0.0;
  float a = 0.5;
  for (int i = 0; i < 3; i++) {
    v += a * (1.0 - abs(gnoise(p, s + uint(i))));
    p = p * 2.1 + 9.1;
    a *= 0.5;
  }
  return v;
}

void main() {
  float r2 = dot(vP, vP);
  float r = sqrt(r2);
  float aa = 1.5 / max(vPxPerRadius, 1.0);
  int biome = int(vBiome + 0.5);
  vec3 L = normalize(vec3(vLight * 0.93, 0.36));
  vec3 atmo = vec3(0.35, 0.55, 1.0);
  float atmoK = 0.6;
  vec3 col = vec3(0.0);
  float alpha = 0.0;

  if (r < 1.0 + aa) {
    float z = sqrt(max(0.0, 1.0 - r2));
    vec3 n = vec3(vP, z);
    float ndl = dot(n, L);
    float lit = smoothstep(-0.10, 0.42, ndl);
    // Surface coordinates: spin about the vertical axis, unwrap the sphere.
    float spin = mod(uTime * 0.012 + vSeed * 9.0, 64.0);
    float lon = atan(n.x, n.z);
    float lat = asin(clamp(n.y, -1.0, 1.0));
    vec2 sp = vec2(lon * 0.9 + spin, lat * 1.25) + vSeed * 61.0 + 128.0;
    float h = fbm(sp * 1.6, 20u);
    float fine = fbm(sp * 5.5 + 3.0, 30u);
    float cloud = smoothstep(0.02, 0.42, fbm(sp * vec2(1.5, 2.8) + vec2(spin * 0.6, 0.0) + 40.0, 40u));
    vec3 alb = vec3(0.5);
    vec3 emis = vec3(0.0);
    float spec = 0.0;
    float cloudK = 0.0;
    if (biome == 0) {            // OCEANIC: deep seas, scattered islands
      float land = smoothstep(0.30, 0.36, h + 0.2 * fine);
      vec3 sea = mix(vec3(0.010, 0.060, 0.22), vec3(0.03, 0.26, 0.42), smoothstep(-0.1, 0.32, h));
      alb = mix(sea, mix(vec3(0.10, 0.22, 0.06), vec3(0.32, 0.26, 0.14), fine + 0.5), land);
      spec = 1.0 - land;
      cloudK = 0.85;
    } else if (biome == 1) {     // TERRAN: continents, seas, polar caps
      float land = smoothstep(-0.02, 0.05, h + 0.15 * fine);
      vec3 sea = mix(vec3(0.012, 0.05, 0.20), vec3(0.03, 0.20, 0.36), smoothstep(-0.4, 0.0, h));
      vec3 ground = mix(vec3(0.07, 0.20, 0.05), vec3(0.36, 0.27, 0.13), smoothstep(0.05, 0.45, h + fine * 0.4));
      alb = mix(sea, ground, land);
      alb = mix(alb, vec3(0.90, 0.94, 1.0), smoothstep(1.05, 1.25, abs(lat) + 0.2 * fine));
      spec = 1.0 - land;
      cloudK = 0.7;
    } else if (biome == 2) {     // ARID: rust rock, dark maria, canyons
      float can = smoothstep(0.80, 0.93, ridged(sp * 2.4, 50u));
      alb = mix(vec3(0.46, 0.25, 0.13), vec3(0.24, 0.12, 0.07), smoothstep(-0.25, 0.3, h));
      alb = mix(alb, vec3(0.62, 0.40, 0.24), smoothstep(0.1, 0.5, fine));
      alb *= 1.0 - 0.55 * can;
      atmo = vec3(0.9, 0.55, 0.35); atmoK = 0.25;
      cloudK = 0.08;
    } else if (biome == 3) {     // DESERT: pale dunes in latitude bands
      float dunes = 0.5 + 0.5 * sin(lat * 15.0 + h * 5.0 + fine * 2.5);
      alb = mix(vec3(0.78, 0.58, 0.32), vec3(0.94, 0.80, 0.55), dunes);
      alb = mix(alb, vec3(0.55, 0.34, 0.18), smoothstep(0.15, 0.5, h));
      atmo = vec3(1.0, 0.75, 0.5); atmoK = 0.35;
      cloudK = 0.05;
    } else if (biome == 4) {     // VOLCANIC: basalt with glowing lava seams
      float seam = smoothstep(0.84, 0.97, ridged(sp * 2.0 + 0.4 * fine, 60u));
      float pool = smoothstep(0.30, 0.5, h);
      alb = mix(vec3(0.055, 0.045, 0.045), vec3(0.16, 0.11, 0.09), fine + 0.5);
      float glow = max(seam, pool * 0.8) * (0.75 + 0.25 * sin(uTime * 0.7 + h * 20.0));
      emis = vec3(3.2, 0.62, 0.07) * glow;
      atmo = vec3(1.0, 0.35, 0.12); atmoK = 0.5;
      cloudK = 0.12;
    } else if (biome == 5) {     // FROZEN: ice plains, blue fractures
      float crack = smoothstep(0.86, 0.97, ridged(sp * 3.2, 70u));
      alb = mix(vec3(0.70, 0.82, 0.95), vec3(0.95, 0.98, 1.0), smoothstep(-0.2, 0.3, h));
      alb = mix(alb, vec3(0.42, 0.56, 0.70), smoothstep(0.2, 0.5, fine) * 0.6);
      alb = mix(alb, vec3(0.10, 0.36, 0.62), crack);
      spec = 0.35;
      atmo = vec3(0.6, 0.85, 1.0); atmoK = 0.4;
      cloudK = 0.15;
    } else if (biome == 6) {     // TOXIC: opaque swirling sulphur cloud deck
      vec2 w = sp + vec2(fbm(sp * 1.2 + 5.0, 80u), fbm(sp * 1.2 + 11.0, 81u)) * 1.4;
      float sw = fbm(w * 1.8, 82u);
      alb = mix(vec3(0.30, 0.38, 0.06), vec3(0.72, 0.70, 0.18), smoothstep(-0.3, 0.3, sw));
      alb = mix(alb, vec3(0.46, 0.22, 0.38), smoothstep(0.25, 0.5, fine) * 0.5);
      atmo = vec3(0.75, 0.95, 0.25); atmoK = 0.9;
    } else {                     // GAS GIANT: turbulent bands, storms
      float turb = fbm(vec2(lon * 1.4 + spin * 1.7, lat * 3.0) + vSeed * 13.0 + 200.0, 90u);
      float band = sin(lat * 10.0 + turb * 2.4 + vSeed * 30.0);
      float band2 = sin(lat * 23.0 + turb * 4.0);
      bool cold = fract(vSeed * 7.31) > 0.62;
      vec3 a0 = cold ? vec3(0.10, 0.26, 0.60) : vec3(0.62, 0.42, 0.24);
      vec3 a1 = cold ? vec3(0.45, 0.70, 0.90) : vec3(0.93, 0.82, 0.62);
      vec3 a2 = cold ? vec3(0.05, 0.14, 0.40) : vec3(0.42, 0.20, 0.12);
      alb = mix(a0, a1, smoothstep(-0.6, 0.6, band));
      alb = mix(alb, a2, smoothstep(0.3, 0.9, band2) * 0.45);
      float storm = smoothstep(0.55, 0.8, gnoise(vec2(lon * 1.2 + spin * 1.7, lat * 2.6) + vSeed * 3.0 + 300.0, 95u));
      alb = mix(alb, cold ? vec3(0.85, 0.92, 1.0) : vec3(0.80, 0.34, 0.18), storm * 0.7);
      atmo = cold ? vec3(0.4, 0.7, 1.0) : vec3(1.0, 0.8, 0.55); atmoK = 0.55;
    }
    alb = mix(alb, vec3(0.92, 0.95, 1.0), cloud * cloudK);
    // Day side: wrapped diffuse + a speck of specular on water / ice.
    vec3 hv = normalize(L + vec3(0.0, 0.0, 1.0));
    float sp2 = pow(max(dot(n, hv), 0.0), 60.0) * spec * (1.0 - cloud * cloudK) * 1.6;
    vec3 day = alb * lit * 1.55 + vec3(sp2) * lit;
    // Night side: a breath of galaxy-light, and whatever glows on its own.
    vec3 night = alb * 0.012 + emis * (1.0 - 0.7 * lit);
    col = day + night;
    // Atmosphere scatter inside the limb, strongest toward the terminator.
    float fres = pow(1.0 - z, 3.0);
    col += atmo * atmoK * fres * (0.25 + 0.75 * lit) * 0.9;
    alpha = 1.0 - smoothstep(1.0 - aa, 1.0 + aa, r);
    col *= alpha;
  }
  // Atmosphere rim outside the limb (additive over the sphere's edge).
  if (r > 0.97 && atmoK > 0.0) {
    vec2 dir = vP / max(r, 1e-3);
    float side = smoothstep(-0.35, 0.5, dot(dir, vLight));
    float rim = exp(-max(r - 1.0, 0.0) * 22.0) * atmoK * side * 0.55;
    col += atmo * rim * (1.0 - alpha * 0.6);
    alpha = max(alpha, min(1.0, rim * 0.6));
  }
  // Rings: a tilted annulus, in front below the equator and behind above it.
  if (vRing > 0.5) {
    float tilt = 0.30 + 0.25 * fract(vSeed * 3.7);
    float ca = cos(0.45 * (fract(vSeed * 5.3) - 0.5));
    float sa = sin(0.45 * (fract(vSeed * 5.3) - 0.5));
    vec2 rp = vec2(vP.x * ca + vP.y * sa, (-vP.x * sa + vP.y * ca) / tilt);
    float rd = length(rp);
    if (rd > 1.32 && rd < 2.45) {
      float bandN = 0.55 + 0.45 * gnoise(vec2(rd * 26.0 + vSeed * 50.0 + 64.0, 3.0), 97u);
      float gap = smoothstep(0.0, 0.04, abs(rd - 1.92));
      float edge = smoothstep(1.32, 1.42, rd) * (1.0 - smoothstep(2.3, 2.45, rd));
      float ra = edge * gap * bandN * 0.72;
      bool front = (-vP.x * sa + vP.y * ca) > 0.0;
      // The planet's shadow falls across the ring on the side away from the star.
      float along = dot(vP, -vLight);
      float across = abs(dot(vP, vec2(-vLight.y, vLight.x)));
      float shadow = (along > 0.0 && across < 1.0) ? 0.12 : 1.0;
      vec3 rc = vec3(0.80, 0.72, 0.58) * (0.45 + 0.55 * bandN) * shadow * 1.1;
      if (front || r > 1.0) {
        col = col * (1.0 - ra) + rc * ra;
        alpha = alpha * (1.0 - ra) + ra;
      }
    }
  }
  if (alpha <= 0.002) { discard; }
  outColor = vec4(col * vAlpha * uEncode, alpha * vAlpha);
}
`;
